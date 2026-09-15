//! OS-specific mechanics and raw host probes.

pub mod capabilities;
pub mod terminal;

pub use capabilities::{detect_sandbox_capabilities, HostSandboxCapabilities};

#[cfg(windows)]
pub mod windows;

#[cfg(not(windows))]
pub mod portable;

/// Whether a process with `pid` is still running.
///
/// Used by liveness-gated scanners (orphan artifact cleanup) so they never
/// delete state owned by a live process. On hosts without a probe the answer
/// is conservatively `false`; callers additionally require a grace interval.
#[cfg(windows)]
pub fn process_alive(pid: u32) -> bool {
    windows::process::process_alive(pid)
}

#[cfg(not(windows))]
pub fn process_alive(_pid: u32) -> bool {
    false
}
