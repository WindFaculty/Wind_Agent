//! Sandbox profiles and OS enforcement semantics (G04-06).
//!
//! Policy is not sandbox and shell filtering is not sandbox. A profile is only
//! *supported* when the operating system mechanisms that enforce it are
//! actually available; otherwise preflight fails closed — it never falls back
//! to running unrestricted.
//!
//! The capability model (`SandboxCapabilities`) and the preflight decision
//! live here; the Win32 probes and AppContainer mechanics live in
//! `wind-platform` and are injected through `SandboxCapabilities::from_host`.

pub mod capability;
pub mod error;
pub mod isolation;
pub mod preflight;
pub mod profile;

pub use capability::SandboxCapabilities;
pub use error::SandboxError;
pub use isolation::{
    AppContainerBackend, IsolationBackend, IsolationCapabilities, IsolationError, IsolationProbe,
    IsolationRequest, IsolationRouter,
};
pub use preflight::{EnforcementMechanism, SandboxPlan, SandboxPreflight, SandboxService};
pub use profile::{SandboxConfig, SandboxProfile};
