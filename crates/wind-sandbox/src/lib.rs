//! P09 compatibility bridge for `wind-sandbox`.
//!
//! The sandbox profile model and preflight moved to
//! `core/security/wind-security` (`wind_security::sandbox`). This crate only
//! re-exports the old surface so existing callers keep compiling; it is
//! removed at P13.
//!
//! `SandboxCapabilities::detect()` / `SandboxService::detect()` intentionally
//! do **not** exist anymore: Win32 probes moved to
//! `wind_platform::os::detect_sandbox_capabilities` and the composition root
//! injects them through `SandboxCapabilities::from_host`.

/// Compatibility module path (`wind_sandbox::capability`).
pub mod capability {
    pub use wind_security::sandbox::SandboxCapabilities;
}

/// Compatibility module path (`wind_sandbox::error`).
pub mod error {
    pub use wind_security::sandbox::SandboxError;
}

/// Compatibility module path (`wind_sandbox::profile`).
pub mod profile {
    pub use wind_security::sandbox::{SandboxConfig, SandboxProfile};
}

/// Compatibility module path (`wind_sandbox::service`).
pub mod service {
    pub use wind_security::sandbox::{
        EnforcementMechanism, SandboxPlan, SandboxPreflight, SandboxService,
    };
}

pub use wind_security::sandbox::{
    EnforcementMechanism, SandboxCapabilities, SandboxConfig, SandboxError, SandboxPlan,
    SandboxPreflight, SandboxProfile, SandboxService,
};
