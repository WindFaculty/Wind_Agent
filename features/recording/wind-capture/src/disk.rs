//! Disk reserve admission (WA06.P3.T4).
//!
//! Recording must stop and finalize *before* the volume is exhausted. The
//! reserve is a hard floor: a write that would cross it is refused, and the
//! worker finalizes the open segment and stops with an explicit reason instead
//! of silently truncating.

use crate::error::CaptureError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskReserve {
    pub reserve_bytes: u64,
}

impl DiskReserve {
    pub fn new(reserve_bytes: u64) -> Self {
        Self { reserve_bytes }
    }

    /// May `write_bytes` be written when `free_bytes` remain?
    pub fn admit(&self, free_bytes: u64, write_bytes: u64) -> Result<(), CaptureError> {
        if free_bytes.saturating_sub(write_bytes) < self.reserve_bytes {
            return Err(CaptureError::DiskReserve {
                free_bytes,
                reserve_bytes: self.reserve_bytes,
            });
        }
        Ok(())
    }

    /// The worker must finalize and stop once free space drops below the floor.
    pub fn is_low(&self, free_bytes: u64) -> bool {
        free_bytes < self.reserve_bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_below_the_reserve_are_refused() {
        let reserve = DiskReserve::new(1_000);
        assert!(reserve.admit(5_000, 1_000).is_ok());
        assert!(reserve.admit(1_500, 600).is_err());
        assert!(reserve.is_low(900));
        assert!(!reserve.is_low(1_000));
    }
}
