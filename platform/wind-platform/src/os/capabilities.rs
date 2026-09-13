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
}

/// Probe the host. Never fails: an unavailable mechanism is reported `false`
/// so the caller can fail closed.
pub fn detect_sandbox_capabilities() -> HostSandboxCapabilities {
    imp::detect()
}

#[cfg(windows)]
mod imp {
    use super::HostSandboxCapabilities;
    use std::sync::atomic::{AtomicU64, Ordering};
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Security::FreeSid;
    use windows_sys::Win32::Security::Isolation::{
        CreateAppContainerProfile, DeleteAppContainerProfile,
    };
    use windows_sys::Win32::System::JobObjects::{CreateJobObjectW, TerminateJobObject};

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
        let appcontainer = probe_appcontainer();
        HostSandboxCapabilities {
            os: format!("windows:{}", std::env::consts::ARCH),
            process_tree_job_object,
            appcontainer,
        }
    }

    fn probe_appcontainer() -> bool {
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
            if ok {
                let _ = DeleteAppContainerProfile(wide.as_ptr());
                FreeSid(sid);
            }
            ok
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::HostSandboxCapabilities;

    pub fn detect() -> HostSandboxCapabilities {
        HostSandboxCapabilities {
            os: format!("{}:{}", std::env::consts::OS, std::env::consts::ARCH),
            process_tree_job_object: false,
            appcontainer: false,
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
    }
}
