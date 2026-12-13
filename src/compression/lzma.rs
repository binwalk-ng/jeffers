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

use std::io::{BufRead, Cursor, Read};

use crate::error::{Error, Result};

const LZMA_PROPERTIES: u8 = 0;
const LZMA_DICT_SIZE: u32 = 0x2000;

/// Decompress a JFFS2 LZMA stream that has no header into `output`
/// (cleared first; capacity is retained for the next extent).
pub fn decompress(data: &[u8], dsize: usize, output: &mut Vec<u8>) -> Result<()> {
    let mut header = [0u8; 13];
    header[0] = LZMA_PROPERTIES;
    header[1..5].copy_from_slice(&LZMA_DICT_SIZE.to_le_bytes());
    header[5..13].copy_from_slice(&(dsize as u64).to_le_bytes());
    decode(Cursor::new(&header).chain(Cursor::new(data)), dsize, output)
}

/// Decompress a JFFS2 LZMA stream with a 5-byte header but no size field
/// into `output` (cleared first; capacity is retained for the next extent).
pub fn decompress_no_size(data: &[u8], dsize: usize, output: &mut Vec<u8>) -> Result<()> {
    let Some((header, rest)) = data.split_first_chunk::<5>() else {
        return Err(Error::Decompression(
            "lzma: stream is shorter than the 5-byte header".into(),
        ));
    };

    let mut stream_header = [0u8; 13];
    stream_header[..5].copy_from_slice(header);
    stream_header[5..13].copy_from_slice(&(dsize as u64).to_le_bytes());
    decode(
        Cursor::new(&stream_header).chain(Cursor::new(rest)),
        dsize,
        output,
    )
}

fn decode(stream: impl BufRead, dsize: usize, output: &mut Vec<u8>) -> Result<()> {
    const MAX_LZMA_MEMORY: usize = 64 << 20;

    let mut input = stream;
    output.clear();
    // The decompressed size is known up front, so reserve it exactly
    // instead of growing the (retained) buffer geometrically.
    super::reserve_exact(output, dsize)?;
    // The decoder limit must cover the expected output, not a fixed cap, so
    // large (already size-limited by the caller) extents still decode.
    let memlimit = MAX_LZMA_MEMORY.max(dsize.saturating_add(8 << 20));
    let options = lzma_rs::decompress::Options {
        memlimit: Some(memlimit),
        ..Default::default()
    };
    lzma_rs::lzma_decompress_with_options(&mut input, output, &options)
        .map_err(|err| Error::Decompression(format!("lzma: {err}")))?;
    Ok(())
}
