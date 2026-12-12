//! JFFS2 node structures and parsing.

mod device;
mod dirent;
mod inode;
pub mod raw;

pub use device::{DeviceId, decode_device};
pub use dirent::Dirent;
pub use inode::Inode;
pub use raw::{RawDirent, RawInode, RawNodeHeader};

use zerocopy::FromBytes;

use crate::crc::mtd_crc;
use crate::structures::Endianness;

/// Old JFFS2 magic value.
pub const JFFS2_OLD_MAGIC: u16 = 0x1984;
/// Current JFFS2 magic value.
pub const JFFS2_MAGIC: u16 = 0x1985;

/// Size of the common node header.
pub const NODE_HEADER_SIZE: usize = 12;
/// Size of an inode header, excluding payload.
pub const INODE_HEADER_SIZE: usize = 68;
/// Size of a dirent header, excluding the name.
pub const DIRENT_HEADER_SIZE: usize = 40;

/// Dirent node type.
pub const NODETYPE_DIRENT: u16 = 0xE001;
/// Inode node type.
pub const NODETYPE_INODE: u16 = 0xE002;
/// Cleanmarker node type.
pub const NODETYPE_CLEANMARKER: u16 = 0x2003;
/// Padding node type.
pub const NODETYPE_PADDING: u16 = 0x2004;
/// Summary node type.
pub const NODETYPE_SUMMARY: u16 = 0x2006;
/// Extended attribute node type.
pub const NODETYPE_XATTR: u16 = 0xE008;
/// Extended attribute reference node type.
pub const NODETYPE_XREF: u16 = 0xE009;

/// Parsed common node header.
#[derive(Debug, Clone, Copy)]
pub struct NodeHeader {
    /// Magic value.
    pub magic: u16,
    /// Raw node type.
    pub nodetype: u16,
    /// Total node length, including the header and payload, excluding padding.
    pub totlen: u32,
    /// Header CRC.
    pub hdr_crc: u32,
    /// Whether the header CRC matched the header bytes it was parsed from.
    pub hdr_crc_ok: bool,
}

impl NodeHeader {
    /// Parse a common node header.
    #[must_use]
    pub fn parse(bytes: &[u8], endian: Endianness) -> Option<Self> {
        let (raw, _) = RawNodeHeader::ref_from_prefix(bytes).ok()?;
        let hdr_crc = raw.hdr_crc.get(endian);
        let crc_len = std::mem::offset_of!(RawNodeHeader, hdr_crc);
        Some(Self {
            magic: raw.magic.get(endian),
            nodetype: raw.nodetype.get(endian),
            totlen: raw.totlen.get(endian),
            hdr_crc,
            hdr_crc_ok: bytes.len() >= crc_len && mtd_crc(&bytes[..crc_len]) == hdr_crc,
        })
    }

    /// Whether the magic is a known JFFS2 magic value.
    #[must_use]
    pub const fn magic_ok(&self) -> bool {
        self.magic == JFFS2_MAGIC || self.magic == JFFS2_OLD_MAGIC
    }
}

/// A recognised JFFS2 node type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum NodeType {
    /// Directory entry.
    Dirent,
    /// Inode.
    Inode,
    /// Cleanmarker.
    Cleanmarker,
    /// Padding.
    Padding,
    /// Summary.
    Summary,
    /// Extended attribute.
    Xattr,
    /// Extended attribute reference.
    Xref,
    /// Unknown node type.
    Unknown(u16),
}

impl NodeType {
    /// Classify a raw node type.
    #[must_use]
    pub const fn from_raw(raw: u16) -> Self {
        match raw {
            NODETYPE_DIRENT => Self::Dirent,
            NODETYPE_INODE => Self::Inode,
            NODETYPE_CLEANMARKER => Self::Cleanmarker,
            NODETYPE_PADDING => Self::Padding,
            NODETYPE_SUMMARY => Self::Summary,
            NODETYPE_XATTR => Self::Xattr,
            NODETYPE_XREF => Self::Xref,
            other => Self::Unknown(other),
        }
    }
}
