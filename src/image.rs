//! Input image handling.

use std::fs::File;
use std::io::Read;
use std::ops::Deref;
use std::path::Path;

use memmap2::Mmap;

use crate::error::{Error, Result};

enum ImageData {
    Mapped(Mmap),
    Owned(Vec<u8>),
}

impl Deref for ImageData {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Mapped(map) => map,
            Self::Owned(buf) => buf,
        }
    }
}

/// A read-only JFFS2 image.
pub struct Image {
    data: ImageData,
}

impl Image {
    /// Open an image, memory-mapping it when possible.
    ///
    /// # Errors
    ///
    /// Returns an error if the file cannot be read or is empty.
    pub fn open(path: &Path) -> Result<Self> {
        let file = File::open(path)?;
        if file.metadata()?.len() == 0 {
            return Err(Error::EmptyImage);
        }

        // Memory mapping is unsafe because the backing file could be mutated or
        // truncated while it is mapped. We treat the input as an immutable
        // forensic artifact and fall back to an owned buffer if mapping fails.
        #[allow(unsafe_code)]
        let mapped = unsafe { Mmap::map(&file) };

        let data = if let Ok(map) = mapped {
            ImageData::Mapped(map)
        } else {
            let mut buf = Vec::new();
            (&file).read_to_end(&mut buf)?;
            if buf.is_empty() {
                return Err(Error::EmptyImage);
            }
            ImageData::Owned(buf)
        };

        Ok(Self { data })
    }
}

impl Deref for Image {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        &self.data
    }
}
