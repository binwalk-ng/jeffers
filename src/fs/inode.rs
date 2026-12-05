//! Inode data reconstruction.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Seek, SeekFrom, Write};

use log::warn;

use crate::compression;
use crate::error::{Error, Result};
use crate::extract::ExtractOptions;
use crate::node::Inode;

/// The newest metadata for an inode plus all of its data extents.
#[derive(Debug, Clone, Copy)]
pub struct InodeView<'a> {
    /// All inode versions, oldest first.
    pub nodes: &'a [Inode],
    /// Newest inode version.
    pub latest: &'a Inode,
}

impl<'a> InodeView<'a> {
    /// Build a view over a non-empty inode version list.
    #[must_use]
    pub fn new(nodes: &'a [Inode]) -> Option<Self> {
        let latest = nodes
            .iter()
            .max_by_key(|node| (node.version, node.offset))?;
        Some(Self { nodes, latest })
    }
}

/// Read and reconstruct an inode's data in memory.
///
/// # Errors
///
/// Returns an error if the size exceeds the configured limit, allocation
/// fails, or an extent cannot be decompressed or verified.
pub fn read_inode_data(
    image: &[u8],
    nodes: &[Inode],
    size: u64,
    options: &ExtractOptions,
) -> Result<Vec<u8>> {
    check_size(size, options)?;
    let stale = stale_extents(nodes, size);
    let size = usize::try_from(size).map_err(|_| Error::AllocationFailed { size })?;
    let mut out = Vec::new();
    out.try_reserve_exact(size)
        .map_err(|_| Error::AllocationFailed { size: size as u64 })?;
    out.resize(size, 0);

    for (index, node) in nodes.iter().enumerate() {
        if node.dsize == 0 || stale[index] {
            continue;
        }
        let start = node.offset as usize;
        // Extents that begin at or beyond the reconstructed size cannot
        // contribute any bytes. They are typically stale versions left behind
        // by a truncation, so skipping them (including their data CRC) is
        // intentional.
        if start >= out.len() {
            continue;
        }
        let needed = out.len() - start;
        let data = node_data(image, node, needed, options)?;
        let count = data.len().min(needed);
        out[start..start + count].copy_from_slice(&data[..count]);
    }

    Ok(out)
}

/// Reconstruct an inode's data directly into a file.
///
/// # Errors
///
/// Returns an error if the size exceeds the configured limit, the file cannot
/// be written, or an extent cannot be decompressed or verified.
pub fn write_inode_to_file(
    file: &mut File,
    image: &[u8],
    nodes: &[Inode],
    size: u64,
    options: &ExtractOptions,
) -> Result<()> {
    check_size(size, options)?;
    let stale = stale_extents(nodes, size);
    file.set_len(size)?;

    for (index, node) in nodes.iter().enumerate() {
        if node.dsize == 0 || stale[index] {
            continue;
        }
        let start = u64::from(node.offset);
        // See `read_inode_data`: extents past the current file size are stale
        // and cannot contribute data.
        if start >= size {
            continue;
        }

        let remaining = size - start;
        let needed = usize::try_from(remaining.min(u64::from(node.dsize)))
            .map_err(|_| Error::InvalidImage("extent size does not fit in usize".into()))?;
        if needed == 0 {
            continue;
        }

        let data = node_data(image, node, needed, options)?;
        let count = needed.min(data.len());

        file.seek(SeekFrom::Start(start))?;
        file.write_all(&data[..count])?;
    }

    file.set_len(size)?;
    Ok(())
}

const fn check_size(size: u64, options: &ExtractOptions) -> Result<()> {
    if options.max_file_size > 0 && size > options.max_file_size {
        return Err(Error::LimitExceeded {
            value: size,
            limit: options.max_file_size,
        });
    }
    Ok(())
}

/// Mark extents that are completely overwritten by a newer extent.
///
/// Stale extents are common after a file is truncated. Skipping them avoids
/// decompressing and CRC-checking data that cannot contribute to the output.
fn stale_extents(nodes: &[Inode], size: u64) -> Vec<bool> {
    let mut order: Vec<usize> = (0..nodes.len()).filter(|&i| nodes[i].dsize > 0).collect();
    order.sort_by_key(|&i| (nodes[i].version, nodes[i].offset));

    let mut covered = BTreeMap::new();
    let mut stale = vec![false; nodes.len()];

    // Newest first: an extent is stale only when newer extents already cover
    // every byte it could write.
    for &i in order.iter().rev() {
        let start = u64::from(nodes[i].offset);
        let end = start.saturating_add(u64::from(nodes[i].dsize)).min(size);
        if start >= end {
            stale[i] = true;
            continue;
        }

        if interval_covered(&covered, start, end) {
            stale[i] = true;
        } else {
            insert_interval(&mut covered, start, end);
        }
    }

    stale
}

fn interval_covered(intervals: &BTreeMap<u64, u64>, start: u64, end: u64) -> bool {
    let mut cursor = start;
    if let Some((_, &covered_end)) = intervals.range(..=start).next_back() {
        cursor = cursor.max(covered_end);
    }
    if cursor >= end {
        return true;
    }

    for (&covered_start, &covered_end) in intervals.range(cursor..) {
        if covered_start > cursor {
            return false;
        }
        cursor = cursor.max(covered_end);
        if cursor >= end {
            return true;
        }
    }
    false
}

fn insert_interval(intervals: &mut BTreeMap<u64, u64>, start: u64, end: u64) {
    if start >= end {
        return;
    }

    let mut start = start;
    let mut end = end;

    if let Some((&previous_start, &previous_end)) = intervals.range(..=start).next_back()
        && previous_end >= start
    {
        start = previous_start;
        end = end.max(previous_end);
        intervals.remove(&previous_start);
    }

    let touching: Vec<u64> = intervals
        .range(start..)
        .take_while(|&(&next_start, _)| next_start <= end)
        .map(|(&next_start, _)| next_start)
        .collect();
    for next_start in touching {
        if let Some(next_end) = intervals.remove(&next_start) {
            end = end.max(next_end);
        }
    }

    intervals.insert(start, end);
}

/// Decompress an extent, keeping at most `needed` bytes.
///
/// `needed` is the number of bytes the caller can actually use. Compressed
/// codecs still decode the full extent so the data CRC covers `dsize`, while
/// `COMPR_ZERO` never allocates more than the caller needs. This keeps a small
/// file with a large zero extent from triggering a large allocation.
fn node_data(
    image: &[u8],
    node: &Inode,
    needed: usize,
    options: &ExtractOptions,
) -> Result<Vec<u8>> {
    check_extent_size(node, options)?;

    let dsize = node.dsize as usize;
    let data = if node.compr == compression::COMPR_ZERO {
        vec![0; needed.min(dsize)]
    } else {
        let compressed = image
            .get(node.data_range.clone())
            .ok_or_else(|| Error::CorruptNode {
                offset: node.data_range.start as u64,
                reason: "inode data range is outside the image".into(),
            })?;
        compression::decompress(node.compr, compressed, dsize)?
    };

    verify_data_crc(node, &data, options)?;
    Ok(data)
}

const fn check_extent_size(node: &Inode, options: &ExtractOptions) -> Result<()> {
    let dsize = node.dsize as u64;
    if options.max_extent_size > 0 && dsize > options.max_extent_size {
        return Err(Error::LimitExceeded {
            value: dsize,
            limit: options.max_extent_size,
        });
    }
    Ok(())
}

fn verify_data_crc(node: &Inode, data: &[u8], options: &ExtractOptions) -> Result<()> {
    if options.ignore_crc {
        return Ok(());
    }

    // `COMPR_ZERO` extents may be truncated to the bytes the caller needs, so
    // compute the CRC from the declared extent size rather than `data.len()`.
    let actual = compression::data_crc(node.compr, data, node.dsize as usize);
    if actual == node.data_crc {
        return Ok(());
    }

    if options.strict_crc {
        return Err(Error::CrcMismatch {
            offset: node.data_range.start as u64,
            reason: format!(
                "inode {} data CRC mismatch (expected {:#010x}, got {actual:#010x})",
                node.ino, node.data_crc
            ),
        });
    }

    warn!(
        "inode {} data CRC mismatch at offset {:#x}",
        node.ino, node.offset
    );
    Ok(())
}
