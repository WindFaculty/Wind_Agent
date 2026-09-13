//! OS-specific mechanics and raw host probes.

pub mod capabilities;

pub use capabilities::{detect_sandbox_capabilities, HostSandboxCapabilities};

#[cfg(windows)]
pub mod windows;

#[cfg(not(windows))]
pub mod portable;
