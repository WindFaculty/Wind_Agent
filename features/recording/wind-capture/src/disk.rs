//! Disk reserve admission (WA06.P3.T4).
//!
//! Recording must stop and finalize *before* the volume is exhausted. The
//! reserve is a hard floor: a write that would cross it is refused, and the
//! worker finalizes the open segment and stops with an explicit reason instead
//! of silently truncating.
//!
//! # The free-space answer is a port
//!
//! The floor is only half the decision; the other half is *how much space is
//! left*, and that is an OS call. `wind-capture` cannot make it itself:
//! `apps/cli/src/deps.rs:447` does not list `wind-platform` among
//! `wind-capture`'s allowed internal edges (so `wind-capture -> wind-platform`
//! is a `ForbiddenEdge`, see `apps/cli/src/deps.rs:561`), and
//! `tests/architecture/forbidden_imports.rs:63` reserves `windows_sys::` to
//! `wind-platform`. So the capability takes the answer through
//! [`FreeSpaceProbe`] and the composition root supplies the real one.
//!
//! The trait is deliberately the shape of the probe that already exists —
//! `wind_platform::filesystem::space::SpaceProbe`
//! (`infrastructure/platform/wind-platform/src/filesystem/space.rs:18`), whose
//! `OsSpaceProbe` wraps `GetDiskFreeSpaceExW` — so the adapter is a
//! one-line delegation rather than a translation layer.

use std::path::Path;

use crate::error::CaptureError;

/// The floor a store applies when it is opened without an explicit reserve.
///
/// Mirrors `wind_platform::filesystem::space::DEFAULT_MIN_FREE_BYTES`
/// (`infrastructure/platform/wind-platform/src/filesystem/space.rs:15`), so the
/// two disk-admission paths in the repo cannot drift apart. A floor of zero
/// (what the store used to default to) is not a floor at all.
pub const DEFAULT_RESERVE_BYTES: u64 = 64 * 1024 * 1024;

/// Free-space probe port for the volume a store writes to.
///
/// `None` means *the volume could not be measured*, never a number. The
/// signature matches
/// `wind_platform::filesystem::space::SpaceProbe`
/// (`infrastructure/platform/wind-platform/src/filesystem/space.rs:18`), so
/// `OsSpaceProbe` adapts to it by delegation.
pub trait FreeSpaceProbe: Send + Sync {
    /// Bytes available to this caller at `path`, or `None` when the volume
    /// cannot be measured.
    fn available_bytes(&self, path: &Path) -> Option<u64>;
}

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

    /// Admit against a free-space answer that may be *unmeasured*.
    ///
    /// `None` is not treated as zero: an unmeasured volume is not a full
    /// volume, and the write that actually runs out of space fails at the
    /// syscall with a typed `StoreIo` rather than silently truncating. This is
    /// the decision the platform's own admission check already makes
    /// (`infrastructure/platform/wind-platform/src/filesystem/space.rs:60`).
    /// What must never happen is inventing a number for the unknown case — an
    /// invented number makes the refusal below look measured when it is not.
    pub fn admit_measured(
        &self,
        available: Option<u64>,
        write_bytes: u64,
    ) -> Result<(), CaptureError> {
        match available {
            Some(free) => self.admit(free, write_bytes),
            None => Ok(()),
        }
    }

    /// `is_low` for the same unmeasured-or-measured answer. An unmeasurable
    /// volume is never reported as low, for the same reason.
    pub fn is_low_measured(&self, available: Option<u64>) -> bool {
        available.is_some_and(|free| self.is_low(free))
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

    /// An unmeasured volume is admitted, and a measured one is gated. The
    /// unknown case must never be turned into a number.
    #[test]
    fn an_unmeasured_volume_is_admitted_and_a_measured_one_is_gated() {
        let reserve = DiskReserve::new(1_000);
        assert!(reserve.admit_measured(None, u64::MAX).is_ok());
        assert!(!reserve.is_low_measured(None));
        assert!(reserve.admit_measured(Some(1_050), 100).is_err());
        assert!(reserve.admit_measured(Some(100_000), 100).is_ok());
        assert!(reserve.is_low_measured(Some(10)));
    }
}
