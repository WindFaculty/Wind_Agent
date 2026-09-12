//! OS capability detection. Capabilities are only advertised when the kernel
//! mechanisms that enforce them are actually available on this machine.

use serde::{Deserialize, Serialize};

/// What this host can actually enforce.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SandboxCapabilities {
    pub os: String,
    /// Job objects: owned process trees can be terminated as a unit.
    pub process_tree_job_object: bool,
    /// AppContainer: filesystem/network isolation for spawned processes.
    pub appcontainer: bool,
    /// Network egress can be denied to sandboxed processes.
    pub network_isolation: bool,
    /// Filesystem writes can be confined by the OS (not only by path checks).
    pub filesystem_isolation: bool,
}

impl SandboxCapabilities {
    pub fn detect() -> Self {
        imp::detect()
    }
}

#[cfg(windows)]
mod imp {
    use super::SandboxCapabilities;
    use std::sync::atomic::{AtomicU64, Ordering};
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Security::FreeSid;
    use windows_sys::Win32::Security::Isolation::{
        CreateAppContainerProfile, DeleteAppContainerProfile,
    };
    use windows_sys::Win32::System::JobObjects::{CreateJobObjectW, TerminateJobObject};

    pub fn detect() -> SandboxCapabilities {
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
        SandboxCapabilities {
            os: format!("windows:{}", std::env::consts::ARCH),
            process_tree_job_object,
            appcontainer,
            // AppContainer without the `internetClient` capability cannot
            // reach the network, so availability mirrors appcontainer.
            network_isolation: appcontainer,
            filesystem_isolation: appcontainer,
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
    use super::SandboxCapabilities;

    pub fn detect() -> SandboxCapabilities {
        SandboxCapabilities {
            os: format!("{}:{}", std::env::consts::OS, std::env::consts::ARCH),
            process_tree_job_object: false,
            appcontainer: false,
            network_isolation: false,
            filesystem_isolation: false,
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn probe_is_consistent_with_platform() {
        let capabilities = SandboxCapabilities::detect();
        // Job objects are a core Windows facility; a false result means the
        // sandbox backend must fail closed, not that the test should pass.
        assert!(capabilities.process_tree_job_object);
        assert!(!capabilities.os.is_empty());
        if capabilities.appcontainer {
            assert!(capabilities.filesystem_isolation);
            assert!(capabilities.network_isolation);
        }
    }
}
