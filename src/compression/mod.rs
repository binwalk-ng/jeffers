//! JFFS2 compression codecs.

mod lzma;
mod rtime;

use std::io::Read;

use flate2::read::ZlibDecoder;

use crate::error::{Error, Result};

/// No compression.
pub const COMPR_NONE: u8 = 0x00;
/// Run-length encoded zeroes.
pub const COMPR_ZERO: u8 = 0x01;
/// RTIME compression.
pub const COMPR_RTIME: u8 = 0x02;
/// `RubinMIPS` compression (unsupported).
pub const COMPR_RUBINMIPS: u8 = 0x03;
/// Copy compression.
pub const COMPR_COPY: u8 = 0x04;
/// `DynRubin` compression (unsupported).
pub const COMPR_DYNRUBIN: u8 = 0x05;
/// zlib compression.
pub const COMPR_ZLIB: u8 = 0x06;
/// LZO compression.
pub const COMPR_LZO: u8 = 0x07;
/// LZMA compression without the standard 13-byte header.
pub const COMPR_LZMA: u8 = 0x08;
/// LZMA compression with a properties/dictionary header but no size.
pub const COMPR_LZMA_NO_SIZE: u8 = 0x15;

pub(crate) fn zeroed_buffer(len: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    out.try_reserve_exact(len)
        .map_err(|_| Error::AllocationFailed {
            size: u64::try_from(len).unwrap_or(u64::MAX),
        })?;
    out.resize(len, 0);
    Ok(out)
}

/// Decompress a node payload into exactly `dsize` bytes.
///
/// The output buffer is sized by `dsize` up front, so callers handling
/// untrusted input must bound `dsize` themselves first (extraction does,
/// via its size limits).
///
/// # Errors
///
/// Returns an error if the compression algorithm is unsupported, the stream
/// is malformed, or the decompressed length does not match `dsize`.
pub fn decompress(algorithm: u8, data: &[u8], dsize: usize) -> Result<Vec<u8>> {
    let output = match algorithm {
        COMPR_NONE | COMPR_COPY => data.to_vec(),
        COMPR_ZERO => zeroed_buffer(dsize)?,
        COMPR_ZLIB => {
            let mut decoder = ZlibDecoder::new(data);
            let mut out = Vec::with_capacity(dsize.min(1 << 20));
            let limit = u64::try_from(dsize)
                .map_err(|_| Error::Decompression("output size does not fit in u64".into()))?
                .saturating_add(1);
            decoder
                .by_ref()
                .take(limit)
                .read_to_end(&mut out)
                .map_err(|err| Error::Decompression(format!("zlib: {err}")))?;
            out
        }
        COMPR_RTIME => rtime::decompress(data, dsize)?,
        COMPR_LZO => {
            let mut out = zeroed_buffer(dsize)?;
            let written = lzo::decompress_into(data, &mut out)
                .map_err(|err| Error::Decompression(format!("lzo: {err:?}")))?;
            if written != dsize {
                return Err(Error::Decompression(format!(
                    "lzo produced {written} bytes, expected {dsize}"
                )));
            }
            out
        }
        COMPR_LZMA => lzma::decompress(data, dsize)?,
        COMPR_LZMA_NO_SIZE => lzma::decompress_no_size(data, dsize)?,
        other => return Err(Error::UnsupportedCompression { algorithm: other }),
    };

    if output.len() != dsize {
        return Err(Error::Decompression(format!(
            "expected {dsize} decompressed bytes, got {}",
            output.len()
        )));
    }

    Ok(output)
}

/// Compute the CRC of a decompressed extent.
///
/// `data` must be the decompressed bytes. For `COMPR_ZERO` the CRC is
/// computed from `dsize` instead, so `data` may be truncated or empty.
#[must_use]
pub fn data_crc(algorithm: u8, data: &[u8], dsize: usize) -> u32 {
    if algorithm == COMPR_ZERO {
        crate::crc::crc_of_zeros(dsize)
    } else {
        crate::crc::mtd_crc(data)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::Compression;
    use flate2::write::ZlibEncoder;

    use super::*;

    #[test]
    fn none_and_copy() {
        assert_eq!(decompress(COMPR_NONE, b"hello", 5).unwrap(), b"hello");
        assert_eq!(decompress(COMPR_COPY, b"hello", 5).unwrap(), b"hello");
    }

    #[test]
    fn zeroes() {
        assert_eq!(decompress(COMPR_ZERO, b"", 4).unwrap(), vec![0; 4]);
        assert_eq!(data_crc(COMPR_ZERO, b"", 4), crate::crc::mtd_crc(&[0; 4]));
    }

    #[test]
    fn zlib() {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(b"hello world").unwrap();
        let compressed = encoder.finish().unwrap();
        assert_eq!(
            decompress(COMPR_ZLIB, &compressed, 11).unwrap(),
            b"hello world"
        );
    }

    #[test]
    fn lzo_known_block() {
        // "hello, lzo world!" compressed by liblzo2's lzo1x_1.
        let block = [
            34, 104, 101, 108, 108, 111, 44, 32, 108, 122, 111, 32, 119, 111, 114, 108, 100, 33,
            17, 0, 0,
        ];
        assert_eq!(
            decompress(COMPR_LZO, &block, 17).unwrap(),
            b"hello, lzo world!"
        );
    }

    /// Raw LZMA stream for `LZMA_TEXT` with `lc=0, lp=0, pb=0, dict=8 KiB`.
    const LZMA_BLOCK: &[u8] = &[
        0x00, 0x34, 0x1a, 0x72, 0x61, 0x72, 0x04, 0x50, 0x51, 0x2e, 0x87, 0xf5, 0x04, 0x32, 0xe2,
        0x03, 0x78, 0xce, 0xca, 0x8c, 0xff, 0xff, 0xd5, 0xae, 0x00, 0x00,
    ];
    const LZMA_TEXT: &[u8] = b"hello jffs2 lzma";

    #[test]
    fn lzma_without_header() {
        assert_eq!(
            decompress(COMPR_LZMA, LZMA_BLOCK, LZMA_TEXT.len()).unwrap(),
            LZMA_TEXT
        );
    }

    #[test]
    fn lzma_with_partial_header() {
        let mut stream = vec![0x00, 0x00, 0x20, 0x00, 0x00];
        stream.extend_from_slice(LZMA_BLOCK);
        assert_eq!(
            decompress(COMPR_LZMA_NO_SIZE, &stream, LZMA_TEXT.len()).unwrap(),
            LZMA_TEXT
        );
    }
}
