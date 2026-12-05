//! Inode nodes.

use std::mem::offset_of;
use std::ops::Range;

use zerocopy::FromBytes;

use crate::crc::mtd_crc;
use crate::error::{Error, Result};
use crate::structures::Endianness;

use super::INODE_HEADER_SIZE;
use super::raw::RawInode;

/// A parsed JFFS2 inode node.
///
/// Inode nodes carry both metadata and a compressed data extent. The
/// decompressed payload is intentionally not stored here; extraction reads it
/// on demand from `data_range`.
#[derive(Debug, Clone)]
pub struct Inode {
    /// Inode number.
    pub ino: u32,
    /// Inode version.
    pub version: u32,
    /// Unix mode bits.
    pub mode: u32,
    /// Owner user ID.
    pub uid: u16,
    /// Owner group ID.
    pub gid: u16,
    /// File size at this version.
    pub isize: u32,
    /// Access time.
    pub atime: u32,
    /// Modification time.
    pub mtime: u32,
    /// Change time.
    pub ctime: u32,
    /// Offset of this data extent within the file.
    pub offset: u32,
    /// Compressed size.
    pub csize: u32,
    /// Decompressed size.
    pub dsize: u32,
    /// Compression algorithm identifier.
    pub compr: u8,
    /// User-requested compression algorithm.
    pub usercompr: u8,
    /// Inode flags.
    pub flags: u16,
    /// CRC of the uncompressed data.
    pub data_crc: u32,
    /// Whether the node CRC matched.
    pub node_crc_ok: bool,
    /// Absolute range of the compressed payload in the image.
    pub data_range: Range<usize>,
}

impl Inode {
    /// Parse an inode from a complete node buffer.
    ///
    /// `data_offset` is the absolute image offset of `bytes[0]`.
    ///
    /// # Errors
    ///
    /// Returns an error if the buffer is shorter than the inode header or the
    /// declared compressed payload extends past the end of the node.
    pub fn parse(bytes: &[u8], data_offset: u64, endian: Endianness) -> Result<Self> {
        let (raw, _) = RawInode::ref_from_prefix(bytes).map_err(|_| Error::CorruptNode {
            offset: data_offset,
            reason: format!(
                "inode is {} bytes, expected at least {INODE_HEADER_SIZE}",
                bytes.len()
            ),
        })?;

        let csize = raw.csize.get(endian);
        let payload_start = data_offset
            .checked_add(INODE_HEADER_SIZE as u64)
            .ok_or_else(|| Error::CorruptNode {
                offset: data_offset,
                reason: "inode payload offset overflow".into(),
            })?;
        let payload_end =
            payload_start
                .checked_add(u64::from(csize))
                .ok_or_else(|| Error::CorruptNode {
                    offset: data_offset,
                    reason: "inode payload length overflow".into(),
                })?;
        let node_end =
            data_offset
                .checked_add(bytes.len() as u64)
                .ok_or_else(|| Error::CorruptNode {
                    offset: data_offset,
                    reason: "inode end offset overflow".into(),
                })?;
        if payload_end > node_end {
            return Err(Error::CorruptNode {
                offset: data_offset,
                reason: format!(
                    "inode claims {csize} payload bytes but only {} are available",
                    bytes.len().saturating_sub(INODE_HEADER_SIZE)
                ),
            });
        }

        let payload_start = usize::try_from(payload_start).map_err(|_| Error::CorruptNode {
            offset: data_offset,
            reason: "inode payload offset does not fit in usize".into(),
        })?;
        let payload_end = usize::try_from(payload_end).map_err(|_| Error::CorruptNode {
            offset: data_offset,
            reason: "inode payload end does not fit in usize".into(),
        })?;

        let node_crc = raw.node_crc.get(endian);

        Ok(Self {
            ino: raw.ino.get(endian),
            version: raw.version.get(endian),
            mode: raw.mode.get(endian),
            uid: raw.uid.get(endian),
            gid: raw.gid.get(endian),
            isize: raw.isize.get(endian),
            atime: raw.atime.get(endian),
            mtime: raw.mtime.get(endian),
            ctime: raw.ctime.get(endian),
            offset: raw.offset.get(endian),
            csize,
            dsize: raw.dsize.get(endian),
            compr: raw.compr,
            usercompr: raw.usercompr,
            flags: raw.flags.get(endian),
            data_crc: raw.data_crc.get(endian),
            node_crc_ok: mtd_crc(&bytes[..offset_of!(RawInode, data_crc)]) == node_crc,
            data_range: payload_start..payload_end,
        })
    }

    /// Whether this inode has an empty data extent.
    #[must_use]
    pub const fn has_data(&self) -> bool {
        self.dsize > 0 || self.csize > 0
    }
}
