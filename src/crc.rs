//! CRC helpers used by JFFS2.
//!
//! JFFS2 uses the standard CRC-32/ISO-HDLC variant, commonly called the MTD
//! CRC. `crc32fast` implements exactly that algorithm.

/// Compute the JFFS2/MTD CRC-32 of `data`.
#[must_use]
pub fn mtd_crc(data: &[u8]) -> u32 {
    crc32fast::hash(data)
}

/// Compute the CRC-32 of `len` zero bytes without allocating.
#[must_use]
pub fn crc_of_zeros(len: usize) -> u32 {
    const CHUNK: usize = 8192;
    let zeros = [0u8; CHUNK];
    let mut hasher = crc32fast::Hasher::new();
    let mut remaining = len;
    while remaining > 0 {
        let n = remaining.min(CHUNK);
        hasher.update(&zeros[..n]);
        remaining -= n;
    }
    hasher.finalize()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_crc_vector() {
        assert_eq!(mtd_crc(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn zero_crc_matches_buffer() {
        assert_eq!(crc_of_zeros(0), mtd_crc(&[]));
        assert_eq!(crc_of_zeros(1), mtd_crc(&[0]));
        assert_eq!(crc_of_zeros(10_000), mtd_crc(&vec![0; 10_000]));
    }
}
