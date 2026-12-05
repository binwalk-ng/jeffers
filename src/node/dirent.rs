//! Directory entry nodes.

use std::mem::offset_of;
use std::ops::Range;

use zerocopy::FromBytes;

use crate::crc::mtd_crc;
use crate::error::{Error, Result};
use crate::structures::Endianness;

use super::DIRENT_HEADER_SIZE;
use super::raw::RawDirent;

/// A parsed JFFS2 directory entry.
#[derive(Debug, Clone)]
pub struct Dirent {
    /// Parent inode number.
    pub pino: u32,
    /// Directory entry version.
    pub version: u32,
    /// Target inode number. Zero means the entry has been deleted.
    pub ino: u32,
    /// Modification time.
    pub mctime: u32,
    /// Directory entry type (DT_*).
    pub dirent_type: u8,
    /// Entry name.
    pub name: Vec<u8>,
    /// Absolute offset of the node in the image.
    pub offset: u64,
    /// Whether the node CRC matched.
    pub node_crc_ok: bool,
    /// Whether the name CRC matched.
    pub name_crc_ok: bool,
    /// Raw name CRC.
    pub name_crc: u32,
}

impl Dirent {
    /// Parse a dirent from a complete node buffer.
    ///
    /// # Errors
    ///
    /// Returns an error if the buffer is shorter than the dirent header or the
    /// declared name extends past the end of the node.
    pub fn parse(bytes: &[u8], offset: u64, endian: Endianness) -> Result<Self> {
        let (raw, _) = RawDirent::ref_from_prefix(bytes).map_err(|_| Error::CorruptNode {
            offset,
            reason: format!(
                "dirent is {} bytes, expected at least {DIRENT_HEADER_SIZE}",
                bytes.len()
            ),
        })?;

        let nsize = usize::from(raw.nsize);
        let name_start = DIRENT_HEADER_SIZE;
        let name_end = name_start
            .checked_add(nsize)
            .ok_or_else(|| Error::CorruptNode {
                offset,
                reason: "dirent name length overflow".into(),
            })?;
        if name_end > bytes.len() {
            return Err(Error::CorruptNode {
                offset,
                reason: format!(
                    "dirent name ends at {name_end}, but node is {} bytes",
                    bytes.len()
                ),
            });
        }

        let node_crc = raw.node_crc.get(endian);
        let name_crc = raw.name_crc.get(endian);
        let name = bytes[name_start..name_end].to_vec();

        Ok(Self {
            pino: raw.pino.get(endian),
            version: raw.version.get(endian),
            ino: raw.ino.get(endian),
            mctime: raw.mctime.get(endian),
            dirent_type: raw.dirent_type,
            node_crc_ok: mtd_crc(&bytes[..offset_of!(RawDirent, node_crc)]) == node_crc,
            name_crc_ok: mtd_crc(&name) == name_crc,
            name_crc,
            name,
            offset,
        })
    }

    /// Range of the name within the node buffer.
    #[must_use]
    pub fn name_range(&self, offset: u64) -> Range<usize> {
        let start = usize::try_from(offset).unwrap_or(usize::MAX) + DIRENT_HEADER_SIZE;
        start..start.saturating_add(self.name.len())
    }
}
