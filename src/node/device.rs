//! Device node payloads.

use zerocopy::FromBytes;

use crate::structures::Endianness;

use super::raw::{RawDeviceNew, RawDeviceOld};

/// A decoded device identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceId {
    /// Device major number.
    pub major: u32,
    /// Device minor number.
    pub minor: u32,
}

/// Decode the payload of a JFFS2 device inode.
///
/// Old-format device nodes store a 16-bit ID; new-format nodes store a 32-bit
/// Linux device number.
#[must_use]
pub fn decode_device(data: &[u8], endian: Endianness) -> Option<DeviceId> {
    match data.len() {
        2 => {
            let (raw, _) = RawDeviceOld::ref_from_prefix(data).ok()?;
            let old = raw.id.get(endian);
            Some(DeviceId {
                major: u32::from((old >> 8) & 0xFF),
                minor: u32::from(old & 0xFF),
            })
        }
        4 => {
            let (raw, _) = RawDeviceNew::ref_from_prefix(data).ok()?;
            let new = raw.id.get(endian);
            Some(DeviceId {
                major: (new & 0x000F_FF00) >> 8,
                minor: (new & 0x0000_00FF) | ((new >> 12) & 0x000F_FF00),
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_device() {
        assert_eq!(
            decode_device(&[0x12, 0x34], Endianness::Big),
            Some(DeviceId {
                major: 0x12,
                minor: 0x34
            })
        );
    }

    #[test]
    fn new_device() {
        // major 0x123, minor 0x456
        let raw = (0x123u32 << 8) | (0x456u32 & 0xFF) | ((0x456u32 & 0xFFF00) << 12);
        let bytes = raw.to_le_bytes();
        assert_eq!(
            decode_device(&bytes, Endianness::Little),
            Some(DeviceId {
                major: 0x123,
                minor: 0x456
            })
        );
    }
}
