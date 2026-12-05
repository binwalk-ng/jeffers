//! Inode data reconstruction.

use std::fs::File;
use std::io::{Seek, SeekFrom, Write};

use log::warn;

use crate::compression;
use crate::crc::mtd_crc;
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
    let size = usize::try_from(size).map_err(|_| Error::AllocationFailed { size })?;
    let mut out = Vec::new();
    out.try_reserve_exact(size)
        .map_err(|_| Error::AllocationFailed { size: size as u64 })?;
    out.resize(size, 0);

    for node in nodes {
        if node.dsize == 0 {
            continue;
        }
        let start = node.offset as usize;
        if start >= out.len() {
            continue;
        }
        let data = node_data(image, node, options)?;
        let count = data.len().min(out.len() - start);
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
    file.set_len(size)?;

    for node in nodes {
        if node.dsize == 0 {
            continue;
        }
        let start = u64::from(node.offset);
        if start >= size {
            continue;
        }

        let data = node_data(image, node, options)?;
        let remaining = size - start;
        let count = usize::try_from(remaining.min(data.len() as u64))
            .map_err(|_| Error::InvalidImage("write size does not fit in usize".into()))?;
        if count == 0 {
            continue;
        }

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

fn node_data(image: &[u8], node: &Inode, options: &ExtractOptions) -> Result<Vec<u8>> {
    check_extent_size(node, options)?;

    let compressed = image
        .get(node.data_range.clone())
        .ok_or_else(|| Error::CorruptNode {
            offset: node.data_range.start as u64,
            reason: "inode data range is outside the image".into(),
        })?;

    let data = compression::decompress(node.compr, compressed, node.dsize as usize)?;
    verify_data_crc(node, &data, options)?;
    Ok(data)
}

const fn check_extent_size(node: &Inode, options: &ExtractOptions) -> Result<()> {
    let dsize = node.dsize as u64;
    if options.max_file_size > 0 && dsize > options.max_file_size {
        return Err(Error::LimitExceeded {
            value: dsize,
            limit: options.max_file_size,
        });
    }
    Ok(())
}

fn verify_data_crc(node: &Inode, data: &[u8], options: &ExtractOptions) -> Result<()> {
    if options.ignore_crc {
        return Ok(());
    }

    let actual = mtd_crc(data);
    if actual == node.data_crc {
        return Ok(());
    }

    if options.strict_crc {
        return Err(Error::CorruptNode {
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
