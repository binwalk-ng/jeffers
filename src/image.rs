//! Input image handling.

use std::fs::File;
use std::io::Read;
use std::ops::Deref;
use std::path::{Path, PathBuf};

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
    path: PathBuf,
}

impl Image {
    /// Open an image, memory-mapping it when possible.
    ///
    /// # Errors
    ///
    /// Returns an error if the file cannot be read or is empty.
    pub fn open(path: &Path) -> Result<Self> {
        let metadata = std::fs::metadata(path)?;
        if metadata.len() == 0 {
            return Err(Error::InvalidImage("image is empty".into()));
        }

        let file = File::open(path)?;

        // Memory mapping is unsafe because the backing file could be mutated or
        // truncated while it is mapped. We treat the input as an immutable
        // forensic artifact and fall back to an owned buffer if mapping fails.
        #[allow(unsafe_code)]
        let mapped = unsafe { Mmap::map(&file) };

        let data = if let Ok(map) = mapped {
            ImageData::Mapped(map)
        } else {
            let mut buf = Vec::new();
            file.take(u64::MAX).read_to_end(&mut buf)?;
            ImageData::Owned(buf)
        };

        Ok(Self {
            data,
            path: path.to_path_buf(),
        })
    }

    /// Path the image was opened from.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Image contents.
    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        &self.data
    }

    /// Image length in bytes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// Whether the image is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }
}

impl Deref for Image {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        &self.data
    }
}

impl AsRef<[u8]> for Image {
    fn as_ref(&self) -> &[u8] {
        &self.data
    }
}
