//! JFFS2 filesystem extraction.
//!
//! This crate implements the on-disk JFFS2 format directly. It is designed for
//! untrusted images: parsing is bounds-checked, extraction is confined to the
//! destination directory, and malformed nodes are reported rather than causing
//! panics.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod compression;
pub mod crc;
pub mod error;
pub mod extract;
pub mod fs;
pub mod image;
pub mod node;
pub mod scan;
pub mod structures;

pub use error::{Error, Result};
pub use extract::{
    ExtractOptions, ExtractReport, MAX_DEVICE_PAYLOAD, MAX_SYMLINK_TARGET, MetadataOptions,
    NamePolicy, extract,
};
pub use image::Image;
pub use scan::{
    CrcPolicy, NodeIndex, ScanOptions, ScanStats, detect_endian, scan, scan_with_options,
};
