//! Raw on-disk structures parsed with `zerocopy`.
//!
//! These types are the canonical in-memory representation of JFFS2 nodes. They
//! are `repr(C)` over endian-aware byte wrappers, so they can be cast directly
//! from a mapped image and can also be constructed for tests and tooling.

use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

use crate::structures::dyn_endian::{U16, U32};

/// Common JFFS2 node header.
#[derive(FromBytes, IntoBytes, KnownLayout, Unaligned, Immutable)]
#[repr(C)]
pub struct RawNodeHeader {
    /// JFFS2 magic.
    pub magic: U16,
    /// Node type.
    pub nodetype: U16,
    /// Total node length, including the header.
    pub totlen: U32,
    /// Header CRC.
    pub hdr_crc: U32,
}

/// Directory entry node header.
#[derive(FromBytes, IntoBytes, KnownLayout, Unaligned, Immutable)]
#[repr(C)]
pub struct RawDirent {
    /// JFFS2 magic.
    pub magic: U16,
    /// Node type.
    pub nodetype: U16,
    /// Total node length, including the header and name.
    pub totlen: U32,
    /// Header CRC.
    pub hdr_crc: U32,
    /// Parent inode.
    pub pino: U32,
    /// Dirent version.
    pub version: U32,
    /// Target inode. Zero marks a deletion.
    pub ino: U32,
    /// Modification time.
    pub mctime: U32,
    /// Name length.
    pub nsize: u8,
    /// Directory entry type.
    pub dirent_type: u8,
    /// Reserved.
    pub unused: [u8; 2],
    /// Node CRC.
    pub node_crc: U32,
    /// Name CRC.
    pub name_crc: U32,
}

/// Inode node header.
#[derive(FromBytes, IntoBytes, KnownLayout, Unaligned, Immutable)]
#[repr(C)]
pub struct RawInode {
    /// JFFS2 magic.
    pub magic: U16,
    /// Node type.
    pub nodetype: U16,
    /// Total node length, including the header and payload.
    pub totlen: U32,
    /// Header CRC.
    pub hdr_crc: U32,
    /// Inode number.
    pub ino: U32,
    /// Inode version.
    pub version: U32,
    /// Unix mode.
    pub mode: U32,
    /// Owner user ID.
    pub uid: U16,
    /// Owner group ID.
    pub gid: U16,
    /// File size.
    pub isize: U32,
    /// Access time.
    pub atime: U32,
    /// Modification time.
    pub mtime: U32,
    /// Change time.
    pub ctime: U32,
    /// Extent offset within the file.
    pub offset: U32,
    /// Compressed payload size.
    pub csize: U32,
    /// Uncompressed extent size.
    pub dsize: U32,
    /// Compression identifier.
    pub compr: u8,
    /// User-requested compression identifier.
    pub usercompr: u8,
    /// Inode flags.
    pub flags: U16,
    /// Uncompressed data CRC.
    pub data_crc: U32,
    /// Node CRC.
    pub node_crc: U32,
}

/// Old-format device node payload.
#[derive(FromBytes, IntoBytes, KnownLayout, Unaligned, Immutable)]
#[repr(C)]
pub struct RawDeviceOld {
    /// 16-bit device identifier.
    pub id: U16,
}

/// New-format device node payload.
#[derive(FromBytes, IntoBytes, KnownLayout, Unaligned, Immutable)]
#[repr(C)]
pub struct RawDeviceNew {
    /// 32-bit Linux device identifier.
    pub id: U32,
}

const _: () = {
    assert!(size_of::<RawNodeHeader>() == 12);
    assert!(size_of::<RawDirent>() == 40);
    assert!(size_of::<RawInode>() == 68);
    assert!(size_of::<RawDeviceOld>() == 2);
    assert!(size_of::<RawDeviceNew>() == 4);
};
