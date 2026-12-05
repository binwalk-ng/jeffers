//! On-disk structure helpers.
//!
//! JFFS2 images may be stored in either byte order. All multi-byte fields are
//! parsed through [`dyn_endian`], which stores raw bytes and converts on access
//! so that structures can be cast with `zerocopy` without alignment concerns.

pub mod dyn_endian;

use std::fmt;

/// Byte order of a JFFS2 image.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Endianness {
    /// Little-endian.
    Little,
    /// Big-endian.
    Big,
}

impl Endianness {
    /// Human-readable name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Little => "little",
            Self::Big => "big",
        }
    }

    /// Symbol used by Jefferson in its CLI output.
    #[must_use]
    pub const fn symbol(self) -> &'static str {
        match self {
            Self::Little => "<",
            Self::Big => ">",
        }
    }
}

impl fmt::Display for Endianness {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Little => write!(f, "little endian"),
            Self::Big => write!(f, "big endian"),
        }
    }
}
