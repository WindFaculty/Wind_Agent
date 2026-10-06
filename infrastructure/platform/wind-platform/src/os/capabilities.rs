//! Host sandbox capability probes (P09).
//!
//! Raw OS facts only: whether the kernel mechanisms exist on this machine.
//! The security capability decides which profiles those facts can enforce;
//! this module never models a policy.

use serde::{Deserialize, Serialize};

/// What the host kernel can enforce, before any capability semantics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostSandboxCapabilities {
    pub os: String,
    /// Job objects: owned process trees can be terminated as a unit.
    pub process_tree_job_object: bool,
    /// AppContainer: OS isolation for spawned processes.
    pub appcontainer: bool,
    /// One startup probe, retained for diagnostics without creating a profile
    /// on every routing decision.
    pub appcontainer_probe: AppContainerProbe,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppContainerProbe {
    pub available: bool,
    pub windows_version: Option<String>,
    pub token_user_sid: Option<String>,
    pub session_id: Option<u32>,
    pub interactive_session: bool,
    pub user_profile: Option<String>,
    pub profile_path_exists: bool,
    pub profile_hive_file_exists: bool,
    pub profile_hive_loaded: Option<bool>,
    pub existing_profile_registered: Option<bool>,
    pub api_result: Option<i32>,
    pub cleanup_result: Option<i32>,
}

/// Probe the host. Never fails: an unavailable mechanism is reported `false`
/// so the caller can fail closed.
pub fn detect_sandbox_capabilities() -> HostSandboxCapabilities {
    imp::detect()
}

#[cfg(windows)]
mod imp {
    use super::{AppContainerProbe, HostSandboxCapabilities};
    use std::sync::atomic::{AtomicU64, Ordering};
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Foundation::{LocalFree, ERROR_FILE_NOT_FOUND};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::FreeSid;
    use windows_sys::Win32::Security::Isolation::{
        CreateAppContainerProfile, DeleteAppContainerProfile,
    };
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::System::JobObjects::{CreateJobObjectW, TerminateJobObject};
    use windows_sys::Win32::System::Registry::{RegCloseKey, RegOpenKeyExW, HKEY_USERS, KEY_READ};
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentProcessId, OpenProcessToken,
    };

    pub fn detect() -> HostSandboxCapabilities {
        let process_tree_job_object = unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                false
            } else {
                TerminateJobObject(job, 0);
                CloseHandle(job);
                true
            }
        };
        let appcontainer_probe = probe_appcontainer();
        HostSandboxCapabilities {
            os: format!("windows:{}", std::env::consts::ARCH),
            process_tree_job_object,
            appcontainer: appcontainer_probe.available,
            appcontainer_probe,
        }
    }

    fn probe_appcontainer() -> AppContainerProbe {
        let windows_version = windows_version();
        let token_user_sid = token_user_sid();
        let user_profile = std::env::var("USERPROFILE")
            .ok()
            .filter(|path| !path.is_empty());
        let profile_path_exists = user_profile
            .as_ref()
            .is_some_and(|path| std::path::Path::new(path).is_dir());
        let profile_hive_file_exists = user_profile
            .as_ref()
            .is_some_and(|path| std::path::Path::new(path).join("NTUSER.DAT").is_file());
        let mut session_id = 0;
        let session_id =
            if unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session_id) } != 0 {
                Some(session_id)
            } else {
                None
            };
        let interactive_session = session_id.is_some_and(|id| id != 0);
        let profile_hive_loaded = token_user_sid.as_deref().and_then(hive_loaded);
        // No global profile name to probe: identity is per canonical root
        // (`profile_name`), and this capability probe has no root. Unknown is
        // the honest value -- do not fabricate a registration claim.
        let existing_profile_registered: Option<bool> = None;
        // Unique per call: concurrent capability detection must never mistake
        // another probe's profile (ERROR_ALREADY_EXISTS) for a failure.
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let name = format!(
            "WindAgent.SandboxProbe.{}.{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let mut sid = std::ptr::null_mut();
            let created = CreateAppContainerProfile(
                wide.as_ptr(),
                wide.as_ptr(),
                wide.as_ptr(),
                std::ptr::null(),
                0,
                &mut sid,
            );
            let ok = created >= 0 && !sid.is_null();
            let cleanup_result = if ok {
                Some(DeleteAppContainerProfile(wide.as_ptr()))
            } else {
                None
            };
            if !sid.is_null() {
                FreeSid(sid);
            }
            AppContainerProbe {
                available: ok
                    && cleanup_result.is_some_and(|status| status >= 0)
                    && interactive_session
                    && profile_path_exists
                    && profile_hive_loaded == Some(true),
                windows_version,
                token_user_sid,
                session_id,
                interactive_session,
                user_profile,
                profile_path_exists,
                profile_hive_file_exists,
                profile_hive_loaded,
                existing_profile_registered,
                api_result: Some(created),
                cleanup_result,
            }
        }
    }

    #[repr(C)]
    struct OsVersionInfo {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform_id: u32,
        service_pack: [u16; 128],
    }

    #[link(name = "ntdll")]
    extern "system" {
        fn RtlGetVersion(info: *mut OsVersionInfo) -> i32;
    }

    fn windows_version() -> Option<String> {
        let mut info = OsVersionInfo {
            size: std::mem::size_of::<OsVersionInfo>() as u32,
            major: 0,
            minor: 0,
            build: 0,
            platform_id: 0,
            service_pack: [0; 128],
        };
        (unsafe { RtlGetVersion(&mut info) } == 0)
            .then(|| format!("{}.{}.{}", info.major, info.minor, info.build))
    }

    fn token_user_sid() -> Option<String> {
        unsafe {
            let mut token = std::ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return None;
            }
            let mut length = 0;
            GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut length);
            if length == 0 {
                CloseHandle(token);
                return None;
            }
            // TOKEN_USER requires pointer alignment; a u64 buffer is aligned
            // on both supported Windows architectures.
            let mut buffer = vec![0_u64; (length as usize).div_ceil(8)];
            let ok = GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                length,
                &mut length,
            );
            CloseHandle(token);
            if ok == 0 {
                return None;
            }
            let user = &*(buffer.as_ptr() as *const TOKEN_USER);
            let mut sid_string = std::ptr::null_mut();
            if ConvertSidToStringSidW(user.User.Sid, &mut sid_string) == 0 || sid_string.is_null() {
                return None;
            }
            let size = (0..)
                .take_while(|&index| *sid_string.add(index) != 0)
                .count();
            let result = String::from_utf16_lossy(std::slice::from_raw_parts(sid_string, size));
            LocalFree(sid_string.cast());
            Some(result)
        }
    }

    fn hive_loaded(sid: &str) -> Option<bool> {
        let wide: Vec<u16> = sid.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let mut key = std::ptr::null_mut();
            let result = RegOpenKeyExW(HKEY_USERS, wide.as_ptr(), 0, KEY_READ, &mut key);
            if result == 0 {
                RegCloseKey(key);
                Some(true)
            } else if result == ERROR_FILE_NOT_FOUND {
                Some(false)
            } else {
                None
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{AppContainerProbe, HostSandboxCapabilities};

    pub fn detect() -> HostSandboxCapabilities {
        HostSandboxCapabilities {
            os: format!("{}:{}", std::env::consts::OS, std::env::consts::ARCH),
            process_tree_job_object: false,
            appcontainer: false,
            appcontainer_probe: AppContainerProbe {
                available: false,
                windows_version: None,
                token_user_sid: None,
                session_id: None,
                interactive_session: false,
                user_profile: None,
                profile_path_exists: false,
                profile_hive_file_exists: false,
                profile_hive_loaded: None,
                existing_profile_registered: None,
                api_result: None,
                cleanup_result: None,
            },
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn probe_is_consistent_with_platform() {
        let capabilities = detect_sandbox_capabilities();
        // Job objects are a core Windows facility; a false result means the
        // caller must fail closed, not that the test should pass.
        assert!(capabilities.process_tree_job_object);
        assert!(!capabilities.os.is_empty());
        assert_eq!(
            capabilities.appcontainer,
            capabilities.appcontainer_probe.available
        );
        if capabilities.appcontainer {
            assert!(capabilities.appcontainer_probe.interactive_session);
            assert!(capabilities.appcontainer_probe.profile_path_exists);
            assert_eq!(
                capabilities.appcontainer_probe.profile_hive_loaded,
                Some(true)
            );
        }
    }
}
