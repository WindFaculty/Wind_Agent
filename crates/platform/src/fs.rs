//! Write-through file replacement, moves, deletion and final-path resolution.
//!
//! Raw Win32 error codes are preserved on [`crate::PlatformError::win32_code`].

use std::path::{Path, PathBuf};

/// Reserved DOS device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`,
/// `LPT1`–`LPT9`), case-insensitively, with or without an extension.
pub fn is_device_name(file_name: &str) -> bool {
    let base = file_name
        .trim_end_matches([' ', '.'])
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    if matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return true;
    }
    let bytes = base.as_bytes();
    bytes.len() == 4
        && (bytes.starts_with(b"COM") || bytes.starts_with(b"LPT"))
        && bytes[3].is_ascii_digit()
        && bytes[3] != b'0'
}

#[cfg(windows)]
mod imp {
    use std::{
        os::windows::ffi::{OsStrExt, OsStringExt},
        path::{Path, PathBuf},
        ptr,
        time::Duration,
    };

    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE},
        Storage::FileSystem::{
            CreateFileW, DeleteFileW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
            FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, GetFileAttributesW, GetFinalPathNameByHandleW,
            INVALID_FILE_ATTRIBUTES, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
            MoveFileExW, OPEN_EXISTING, REPLACEFILE_WRITE_THROUGH, ReplaceFileW, VOLUME_NAME_DOS,
        },
    };

    use super::strip_verbatim;
    use crate::error::PlatformError;

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    /// Maximum `ReplaceFileW` attempts before falling back to `MoveFileExW`.
    pub(super) const REPLACE_MAX_ATTEMPTS: usize = 10;

    /// Backoff before the retry following failed attempt `attempt` (0-based):
    /// 20 ms growing by 10 ms, capped at 50 ms; all retries together take
    /// 390 ms, well under the ~2 s budget.
    pub(super) fn replace_backoff(attempt: usize) -> Duration {
        Duration::from_millis((20 + attempt as u64 * 10).min(50))
    }

    /// Transient `ReplaceFileW` failures: the target (or replacement) is
    /// briefly held by another process (VM share server, sync, antivirus).
    pub(super) fn is_transient_replace_error(error: &PlatformError) -> bool {
        matches!(error.win32_code(), Some(5 | 32 | 33 | 1175 | 1176 | 1177))
    }

    /// Calls `op`, retrying while `is_transient` accepts the error: at most
    /// [`REPLACE_MAX_ATTEMPTS`] attempts with [`replace_backoff`] between
    /// them. The last error is returned when attempts run out; a
    /// non-transient error is returned immediately.
    pub(super) fn retry_transient<T, E, F>(
        mut op: F,
        is_transient: impl Fn(&E) -> bool,
    ) -> Result<T, E>
    where
        F: FnMut() -> Result<T, E>,
    {
        for attempt in 0..REPLACE_MAX_ATTEMPTS {
            match op() {
                Ok(value) => return Ok(value),
                Err(error) => {
                    if attempt + 1 == REPLACE_MAX_ATTEMPTS || !is_transient(&error) {
                        return Err(error);
                    }
                    std::thread::sleep(replace_backoff(attempt));
                }
            }
        }
        unreachable!("the loop returns on its last attempt");
    }

    /// Atomically replace `target` with `replacement` (same volume).
    ///
    /// A target briefly held open by another process makes `ReplaceFileW`
    /// fail transiently (5/32/33/1175/1176/1177), so it is retried with a
    /// short growing backoff; after the retries, `MoveFileExW` with
    /// `MOVEFILE_REPLACE_EXISTING` is the fallback, and only then is the
    /// error returned.
    ///
    /// Care with 1175/1176/1177: a failed `ReplaceFileW` may already have
    /// moved the replacement internally (1177 leaves the original as the
    /// backup file; 1175 can fail removing the old file after the move).
    /// So retries replay the stored error instead of calling `ReplaceFileW`
    /// with a vanished replacement (which would mask it with ENOENT), and
    /// the `MoveFileExW` fallback runs only while the replacement still
    /// exists. When it has been consumed, the original error is surfaced
    /// untouched for the caller's journal rollback to act on; no file is
    /// moved or deleted here, so no data is lost.
    pub fn replace_file(target: &Path, replacement: &Path) -> Result<(), PlatformError> {
        let target_wide = wide(target);
        let replacement_wide = wide(replacement);
        let mut last_error: Option<PlatformError> = None;
        let result = retry_transient(
            || {
                if let Some(error) = &last_error
                    && !replacement.exists()
                {
                    return Err(error.clone());
                }
                // SAFETY: both strings are valid NUL-terminated buffers.
                let ok = unsafe {
                    ReplaceFileW(
                        target_wide.as_ptr(),
                        replacement_wide.as_ptr(),
                        ptr::null(),
                        REPLACEFILE_WRITE_THROUGH,
                        ptr::null(),
                        ptr::null(),
                    )
                };
                if ok == 0 {
                    let error = PlatformError::from_last_error("ReplaceFileW");
                    last_error = Some(error.clone());
                    return Err(error);
                }
                Ok(())
            },
            is_transient_replace_error,
        );
        match result {
            Ok(()) => Ok(()),
            Err(error) if is_transient_replace_error(&error) && replacement.exists() => {
                // Fallback failed too: surface the original error, whose code
                // (e.g. sharing violation 32) callers map to `FileLocked`,
                // instead of the fallback's less specific access-denied.
                move_file(replacement, target, true).map_err(|_| error)
            }
            Err(error) => Err(error),
        }
    }

    /// Move `from` to `to`, optionally replacing an existing destination.
    pub fn move_file(from: &Path, to: &Path, replace_existing: bool) -> Result<(), PlatformError> {
        let from = wide(from);
        let to = wide(to);
        let mut flags = MOVEFILE_WRITE_THROUGH;
        if replace_existing {
            flags |= MOVEFILE_REPLACE_EXISTING;
        }
        // SAFETY: both strings are valid NUL-terminated buffers.
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), flags) } == 0 {
            return Err(PlatformError::from_last_error("MoveFileExW"));
        }
        Ok(())
    }

    pub fn delete_file(path: &Path) -> Result<(), PlatformError> {
        let path = wide(path);
        // SAFETY: path is a valid NUL-terminated buffer.
        if unsafe { DeleteFileW(path.as_ptr()) } == 0 {
            return Err(PlatformError::from_last_error("DeleteFileW"));
        }
        Ok(())
    }

    struct HandleGuard(HANDLE);

    impl Drop for HandleGuard {
        fn drop(&mut self) {
            // SAFETY: handle is owned by this guard and closed exactly once.
            unsafe { CloseHandle(self.0) };
        }
    }

    /// Canonical path with the `\\?\` long-path prefix kept.
    pub fn final_path(path: &Path) -> Result<PathBuf, PlatformError> {
        let path = wide(path);
        // SAFETY: path is valid; the handle is closed by HandleGuard.
        let handle = unsafe {
            CreateFileW(
                path.as_ptr(),
                FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(PlatformError::from_last_error("CreateFileW"));
        }
        let handle = HandleGuard(handle);
        let mut buffer = vec![0u16; 260];
        loop {
            // SAFETY: buffer is valid for buffer.len() UTF-16 units.
            let length = unsafe {
                GetFinalPathNameByHandleW(
                    handle.0,
                    buffer.as_mut_ptr(),
                    buffer.len() as u32,
                    VOLUME_NAME_DOS | FILE_NAME_NORMALIZED,
                )
            };
            if length == 0 {
                return Err(PlatformError::from_last_error("GetFinalPathNameByHandleW"));
            }
            if (length as usize) < buffer.len() {
                buffer.truncate(length as usize);
                return Ok(PathBuf::from(std::ffi::OsString::from_wide(&buffer)));
            }
            buffer.resize(length as usize + 1, 0);
        }
    }

    /// Canonical path without the `\\?\` prefix, for display.
    pub fn final_path_display(path: &Path) -> Result<PathBuf, PlatformError> {
        final_path(path).map(|path| strip_verbatim(&path))
    }

    pub fn is_reparse_point(path: &Path) -> bool {
        let path = wide(path);
        // SAFETY: path is a valid NUL-terminated buffer.
        let attributes = unsafe { GetFileAttributesW(path.as_ptr()) };
        attributes != INVALID_FILE_ATTRIBUTES && attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
}

#[cfg(not(windows))]
mod imp {
    use std::path::{Path, PathBuf};

    use crate::error::PlatformError;

    pub fn replace_file(target: &Path, replacement: &Path) -> Result<(), PlatformError> {
        std::fs::rename(replacement, target)
            .map_err(|error| PlatformError::new("rename", None, error.to_string()))
    }

    pub fn move_file(from: &Path, to: &Path, replace_existing: bool) -> Result<(), PlatformError> {
        if !replace_existing && to.exists() {
            return Err(PlatformError::new(
                "move",
                None,
                "destination already exists",
            ));
        }
        std::fs::rename(from, to)
            .map_err(|error| PlatformError::new("move", None, error.to_string()))
    }

    pub fn delete_file(path: &Path) -> Result<(), PlatformError> {
        std::fs::remove_file(path)
            .map_err(|error| PlatformError::new("delete", None, error.to_string()))
    }

    pub fn final_path(path: &Path) -> Result<PathBuf, PlatformError> {
        std::fs::canonicalize(path)
            .map_err(|error| PlatformError::new("canonicalize", None, error.to_string()))
    }

    pub fn final_path_display(path: &Path) -> Result<PathBuf, PlatformError> {
        final_path(path).map(|path| super::strip_verbatim(&path))
    }

    pub fn is_reparse_point(path: &Path) -> bool {
        std::fs::symlink_metadata(path)
            .map(|metadata| metadata.file_type().is_symlink())
            .unwrap_or(false)
    }
}

/// Remove the `\\?\` / `\\?\UNC\` verbatim prefixes from a canonical path.
pub fn strip_verbatim(path: &Path) -> PathBuf {
    let display = path.as_os_str().to_string_lossy();
    if let Some(rest) = display.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = display.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

pub use imp::{
    delete_file, final_path, final_path_display, is_reparse_point, move_file, replace_file,
};

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    use super::imp::{
        REPLACE_MAX_ATTEMPTS, is_transient_replace_error, replace_backoff, retry_transient,
    };
    use super::is_device_name;
    #[cfg(windows)]
    use crate::error::PlatformError;

    #[test]
    fn reserved_device_names_are_detected_with_and_without_extensions() {
        for name in [
            "CON",
            "con",
            "PRN",
            "AUX",
            "NUL",
            "COM1",
            "com9",
            "LPT1",
            "lpt9",
            "CON.txt",
            "aux.tar.gz",
            "NUL.",
            "CON ",
        ] {
            assert!(is_device_name(name), "{name}");
        }
        for name in [
            "",
            "COM0",
            "COM10",
            "LPT0",
            "console",
            "null.txt",
            "auxiliary",
            "com1x",
        ] {
            assert!(!is_device_name(name), "{name}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn transient_replace_codes_are_classified() {
        for code in [5, 32, 33, 1175, 1176, 1177] {
            let error = PlatformError::new("ReplaceFileW", Some(code), "transient");
            assert!(is_transient_replace_error(&error), "{code}");
        }
        for code in [2, 3, 80, 183] {
            let error = PlatformError::new("ReplaceFileW", Some(code), "permanent");
            assert!(!is_transient_replace_error(&error), "{code}");
        }
        let error = PlatformError::invalid_argument("ReplaceFileW", "no code");
        assert!(!is_transient_replace_error(&error));
    }

    #[cfg(windows)]
    #[test]
    fn replace_backoff_stays_between_20_and_50_ms_within_budget() {
        let mut previous = std::time::Duration::ZERO;
        let mut total = std::time::Duration::ZERO;
        for attempt in 0..REPLACE_MAX_ATTEMPTS - 1 {
            let delay = replace_backoff(attempt);
            assert!(
                delay >= std::time::Duration::from_millis(20)
                    && delay <= std::time::Duration::from_millis(50),
                "attempt {attempt}: {delay:?}"
            );
            assert!(delay >= previous, "attempt {attempt} must not shrink");
            previous = delay;
            total += delay;
        }
        assert!(total < std::time::Duration::from_secs(2), "{total:?}");
    }

    #[cfg(windows)]
    #[test]
    fn retry_transient_succeeds_after_transient_failures() {
        let mut calls = 0;
        let result = retry_transient(
            || {
                calls += 1;
                if calls <= 2 {
                    Err(1175u32)
                } else {
                    Ok("replaced")
                }
            },
            |code| matches!(code, 5 | 32 | 33 | 1175 | 1176 | 1177),
        );
        assert_eq!(result, Ok("replaced"));
        assert_eq!(calls, 3);
    }

    #[cfg(windows)]
    #[test]
    fn retry_transient_returns_non_transient_errors_immediately() {
        let mut calls = 0;
        let result: Result<(), u32> = retry_transient(
            || {
                calls += 1;
                Err(2u32)
            },
            |code| matches!(code, 5 | 32 | 33 | 1175 | 1176 | 1177),
        );
        assert_eq!(result, Err(2));
        assert_eq!(calls, 1);
    }

    #[cfg(windows)]
    #[test]
    fn retry_transient_gives_up_after_max_attempts_with_last_error() {
        let mut calls = 0;
        let result: Result<(), u32> = retry_transient(
            || {
                calls += 1;
                Err(32u32)
            },
            |code| matches!(code, 5 | 32 | 33 | 1175 | 1176 | 1177),
        );
        assert_eq!(result, Err(32));
        assert_eq!(calls, REPLACE_MAX_ATTEMPTS);
    }
}
