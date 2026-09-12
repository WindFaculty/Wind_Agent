//! Sandbox profiles and OS enforcement (G04-06).
//!
//! Policy is not sandbox and shell filtering is not sandbox. A profile is only
//! *supported* when the operating system mechanisms that enforce it are
//! actually available; otherwise preflight fails closed — it never falls back
//! to running unrestricted.

pub mod capability;
pub mod error;
pub mod profile;
pub mod service;

pub use capability::SandboxCapabilities;
pub use error::SandboxError;
pub use profile::{SandboxConfig, SandboxProfile};
pub use service::{EnforcementMechanism, SandboxPlan, SandboxPreflight, SandboxService};
