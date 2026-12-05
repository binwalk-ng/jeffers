//! CRC helpers used by JFFS2.
//!
//! JFFS2 uses the raw CRC-32/ISO-HDLC update used by the Linux MTD layer: the
//! running value starts at zero and the final value is not inverted. This is
//! different from the standard `crc32()` helper, which pre- and post-inverts.

/// Compute the JFFS2/MTD CRC-32 of `data`.
#[must_use]
pub fn mtd_crc(data: &[u8]) -> u32 {
    // `crc32fast` uses the conventional pre/post-inverted representation.
    // Starting at `u32::MAX` and inverting the result gives the raw MTD value.
    let mut hasher = crc32fast::Hasher::new_with_initial(u32::MAX);
    hasher.update(data);
    !hasher.finalize()
}

/// Compute the CRC-32 of `len` zero bytes without allocating.
#[must_use]
pub fn crc_of_zeros(len: usize) -> u32 {
    const CHUNK: usize = 8192;
    let zeros = [0u8; CHUNK];
    let mut hasher = crc32fast::Hasher::new_with_initial(u32::MAX);
    let mut remaining = len;
    while remaining > 0 {
        let n = remaining.min(CHUNK);
        hasher.update(&zeros[..n]);
        remaining -= n;
    }
    !hasher.finalize()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_crc_vector() {
        // Raw MTD CRC-32, as used by JFFS2 (not the standard 0xCBF4_3926).
        assert_eq!(mtd_crc(b"123456789"), 0x2DFD_2D88);
    }

    #[test]
    fn jffs2_header_crc_matches_reference() {
        // Little-endian cleanmarker header: magic 0x1985, nodetype 0x2003,
        // totlen 12. The expected value was produced by the Linux MTD CRC.
        let header = [0x85, 0x19, 0x03, 0x20, 0x0c, 0x00, 0x00, 0x00];
        assert_eq!(mtd_crc(&header), 0xE41E_B0B1);
    }

    #[test]
    fn empty_crc_is_zero() {
        assert_eq!(mtd_crc(&[]), 0);
    }

    #[test]
    fn zero_crc_matches_buffer() {
        assert_eq!(crc_of_zeros(0), mtd_crc(&[]));
        assert_eq!(crc_of_zeros(1), mtd_crc(&[0]));
        assert_eq!(crc_of_zeros(10_000), mtd_crc(&vec![0; 10_000]));
    }
}
