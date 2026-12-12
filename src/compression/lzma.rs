//! LZMA decoding for JFFS2.
//!
//! JFFS2 uses two LZMA layouts:
//!
//! - `JFFS2_COMPR_LZMA`: the compressed stream has no `.lzma` header at all.
//! - `JFFS2_COMPR_LZMA_NO_SIZE`: the stream begins with the 5-byte
//!   properties/dictionary-size header, but the 8-byte uncompressed size is
//!   missing.
//!
//! In both cases we reconstruct a standard 13-byte `.lzma` header before
//! handing the stream to the decoder.

use std::io::Cursor;

use crate::error::{Error, Result};

const LZMA_PROPERTIES: u8 = 0;
const LZMA_DICT_SIZE: u32 = 0x2000;

/// Decompress a JFFS2 LZMA stream that has no header.
pub fn decompress(data: &[u8], dsize: usize) -> Result<Vec<u8>> {
    let mut stream = Vec::with_capacity(13 + data.len());
    stream.push(LZMA_PROPERTIES);
    stream.extend_from_slice(&LZMA_DICT_SIZE.to_le_bytes());
    stream.extend_from_slice(&(dsize as u64).to_le_bytes());
    stream.extend_from_slice(data);
    decode(&stream, dsize)
}

/// Decompress a JFFS2 LZMA stream with a 5-byte header but no size field.
pub fn decompress_no_size(data: &[u8], dsize: usize) -> Result<Vec<u8>> {
    if data.len() < 5 {
        return Err(Error::Decompression(
            "lzma: stream is shorter than the 5-byte header".into(),
        ));
    }

    let mut stream = Vec::with_capacity(13 + data.len() - 5);
    stream.extend_from_slice(&data[..5]);
    stream.extend_from_slice(&(dsize as u64).to_le_bytes());
    stream.extend_from_slice(&data[5..]);
    decode(&stream, dsize)
}

fn decode(stream: &[u8], dsize: usize) -> Result<Vec<u8>> {
    const MAX_LZMA_MEMORY: usize = 64 << 20;

    let mut input = Cursor::new(stream);
    let mut output = Vec::new();
    // The decoder limit must cover the expected output, not a fixed cap, so
    // large (already size-limited by the caller) extents still decode.
    let memlimit = MAX_LZMA_MEMORY.max(dsize.saturating_add(8 << 20));
    let options = lzma_rs::decompress::Options {
        memlimit: Some(memlimit),
        ..Default::default()
    };
    lzma_rs::lzma_decompress_with_options(&mut input, &mut output, &options)
        .map_err(|err| Error::Decompression(format!("lzma: {err}")))?;
    Ok(output)
}
