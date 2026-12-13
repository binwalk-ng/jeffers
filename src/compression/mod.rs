//! JFFS2 compression codecs.

mod lzma;
mod rtime;

use flate2::{Decompress, FlushDecompress, Status};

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

fn reserve_exact(out: &mut Vec<u8>, additional: usize) -> Result<()> {
    out.try_reserve_exact(additional)
        .map_err(|_| Error::AllocationFailed {
            size: u64::try_from(additional).unwrap_or(u64::MAX),
        })
}

/// Reusable extent decoder, amortizing the zlib state and output buffer
/// across extents. Returned slices are overwritten by the next call.
pub(crate) struct Decoder {
    // Lazy: no zlib extent, no allocation.
    zlib: Option<Decompress>,
    out: Vec<u8>,
}

impl Decoder {
    pub(crate) const fn new() -> Self {
        Self {
            zlib: None,
            out: Vec::new(),
        }
    }

    /// Zero-filled buffer of `len` bytes, reusing prior capacity.
    pub(crate) fn zeroed(&mut self, len: usize) -> Result<&[u8]> {
        self.out.clear();
        reserve_exact(&mut self.out, len)?;
        self.out.resize(len, 0);
        Ok(&self.out)
    }

    /// Decompress one extent into the reusable buffer, returning exactly
    /// `dsize` bytes. Callers handling untrusted input must bound `dsize`
    /// themselves first (extraction does, via its size limits).
    ///
    /// # Errors
    ///
    /// Returns an error if the compression algorithm is unsupported, the
    /// stream is malformed, allocation fails, or the decompressed length
    /// does not match `dsize`.
    pub(crate) fn decompress(&mut self, algorithm: u8, data: &[u8], dsize: usize) -> Result<&[u8]> {
        self.fill(algorithm, data, dsize)?;
        Ok(&self.out)
    }

    fn fill(&mut self, algorithm: u8, data: &[u8], dsize: usize) -> Result<()> {
        self.out.clear();
        match algorithm {
            COMPR_NONE | COMPR_COPY => {
                reserve_exact(&mut self.out, data.len())?;
                self.out.extend_from_slice(data);
            }
            COMPR_ZERO => {
                reserve_exact(&mut self.out, dsize)?;
                self.out.resize(dsize, 0);
            }
            COMPR_ZLIB => self.zlib_into(data, dsize)?,
            COMPR_RTIME => rtime::decompress_into(data, dsize, &mut self.out)?,
            COMPR_LZO => {
                reserve_exact(&mut self.out, dsize)?;
                self.out.resize(dsize, 0);
                let written = lzo::decompress_into(data, &mut self.out)
                    .map_err(|err| Error::Decompression(format!("lzo: {err:?}")))?;
                if written != dsize {
                    return Err(Error::Decompression(format!(
                        "lzo produced {written} bytes, expected {dsize}"
                    )));
                }
            }
            COMPR_LZMA => lzma::decompress(data, dsize, &mut self.out)?,
            COMPR_LZMA_NO_SIZE => lzma::decompress_no_size(data, dsize, &mut self.out)?,
            other => return Err(Error::UnsupportedCompression { algorithm: other }),
        }

        if self.out.len() != dsize {
            return Err(Error::Decompression(format!(
                "expected {dsize} decompressed bytes, got {}",
                self.out.len()
            )));
        }
        Ok(())
    }

    fn zlib_into(&mut self, data: &[u8], dsize: usize) -> Result<()> {
        // Growth floor, then roughly doubling.
        const MIN_CHUNK: usize = 32 << 10;

        let zlib = self.zlib.get_or_insert_with(|| Decompress::new(true));
        zlib.reset(true);

        // Bound each call by the remaining limit, not by spare capacity
        // (which may be retained from a larger extent): grow toward
        // `dsize + 1` only as bytes are produced, and let `fill`'s length
        // check reject oversized expansions at the sentinel byte.
        let limit = dsize.saturating_add(1);
        let mut input = data;
        loop {
            if self.out.len() >= limit {
                break;
            }

            let start = self.out.len();
            let target = start + (limit - start).min(start.saturating_add(1).max(MIN_CHUNK));
            // Reserve from length, so this covers the resize below (a
            // no-op when retained capacity already reaches `target`).
            reserve_exact(&mut self.out, target - start)?;
            self.out.resize(target, 0);

            let before_in = zlib.total_in();
            let before_out = zlib.total_out();
            let status = zlib
                .decompress(input, &mut self.out[start..target], FlushDecompress::None)
                .map_err(|err| Error::Decompression(format!("zlib: {err}")))?;
            let consumed = usize::try_from(zlib.total_in() - before_in)
                .unwrap_or(usize::MAX)
                .min(input.len());
            let written = usize::try_from(zlib.total_out() - before_out)
                .unwrap_or(usize::MAX)
                .min(target - start);
            self.out.truncate(start + written);
            input = &input[consumed..];

            if matches!(status, Status::StreamEnd) {
                break;
            }
            if consumed == 0 && written == 0 {
                // Stalled with output space available: input ran out.
                return Err(Error::Decompression("zlib: unexpected end of input".into()));
            }
        }
        Ok(())
    }
}

/// Decompress a node payload into exactly `dsize` bytes.
///
/// Several codecs size their output by `dsize` up front, so callers handling
/// untrusted input must bound `dsize` themselves first (extraction does,
/// via its size limits).
///
/// # Errors
///
/// Returns an error if the compression algorithm is unsupported, the stream
/// is malformed, or the decompressed length does not match `dsize`.
pub fn decompress(algorithm: u8, data: &[u8], dsize: usize) -> Result<Vec<u8>> {
    // Hand over the decoder's buffer instead of copying it.
    let mut decoder = Decoder::new();
    decoder.fill(algorithm, data, dsize)?;
    Ok(std::mem::take(&mut decoder.out))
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

    fn zlib_stream(payload: &[u8]) -> Vec<u8> {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(payload).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn decoder_reuse_across_codecs_and_sizes() {
        let mut decoder = Decoder::new();
        let small = zlib_stream(b"hello world");
        let large_payload: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let large = zlib_stream(&large_payload);

        let run = |decoder: &mut Decoder, algorithm: u8, data: &[u8], dsize: usize| {
            decoder.decompress(algorithm, data, dsize).unwrap().to_vec()
        };

        assert_eq!(run(&mut decoder, COMPR_ZLIB, &small, 11), b"hello world");
        // Interleaved codecs must not disturb the retained zlib state; the
        // next zlib extent resets it.
        assert_eq!(run(&mut decoder, COMPR_NONE, b"abc", 3), b"abc");
        assert_eq!(run(&mut decoder, COMPR_ZERO, b"", 4), vec![0; 4]);
        assert_eq!(
            run(&mut decoder, COMPR_LZMA, LZMA_BLOCK, LZMA_TEXT.len()),
            LZMA_TEXT
        );
        assert_eq!(
            run(&mut decoder, COMPR_ZLIB, &large, large_payload.len()),
            large_payload
        );
        assert_eq!(decoder.zeroed(3).unwrap(), [0, 0, 0]);
        // A smaller extent after a large one reuses the buffer (truncated
        // to the new length) and still yields exact bytes.
        assert_eq!(run(&mut decoder, COMPR_ZLIB, &small, 11), b"hello world");
        assert_eq!(run(&mut decoder, COMPR_ZLIB, &zlib_stream(b""), 0), b"");
    }

    #[test]
    fn zlib_oversized_truncated_and_huge_claims_are_errors() {
        let compressed = zlib_stream(&[b'x'; 64]);

        // Expands past the declared size.
        assert!(decompress(COMPR_ZLIB, &compressed, 10).is_err());
        // Truncated stream and empty input.
        assert!(decompress(COMPR_ZLIB, &compressed[..compressed.len() - 3], 64).is_err());
        assert!(decompress(COMPR_ZLIB, b"", 64).is_err());
        // A huge claimed size over a tiny payload is a length mismatch, not
        // a giant up-front allocation.
        assert!(decompress(COMPR_ZLIB, &zlib_stream(b"hi"), 1 << 40).is_err());

        // The reused decoder recovers after each of those failures.
        let mut decoder = Decoder::new();
        assert!(decoder.decompress(COMPR_ZLIB, &compressed, 10).is_err());
        assert!(decoder.decompress(COMPR_ZLIB, b"", 64).is_err());
        assert_eq!(
            decoder.decompress(COMPR_ZLIB, &compressed, 64).unwrap(),
            [b'x'; 64]
        );

        // Retained capacity from a large extent must not widen the cap for
        // a later small extent: oversized output stops at the sentinel.
        let big = zlib_stream(&vec![b'z'; 100_000]);
        assert_eq!(
            decoder.decompress(COMPR_ZLIB, &big, 100_000).unwrap().len(),
            100_000
        );
        let err = decoder.decompress(COMPR_ZLIB, &compressed, 10).unwrap_err();
        assert_eq!(
            err.to_string(),
            "decompression failed: expected 10 decompressed bytes, got 11"
        );
        assert_eq!(
            decoder.decompress(COMPR_ZLIB, &compressed, 64).unwrap(),
            [b'x'; 64]
        );
    }

    #[test]
    fn zlib_growth_reserves_exactly_from_length() {
        // Growth must reserve from the current length, not capacity, or a
        // later `resize` allocates with its own growth policy (observed
        // capacity overshooting the exact 100_001 target).
        let mut decoder = Decoder::new();
        let mid = zlib_stream(&vec![b'y'; 40_000]);
        decoder.decompress(COMPR_ZLIB, &mid, 40_000).unwrap();
        let big = zlib_stream(&vec![b'z'; 100_000]);
        decoder.decompress(COMPR_ZLIB, &big, 100_000).unwrap();
        assert_eq!(decoder.out.capacity(), 100_001);
    }
}
