//! RTIME decompression.
//!
//! RTIME is a small byte-oriented LZ77 variant used by older JFFS2 images.

use crate::error::{Error, Result};

/// Decompress an RTIME stream into exactly `destlen` bytes.
pub fn decompress(data: &[u8], destlen: usize) -> Result<Vec<u8>> {
    let mut out = super::zeroed_buffer(destlen)?;
    if destlen == 0 {
        return Ok(out);
    }

    let mut positions = [0usize; 256];
    let mut outpos = 0usize;
    let mut pos = 0usize;

    while outpos < destlen {
        let literal = *data.get(pos).ok_or_else(|| {
            Error::Decompression("rtime: unexpected end of input while reading literal".into())
        })?;
        pos += 1;

        out[outpos] = literal;
        outpos += 1;
        let value = usize::from(literal);

        let repeat = *data.get(pos).ok_or_else(|| {
            Error::Decompression("rtime: unexpected end of input while reading repeat count".into())
        })? as usize;
        pos += 1;

        let mut backoffs = positions[value];
        positions[value] = outpos;

        let mut remaining = repeat;
        while remaining > 0 {
            if outpos >= destlen {
                return Err(Error::Decompression(
                    "rtime: repeat exceeded output length".into(),
                ));
            }
            if backoffs >= outpos {
                return Err(Error::Decompression(
                    "rtime: back-reference points past output".into(),
                ));
            }
            out[outpos] = out[backoffs];
            outpos += 1;
            backoffs += 1;
            remaining -= 1;
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal() {
        assert_eq!(decompress(&[b'a', 0], 1).unwrap(), b"a");
    }

    #[test]
    fn overlapping_repeat() {
        assert_eq!(decompress(&[b'a', 3, b'b', 0], 5).unwrap(), b"aaaab");
    }

    #[test]
    fn truncated_input_is_an_error() {
        assert!(decompress(b"a", 1).is_err());
    }
}
