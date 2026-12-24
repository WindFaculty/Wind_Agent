//! Microsoft Edge discovery (registry App Paths, then Program Files) and
//! window activation for manual takeover (DES-G4-052, DES-G4-056).

use std::path::PathBuf;

/// Finds Microsoft Edge (`msedge.exe`), checking the Windows App Paths
/// registry keys first and then standard Program Files locations.
#[must_use]
pub fn find_edge() -> Option<PathBuf> {
    imp::find_edge()
}

/// Brings visible top-level windows belonging to `pid` (or its descendants)
/// to the foreground. Returns `true` if at least one window was activated.
#[must_use]
pub fn bring_pid_to_front(pid: u32) -> bool {
    imp::bring_pid_to_front(pid)
}

#[cfg(windows)]
mod imp {
    use std::{
        collections::HashSet,
        ffi::OsString,
        ffi::c_void,
        os::windows::ffi::{OsStrExt, OsStringExt},
        path::PathBuf,
        ptr,
    };

    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM},
        System::{
            Environment::ExpandEnvironmentStringsW,
            Registry::{
                HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_EXPAND_SZ, REG_SZ,
                RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
            },
        },
        UI::WindowsAndMessaging::{
            BringWindowToTop, EnumWindows, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
            SW_RESTORE, SetForegroundWindow, ShowWindow,
        },
    };
    use windows_sys::core::BOOL;

    use crate::{fs::strip_verbatim, job};

    const APP_PATHS_SUBKEY: &str =
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\msedge.exe";

    fn wide_str(value: &str) -> Vec<u16> {
        OsString::from(value)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    struct RegKeyGuard(HKEY);

    impl Drop for RegKeyGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: handle was opened by RegOpenKeyExW and is closed once.
                unsafe { RegCloseKey(self.0) };
            }
        }
    }

    fn expand_env(raw: &str) -> String {
        if !raw.contains('%') {
            return raw.to_string();
        }
        let src = wide_str(raw);
        // SAFETY: src is NUL-terminated; first call queries required length.
        let needed = unsafe { ExpandEnvironmentStringsW(src.as_ptr(), ptr::null_mut(), 0) };
        if needed == 0 {
            return raw.to_string();
        }
        let mut buf = vec![0u16; needed as usize];
        // SAFETY: buf has room for `needed` UTF-16 units.
        let written = unsafe { ExpandEnvironmentStringsW(src.as_ptr(), buf.as_mut_ptr(), needed) };
        if written == 0 || written > needed {
            return raw.to_string();
        }
        let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    fn query_reg_string(root: HKEY, subkey: &str, value_name: Option<&str>) -> Option<String> {
        let subkey_w = wide_str(subkey);
        let mut key: HKEY = ptr::null_mut();
        // SAFETY: subkey_w is NUL-terminated and key is a valid out pointer.
        let status = unsafe { RegOpenKeyExW(root, subkey_w.as_ptr(), 0, KEY_READ, &mut key) };
        if status != 0 || key.is_null() {
            return None;
        }
        let key = RegKeyGuard(key);

        let name_w = value_name.map(wide_str);
        let name_ptr = name_w.as_ref().map_or(ptr::null(), |units| units.as_ptr());

        let mut value_type = 0u32;
        let mut size_bytes = 0u32;
        // SAFETY: queries buffer size in bytes for the registry value.
        let status = unsafe {
            RegQueryValueExW(
                key.0,
                name_ptr,
                ptr::null_mut(),
                &mut value_type,
                ptr::null_mut(),
                &mut size_bytes,
            )
        };
        if status != 0 || size_bytes == 0 || (value_type != REG_SZ && value_type != REG_EXPAND_SZ) {
            return None;
        }
        let mut buffer = vec![0u8; size_bytes as usize];
        // SAFETY: buffer has `size_bytes` bytes available.
        let status = unsafe {
            RegQueryValueExW(
                key.0,
                name_ptr,
                ptr::null_mut(),
                &mut value_type,
                buffer.as_mut_ptr(),
                &mut size_bytes,
            )
        };
        if status != 0 {
            return None;
        }
        let units: Vec<u16> = buffer[..size_bytes as usize]
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        let end = units.iter().position(|c| *c == 0).unwrap_or(units.len());
        let text = OsString::from_wide(&units[..end])
            .to_string_lossy()
            .trim()
            .trim_matches('"')
            .to_string();
        if text.is_empty() {
            return None;
        }
        Some(if value_type == REG_EXPAND_SZ {
            expand_env(&text)
        } else {
            text
        })
    }

    fn registry_candidates() -> Vec<PathBuf> {
        let mut candidates = Vec::new();
        for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
            if let Some(exe) = query_reg_string(root, APP_PATHS_SUBKEY, None) {
                candidates.push(PathBuf::from(exe));
            }
            if let Some(dir) = query_reg_string(root, APP_PATHS_SUBKEY, Some("Path")) {
                for entry in dir.split(';') {
                    let trimmed = entry.trim().trim_matches('"');
                    if !trimmed.is_empty() {
                        candidates.push(PathBuf::from(trimmed).join("msedge.exe"));
                    }
                }
            }
        }
        candidates
    }

    fn program_files_candidates() -> Vec<PathBuf> {
        let mut candidates = Vec::new();
        for var in ["ProgramFiles(x86)", "ProgramFiles", "LocalAppData"] {
            if let Ok(base) = std::env::var(var)
                && !base.trim().is_empty()
            {
                candidates.push(
                    PathBuf::from(base)
                        .join("Microsoft")
                        .join("Edge")
                        .join("Application")
                        .join("msedge.exe"),
                );
            }
        }
        candidates.push(PathBuf::from(
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        ));
        candidates.push(PathBuf::from(
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
        ));
        candidates
    }

    pub fn find_edge() -> Option<PathBuf> {
        for candidate in registry_candidates()
            .into_iter()
            .chain(program_files_candidates())
        {
            let plain = strip_verbatim(&candidate);
            if plain.is_file() {
                return Some(plain);
            }
        }
        None
    }

    struct EnumState {
        pids: HashSet<u32>,
        activated: bool,
    }

    unsafe extern "system" fn enum_windows_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam is a valid pointer to EnumState for the duration of EnumWindows.
        let state = unsafe { &mut *(lparam as *mut EnumState) };
        // SAFETY: hwnd is a valid window handle supplied by EnumWindows.
        if unsafe { IsWindowVisible(hwnd) } == 0 {
            return 1;
        }
        let mut owner_pid = 0u32;
        // SAFETY: owner_pid is a valid out pointer.
        unsafe { GetWindowThreadProcessId(hwnd, &mut owner_pid) };
        if !state.pids.contains(&owner_pid) {
            return 1;
        }
        // SAFETY: activating an existing visible window of our browser process.
        unsafe {
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = BringWindowToTop(hwnd);
            if SetForegroundWindow(hwnd) != 0 {
                state.activated = true;
            }
        }
        1
    }

    pub fn bring_pid_to_front(pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        let mut pids = HashSet::new();
        pids.insert(pid);
        if let Ok(descendants) = job::descendant_pids(pid) {
            pids.extend(descendants);
        }
        let mut state = EnumState {
            pids,
            activated: false,
        };
        let state_ptr: *mut c_void = (&raw mut state).cast();
        // SAFETY: enum_windows_cb receives a live pointer to `state` until EnumWindows returns.
        unsafe { EnumWindows(Some(enum_windows_cb), state_ptr as LPARAM) };
        state.activated
    }
}

#[cfg(not(windows))]
mod imp {
    use std::path::PathBuf;

    pub fn find_edge() -> Option<PathBuf> {
        None
    }

    pub fn bring_pid_to_front(_pid: u32) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_edge_returns_existing_msedge_file_when_present() {
        if let Some(path) = find_edge() {
            assert!(path.is_file(), "expected existing file: {}", path.display());
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            assert_eq!(name, "msedge.exe");
            assert!(
                !path.to_string_lossy().starts_with(r"\\?\"),
                "path must not carry verbatim prefix: {}",
                path.display()
            );
        }
    }

    #[test]
    fn bring_pid_to_front_handles_zero_safely() {
        assert!(!bring_pid_to_front(0));
    }
}
