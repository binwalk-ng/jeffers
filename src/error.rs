//! Error types.

use std::io;
use std::path::PathBuf;
use thiserror::Error;

/// Result type used throughout the crate.
pub type Result<T> = std::result::Result<T, Error>;

/// Errors returned while scanning or extracting a JFFS2 image.
#[derive(Debug, Error)]
pub enum Error {
    /// An I/O operation failed.
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),

    /// The input is not a usable JFFS2 image.
    #[error("invalid JFFS2 image: {0}")]
    InvalidImage(String),

    /// The input image is empty.
    #[error("image is empty")]
    EmptyImage,

    /// A node is structurally invalid.
    #[error("corrupt node at offset {offset:#x}: {reason}")]
    CorruptNode {
        /// Offset of the node in the image.
        offset: u64,
        /// Human-readable reason.
        reason: String,
    },

    /// A compressed payload could not be decoded.
    #[error("decompression failed: {0}")]
    Decompression(String),

    /// A compression algorithm is not supported.
    #[error("unsupported compression algorithm {algorithm:#04x}")]
    UnsupportedCompression {
        /// JFFS2 compression identifier.
        algorithm: u8,
    },

    /// A name or path is unsafe to extract.
    #[error("unsafe path: {0}")]
    UnsafePath(String),

    /// The requested operation is not available on this platform.
    #[error("unsupported on this platform: {0}")]
    UnsupportedPlatform(String),

    /// The output directory already exists and `--force` was not supplied.
    #[error("destination already exists: {0} (use --force to overwrite)")]
    DestinationExists(PathBuf),

    /// A value exceeds the configured safety limit.
    #[error("value {value} exceeds the configured limit of {limit}")]
    LimitExceeded {
        /// The value that was too large.
        value: u64,
        /// The configured limit.
        limit: u64,
    },

    /// A buffer could not be allocated.
    #[error("failed to allocate {size} bytes")]
    AllocationFailed {
        /// Requested allocation size.
        size: u64,
    },
}

impl Error {
    /// Process exit code compatible with Jefferson.
    ///
    /// Jefferson exits with `-1` (255) when the destination already exists or
    /// the image is empty, and with `1` for other failures.
    #[must_use]
    pub const fn exit_code(&self) -> u8 {
        match self {
            Self::DestinationExists(_) | Self::EmptyImage => 255,
            _ => 1,
        }
    }
}
