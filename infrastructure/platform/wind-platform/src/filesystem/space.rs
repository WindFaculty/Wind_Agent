//! Disk-space admission for filesystem writes (WA01 B07 seam).
//!
//! The probe is a port so the admission decision is testable without filling a
//! real disk: production uses the OS, tests inject a deterministic answer. An
//! unmeasurable volume is reported as `None` and never blocks a write on its
//! own; a write that still runs out of space fails closed with the typed
//! [`SpaceError`].

use std::path::Path;

/// Free bytes that must remain untouched even for a legitimate write.
///
/// This is the default admission floor; compositions may override it with
/// `storage.min_free_bytes`.
pub const DEFAULT_MIN_FREE_BYTES: u64 = 64 * 1024 * 1024;

/// Available-space probe for one volume/directory.
pub trait SpaceProbe: Send + Sync {
    /// Bytes available to the caller at `path`, or `None` when the volume
    /// cannot be measured (never guessed as zero).
    fn available_bytes(&self, path: &Path) -> Option<u64>;
}

/// OS-backed probe (Win32 `GetDiskFreeSpaceExW`).
#[derive(Debug, Default, Clone, Copy)]
pub struct OsSpaceProbe;

impl SpaceProbe for OsSpaceProbe {
    fn available_bytes(&self, path: &Path) -> Option<u64> {
        imp::available_bytes(path)
    }
}

/// Free and total bytes of the volume holding `path`, or `None` when the
/// volume cannot be measured. Used by the desktop Storage report, which needs
/// both numbers to render a used/total bar; a guessed total is never returned.
pub fn volume_bytes(path: &Path) -> Option<(u64, u64)> {
    imp::volume_bytes(path)
}

/// The typed outcome of an admission check.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SpaceError {
    #[error(
        "insufficient disk space at {path}: need {required} bytes plus {reserve} reserve, \
         {available} bytes available"
    )]
    Insufficient {
        path: String,
        required: u64,
        available: u64,
        reserve: u64,
    },
}

/// Admission check for `required` bytes while keeping `reserve` untouched.
///
/// A probe that cannot measure the volume is not an error: unknown space is
/// not treated as zero (the write may still succeed and, if it does not, the
/// filesystem error is mapped by the caller).
pub fn ensure_space(
    probe: &dyn SpaceProbe,
    path: &Path,
    required: u64,
    reserve: u64,
) -> Result<(), SpaceError> {
    let Some(available) = probe.available_bytes(path) else {
        return Ok(());
    };
    if available < required.saturating_add(reserve) {
        return Err(SpaceError::Insufficient {
            path: path.display().to_string(),
            required,
            available,
            reserve,
        });
    }
    Ok(())
}

#[cfg(windows)]
mod imp {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    pub fn available_bytes(path: &Path) -> Option<u64> {
        volume_bytes_impl(path).map(|(available, _)| available)
    }

    pub fn volume_bytes(path: &Path) -> Option<(u64, u64)> {
        volume_bytes_impl(path)
    }

    fn volume_bytes_impl(path: &Path) -> Option<(u64, u64)> {
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut available: u64 = 0;
        let mut total: u64 = 0;
        let mut total_free: u64 = 0;
        let ok = unsafe {
            GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, &mut total, &mut total_free)
        };
        if ok == 0 {
            None
        } else {
            Some((available, total))
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::path::Path;

    pub fn available_bytes(_path: &Path) -> Option<u64> {
        None
    }

    pub fn volume_bytes(_path: &Path) -> Option<(u64, u64)> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed(Option<u64>);

    impl SpaceProbe for Fixed {
        fn available_bytes(&self, _path: &Path) -> Option<u64> {
            self.0
        }
    }

    #[test]
    fn admission_rejects_below_the_floor_and_allows_unknown() {
        let path = Path::new("C:/tmp");
        let error = ensure_space(&Fixed(Some(10)), path, 20, 5).unwrap_err();
        assert!(matches!(
            error,
            SpaceError::Insufficient {
                required: 20,
                available: 10,
                reserve: 5,
                ..
            }
        ));

        ensure_space(&Fixed(Some(25)), path, 20, 5).expect("exact floor is allowed");
        ensure_space(&Fixed(Some(26)), path, 20, 5).expect("above the floor is allowed");
        ensure_space(&Fixed(None), path, u64::MAX, u64::MAX)
            .expect("an unmeasurable volume is not reported as full");
    }

    #[cfg(windows)]
    #[test]
    fn os_probe_reports_a_real_free_space() {
        let probe = OsSpaceProbe;
        let available = probe
            .available_bytes(&std::env::temp_dir())
            .expect("temp volume is measurable on Windows");
        assert!(available > 0, "a writable temp volume has free space");
        let (available, total) =
            volume_bytes(&std::env::temp_dir()).expect("temp volume is measurable on Windows");
        assert!(total > 0, "a real volume reports its total size");
        assert!(
            available <= total,
            "free space cannot exceed the volume total"
        );
    }
}
