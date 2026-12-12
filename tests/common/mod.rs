//! Synthetic JFFS2 image construction for integration tests.
//!
//! Nodes are built from the same `zerocopy` structures the parser uses, so the
//! tests do not duplicate on-disk field offsets or byte-order logic.

#![allow(dead_code)]

use std::mem::{offset_of, size_of};

use jeffers::compression::{COMPR_NONE, COMPR_ZERO};
use jeffers::crc::{crc_of_zeros, mtd_crc};
use jeffers::node::{
    JFFS2_MAGIC, JFFS2_OLD_MAGIC, NODETYPE_DIRENT, NODETYPE_INODE, RawDirent, RawInode,
    RawNodeHeader,
};
use jeffers::structures::Endianness;
use jeffers::structures::dyn_endian::{U16, U32};
use zerocopy::{FromZeros, IntoBytes};

/// Linux `DT_DIR`.
pub const DT_DIR: u8 = 4;
/// Linux `DT_REG`.
pub const DT_REG: u8 = 8;
/// Linux `DT_LNK`.
pub const DT_LNK: u8 = 10;
/// Linux `DT_UNKNOWN`, used for deletion dirents.
pub const DT_UNKNOWN: u8 = 0;

/// Description of a single inode node to append to an image.
pub struct InodeSpec<'a> {
    /// Inode number.
    pub ino: u32,
    /// Inode version.
    pub version: u32,
    /// Unix mode.
    pub mode: u32,
    /// Owner user ID.
    pub uid: u16,
    /// Owner group ID.
    pub gid: u16,
    /// File size.
    pub isize: u32,
    /// Offset of this extent within the file.
    pub offset: u32,
    /// Compression identifier.
    pub compr: u8,
    /// Uncompressed extent length.
    pub dsize: u32,
    /// Bytes stored in the node payload.
    pub payload: &'a [u8],
    /// CRC of the uncompressed extent.
    pub data_crc: u32,
}

impl<'a> InodeSpec<'a> {
    /// A directory inode.
    #[must_use]
    pub fn dir(ino: u32) -> Self {
        Self {
            ino,
            version: 1,
            mode: 0o040_755,
            uid: 0,
            gid: 0,
            isize: 0,
            offset: 0,
            compr: COMPR_NONE,
            dsize: 0,
            payload: b"",
            data_crc: mtd_crc(b""),
        }
    }

    /// An uncompressed regular file inode.
    #[must_use]
    pub fn file(ino: u32, content: &'a [u8]) -> Self {
        let len = u32::try_from(content.len()).expect("test content is small");
        Self {
            ino,
            version: 1,
            mode: 0o100_644,
            uid: 0,
            gid: 0,
            isize: len,
            offset: 0,
            compr: COMPR_NONE,
            dsize: len,
            payload: content,
            data_crc: mtd_crc(content),
        }
    }

    /// An uncompressed symbolic link inode.
    #[must_use]
    pub fn symlink(ino: u32, target: &'a [u8]) -> Self {
        let len = u32::try_from(target.len()).expect("test target is small");
        Self {
            ino,
            version: 1,
            mode: 0o120_777,
            uid: 0,
            gid: 0,
            isize: len,
            offset: 0,
            compr: COMPR_NONE,
            dsize: len,
            payload: target,
            data_crc: mtd_crc(target),
        }
    }

    /// A file that decompresses to `len` zero bytes.
    #[must_use]
    pub fn zeros(ino: u32, len: u32) -> Self {
        Self {
            ino,
            version: 1,
            mode: 0o100_644,
            uid: 0,
            gid: 0,
            isize: len,
            offset: 0,
            compr: COMPR_ZERO,
            dsize: len,
            payload: b"",
            data_crc: crc_of_zeros(len as usize),
        }
    }

    /// A compressed extent whose content is `content`.
    #[must_use]
    pub fn compressed(ino: u32, compr: u8, payload: &'a [u8], content: &'a [u8]) -> Self {
        let len = u32::try_from(content.len()).expect("test content is small");
        Self {
            ino,
            version: 1,
            mode: 0o100_644,
            uid: 0,
            gid: 0,
            isize: len,
            offset: 0,
            compr,
            dsize: len,
            payload,
            data_crc: mtd_crc(content),
        }
    }

    /// Override the inode version.
    #[must_use]
    pub const fn with_version(mut self, version: u32) -> Self {
        self.version = version;
        self
    }

    /// Override the extent offset.
    #[must_use]
    pub const fn with_offset(mut self, offset: u32) -> Self {
        self.offset = offset;
        self
    }

    /// Override the file size.
    #[must_use]
    pub const fn with_isize(mut self, isize: u32) -> Self {
        self.isize = isize;
        self
    }

    /// Override the data CRC.
    #[must_use]
    pub const fn with_data_crc(mut self, crc: u32) -> Self {
        self.data_crc = crc;
        self
    }

    /// Override the Unix mode.
    #[must_use]
    pub const fn with_mode(mut self, mode: u32) -> Self {
        self.mode = mode;
        self
    }
}

/// Builder for synthetic JFFS2 images.
pub struct ImageBuilder {
    endian: Endianness,
    magic: u16,
    image: Vec<u8>,
}

impl ImageBuilder {
    /// Create an empty image with the given byte order.
    #[must_use]
    pub fn new(endian: Endianness) -> Self {
        Self {
            endian,
            magic: JFFS2_MAGIC,
            image: Vec::new(),
        }
    }

    /// Emit subsequent nodes using the old JFFS2 magic value.
    pub fn use_old_magic(&mut self) -> &mut Self {
        self.magic = JFFS2_OLD_MAGIC;
        self
    }

    /// Append a bare node header, optionally with a deliberately bad CRC.
    pub fn raw_header(&mut self, nodetype: u16, totlen: u32, corrupt_crc: bool) -> &mut Self {
        let mut node = RawNodeHeader::new_zeroed();
        node.magic = self.u16(self.magic);
        node.nodetype = self.u16(nodetype);
        node.totlen = self.u32(totlen);

        let crc_len = offset_of!(RawNodeHeader, hdr_crc);
        let crc = mtd_crc(&node.as_bytes()[..crc_len]);
        node.hdr_crc = self.u32(if corrupt_crc { !crc } else { crc });

        self.image.extend_from_slice(node.as_bytes());
        self
    }

    /// Append arbitrary bytes.
    pub fn raw(&mut self, bytes: &[u8]) -> &mut Self {
        self.image.extend_from_slice(bytes);
        self
    }

    /// Append a directory entry node.
    pub fn dirent(
        &mut self,
        pino: u32,
        version: u32,
        ino: u32,
        name: &[u8],
        dirent_type: u8,
    ) -> &mut Self {
        let totlen = pad4(size_of::<RawDirent>() + name.len());
        let mut node = RawDirent::new_zeroed();

        node.magic = self.u16(self.magic);
        node.nodetype = self.u16(NODETYPE_DIRENT);
        node.totlen = self.u32(u32::try_from(totlen).expect("node is small"));
        node.pino = self.u32(pino);
        node.version = self.u32(version);
        node.ino = self.u32(ino);
        node.nsize = u8::try_from(name.len()).expect("dirent name fits in u8");
        node.dirent_type = dirent_type;
        node.name_crc = self.u32(mtd_crc(name));

        let crc_len = offset_of!(RawNodeHeader, hdr_crc);
        let hdr_crc = mtd_crc(&node.as_bytes()[..crc_len]);
        node.hdr_crc = self.u32(hdr_crc);

        let crc_len = offset_of!(RawDirent, node_crc);
        let node_crc = mtd_crc(&node.as_bytes()[..crc_len]);
        node.node_crc = self.u32(node_crc);

        let start = self.image.len();
        self.image.extend_from_slice(node.as_bytes());
        self.image.extend_from_slice(name);
        self.image.resize(start + totlen, 0);
        self
    }

    /// Append an inode node.
    pub fn inode(&mut self, spec: &InodeSpec<'_>) -> &mut Self {
        let totlen = pad4(size_of::<RawInode>() + spec.payload.len());
        let mut node = RawInode::new_zeroed();

        node.magic = self.u16(self.magic);
        node.nodetype = self.u16(NODETYPE_INODE);
        node.totlen = self.u32(u32::try_from(totlen).expect("node is small"));
        node.ino = self.u32(spec.ino);
        node.version = self.u32(spec.version);
        node.mode = self.u32(spec.mode);
        node.uid = self.u16(spec.uid);
        node.gid = self.u16(spec.gid);
        node.isize = self.u32(spec.isize);
        node.offset = self.u32(spec.offset);
        node.csize = self.u32(u32::try_from(spec.payload.len()).expect("payload is small"));
        node.dsize = self.u32(spec.dsize);
        node.compr = spec.compr;
        node.usercompr = spec.compr;
        node.data_crc = self.u32(spec.data_crc);

        let crc_len = offset_of!(RawNodeHeader, hdr_crc);
        let hdr_crc = mtd_crc(&node.as_bytes()[..crc_len]);
        node.hdr_crc = self.u32(hdr_crc);

        let crc_len = offset_of!(RawInode, data_crc);
        let node_crc = mtd_crc(&node.as_bytes()[..crc_len]);
        node.node_crc = self.u32(node_crc);

        let start = self.image.len();
        self.image.extend_from_slice(node.as_bytes());
        self.image.extend_from_slice(spec.payload);
        self.image.resize(start + totlen, 0);
        self
    }

    /// Add a directory entry plus its directory inode.
    pub fn add_dir(&mut self, pino: u32, name: &[u8], ino: u32) -> &mut Self {
        self.dirent(pino, 1, ino, name, DT_DIR);
        self.inode(&InodeSpec::dir(ino));
        self
    }

    /// Add a directory entry plus a regular-file inode.
    pub fn add_file(&mut self, pino: u32, name: &[u8], ino: u32, content: &[u8]) -> &mut Self {
        self.dirent(pino, 1, ino, name, DT_REG);
        self.inode(&InodeSpec::file(ino, content));
        self
    }

    /// Add a directory entry plus a symbolic-link inode.
    pub fn add_symlink(&mut self, pino: u32, name: &[u8], ino: u32, target: &[u8]) -> &mut Self {
        self.dirent(pino, 1, ino, name, DT_LNK);
        self.inode(&InodeSpec::symlink(ino, target));
        self
    }

    /// Add a deletion dirent for `name` under `pino`.
    pub fn delete(&mut self, pino: u32, name: &[u8], version: u32) -> &mut Self {
        self.dirent(pino, version, 0, name, DT_UNKNOWN);
        self
    }

    /// Finish building and return the image bytes.
    #[must_use]
    pub fn finish(self) -> Vec<u8> {
        self.image
    }

    fn u16(&self, value: u16) -> U16 {
        U16::new(value, self.endian)
    }

    fn u32(&self, value: u32) -> U32 {
        U32::new(value, self.endian)
    }
}

/// Round a node length up to the JFFS2 4-byte boundary.
fn pad4(len: usize) -> usize {
    len.next_multiple_of(4)
}
