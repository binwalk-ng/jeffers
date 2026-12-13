//! Inode data reconstruction.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Seek, SeekFrom, Write};

use log::warn;

use crate::compression;
use crate::error::{Error, Result};
use crate::extract::ExtractOptions;
use crate::node::Inode;
use crate::scan::CrcPolicy;

/// The newest metadata for an inode plus all of its data extents.
#[derive(Debug, Clone, Copy)]
pub struct InodeView<'a> {
    /// All inode versions, in any order.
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
            .max_by_key(|node| (node.version, node.image_offset))?;
        Some(Self { nodes, latest })
    }

    /// Effective payload length for a symlink or device node.
    ///
    /// Device nodes store their payload in `dsize`; their `isize` is zero.
    /// Old symlink images can also leave `isize` at zero, in which case the
    /// newest extent's `dsize` is the only length information available.
    /// Pass `prefer_isize = true` for symlinks and `false` for devices.
    #[must_use]
    pub fn special_payload_size(&self, prefer_isize: bool) -> u64 {
        if prefer_isize && self.latest.isize != 0 {
            return u64::from(self.latest.isize);
        }

        self.nodes
            .iter()
            .filter(|node| node.dsize > 0)
            .max_by_key(|node| (node.version, node.image_offset))
            .map_or(0, |node| u64::from(node.dsize))
    }
}

/// Read and reconstruct an inode's data in memory.
///
/// Extents are applied oldest first by `(version, image offset)`; the order
/// of `nodes` does not matter.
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
    let mut decoder = compression::Decoder::new();
    read_inode_data_with_decoder(image, nodes, size, options, &mut decoder)
}

/// [`read_inode_data`] reusing a caller-owned decoder across inodes.
pub(crate) fn read_inode_data_with_decoder(
    image: &[u8],
    nodes: &[Inode],
    size: u64,
    options: &ExtractOptions,
    decoder: &mut compression::Decoder,
) -> Result<Vec<u8>> {
    check_size(size, options)?;
    let total = size;
    let size = usize::try_from(size).map_err(|_| Error::AllocationFailed { size })?;
    let mut out = Vec::new();
    out.try_reserve_exact(size)
        .map_err(|_| Error::AllocationFailed { size: size as u64 })?;
    out.resize(size, 0);

    for (node, start, needed) in live_extents(nodes, total) {
        let start = usize::try_from(start).map_err(|_| Error::AllocationFailed { size: total })?;
        let data = node_data(image, node, needed, options, decoder)?;
        let count = data.len().min(needed);
        out[start..start + count].copy_from_slice(&data[..count]);
    }

    Ok(out)
}

/// Reconstruct an inode's data directly into a file.
///
/// Extents are applied oldest first by `(version, image offset)`; the order
/// of `nodes` does not matter.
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
    let mut decoder = compression::Decoder::new();
    write_inode_to_file_with_decoder(file, image, nodes, size, options, &mut decoder)
}

/// [`write_inode_to_file`] reusing a caller-owned decoder across inodes.
pub(crate) fn write_inode_to_file_with_decoder(
    file: &mut File,
    image: &[u8],
    nodes: &[Inode],
    size: u64,
    options: &ExtractOptions,
    decoder: &mut compression::Decoder,
) -> Result<()> {
    check_size(size, options)?;
    file.set_len(size)?;

    for (node, start, needed) in live_extents(nodes, size) {
        let data = node_data(image, node, needed, options, decoder)?;
        let count = needed.min(data.len());

        file.seek(SeekFrom::Start(start))?;
        file.write_all(&data[..count])?;
    }

    file.set_len(size)?;
    Ok(())
}

/// Extents that contribute bytes: not fully overwritten by a newer extent and
/// starting before `size`. Yields each node with its start offset and the
/// number of bytes the caller can use, oldest first by `(version, image
/// offset)` regardless of input order.
fn live_extents(nodes: &[Inode], size: u64) -> Vec<(&Inode, u64, usize)> {
    let stale = stale_extents(nodes, size);
    let mut order: Vec<usize> = (0..nodes.len()).collect();
    order.sort_by_key(|&index| (nodes[index].version, nodes[index].image_offset));
    // At most one live extent per node; reserve that bound up front.
    let mut live = Vec::with_capacity(nodes.len());
    live.extend(order.into_iter().filter_map(|index| {
        let node = &nodes[index];
        if node.dsize == 0 || stale[index] {
            return None;
        }
        let start = u64::from(node.offset);
        if start >= size {
            return None;
        }
        let needed = usize::try_from((size - start).min(u64::from(node.dsize))).ok()?;
        (needed > 0).then_some((node, start, needed))
    }));
    live
}

const fn check_size(size: u64, options: &ExtractOptions) -> Result<()> {
    if let Some(limit) = options.max_file_size
        && size > limit.get()
    {
        return Err(Error::LimitExceeded {
            value: size,
            limit: limit.get(),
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
    order.sort_by_key(|&i| (nodes[i].version, nodes[i].image_offset));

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
fn node_data<'a>(
    image: &'a [u8],
    node: &Inode,
    needed: usize,
    options: &ExtractOptions,
    decoder: &'a mut compression::Decoder,
) -> Result<&'a [u8]> {
    check_extent_size(node, options)?;

    let dsize = node.dsize as usize;
    let data: &'a [u8] = if node.compr == compression::COMPR_ZERO {
        decoder.zeroed(needed.min(dsize))?
    } else {
        let compressed = image
            .get(node.data_range.clone())
            .ok_or_else(|| Error::CorruptNode {
                offset: node.data_range.start as u64,
                reason: "inode data range is outside the image".into(),
            })?;
        match node.compr {
            // Uncompressed extents borrow from the image; other codecs
            // fill the decoder's reused buffer.
            compression::COMPR_NONE | compression::COMPR_COPY => {
                if compressed.len() != dsize {
                    return Err(Error::Decompression(format!(
                        "expected {dsize} decompressed bytes, got {}",
                        compressed.len()
                    )));
                }
                compressed
            }
            _ => decoder.decompress(node.compr, compressed, dsize)?,
        }
    };

    verify_data_crc(node, data, options)?;
    Ok(data)
}

const fn check_extent_size(node: &Inode, options: &ExtractOptions) -> Result<()> {
    let dsize = node.dsize as u64;
    if let Some(limit) = options.max_extent_size
        && dsize > limit.get()
    {
        return Err(Error::LimitExceeded {
            value: dsize,
            limit: limit.get(),
        });
    }
    Ok(())
}

fn verify_data_crc(node: &Inode, data: &[u8], options: &ExtractOptions) -> Result<()> {
    if options.crc_policy == CrcPolicy::Ignore {
        return Ok(());
    }

    // `COMPR_ZERO` extents may be truncated to the bytes the caller needs, so
    // compute the CRC from the declared extent size rather than `data.len()`.
    let actual = compression::data_crc(node.compr, data, node.dsize as usize);
    if actual == node.data_crc {
        return Ok(());
    }

    if options.crc_policy == CrcPolicy::Strict {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn node(version: u32, offset: u32, dsize: u32, image_offset: u64) -> Inode {
        Inode {
            ino: 1,
            version,
            mode: 0,
            uid: 0,
            gid: 0,
            isize: 0,
            atime: 0,
            mtime: 0,
            ctime: 0,
            offset,
            csize: dsize,
            dsize,
            compr: 0,
            usercompr: 0,
            flags: 0,
            data_crc: 0,
            node_crc_ok: true,
            data_range: 0..0,
            image_offset,
        }
    }

    fn naive_stale(nodes: &[Inode], size: u64) -> Vec<bool> {
        let mut order: Vec<usize> = (0..nodes.len()).filter(|&i| nodes[i].dsize > 0).collect();
        order.sort_by_key(|&i| (nodes[i].version, nodes[i].image_offset));
        let rank: std::collections::HashMap<usize, usize> =
            order.iter().enumerate().map(|(r, &i)| (i, r)).collect();

        nodes
            .iter()
            .enumerate()
            .map(|(i, node)| {
                if node.dsize == 0 {
                    return false;
                }
                let start = u64::from(node.offset);
                let end = start.saturating_add(u64::from(node.dsize)).min(size);
                if start >= end {
                    return true;
                }
                let my_rank = rank[&i];
                (start..end).all(|byte| {
                    nodes.iter().enumerate().any(|(j, other)| {
                        rank.get(&j).is_some_and(|&r| r > my_rank) && {
                            let other_start = u64::from(other.offset);
                            let other_end =
                                other_start.saturating_add(u64::from(other.dsize)).min(size);
                            other_start <= byte && byte < other_end
                        }
                    })
                })
            })
            .collect()
    }

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, bound: u32) -> u32 {
            u32::try_from(self.next() % u64::from(bound)).expect("value within bound")
        }
    }

    #[test]
    fn stale_extents_match_naive_coverage_model() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        for _ in 0..300 {
            let count = usize::try_from(rng.below(9)).expect("small count");
            let nodes: Vec<Inode> = (0..count)
                .map(|i| {
                    node(
                        rng.below(4),
                        rng.below(20),
                        rng.below(12),
                        u64::try_from(i).expect("small index") * 7 + u64::from(rng.below(3)),
                    )
                })
                .collect();
            let size = u64::from(rng.below(24));
            assert_eq!(
                stale_extents(&nodes, size),
                naive_stale(&nodes, size),
                "nodes={nodes:?} size={size}"
            );
        }
    }
}
