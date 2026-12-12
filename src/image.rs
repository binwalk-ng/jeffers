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

        // Memory mapping is unsafe because the backing file could be mutated or
        // truncated while it is mapped; access after truncation can raise
        // SIGBUS. We treat the input as an immutable forensic artifact, map
        // when possible, and fall back to an owned buffer otherwise. A
        // reported length of zero goes straight to the fallback: special
        // files can report 0 while still having content.
        let data = if file.metadata()?.len() == 0 {
            ImageData::Owned(read_capped(&file)?)
        } else {
            #[allow(unsafe_code)]
            let mapped = unsafe { Mmap::map(&file) };
            if let Ok(map) = mapped {
                ImageData::Mapped(map)
            } else {
                ImageData::Owned(read_all(&file)?)
            }
        };

        if data.is_empty() {
            return Err(Error::EmptyImage);
        }

        Ok(Self { data })
    }
}

fn read_all(mut file: &File) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)?;
    Ok(buf)
}

/// Read a file whose reported length is zero (special files can still have
/// content). The cap keeps endless streams from being read forever.
fn read_capped(mut file: &File) -> Result<Vec<u8>> {
    const MAX_UNREPORTED_SIZE: u64 = 4 << 30;

    let mut buf = Vec::new();
    file.by_ref()
        .take(MAX_UNREPORTED_SIZE + 1)
        .read_to_end(&mut buf)?;
    if u64::try_from(buf.len()).unwrap_or(u64::MAX) > MAX_UNREPORTED_SIZE {
        return Err(Error::InvalidImage(
            "image from a zero-length special file exceeds 4 GiB".into(),
        ));
    }
    Ok(buf)
}

impl Deref for Image {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        &self.data
    }
}
