//! Platform primitives (P06, extended in P09/P10).
//!
//! The platform owns infrastructure mechanics that capabilities must not embed:
//! managed process execution (`process`), filesystem mechanics
//! (`filesystem`), SQLite database mechanics (`database`), messaging
//! primitives (`messaging`), OS-specific launchers (`os/windows`, portable
//! `std::process` elsewhere) and raw host probes (sandbox capabilities,
//! credential store). It depends only on `wind-kernel` for primitives and
//! never imports capability business types.

pub mod configuration;
pub mod database;
pub mod error;
pub mod filesystem;
pub mod ipc;
pub mod isolation;
pub mod messaging;
pub mod observability;
pub mod os;
pub mod process;

pub use error::PlatformError;
pub use process::{
    sanitized_environment, AppContainerPolicy, CapturedOutput, ProcessManager, ProcessOutcome,
    ProcessSandbox, ProcessSpec, ProcessState, ProcessStatus, StartObserver,
    DEFAULT_OUTPUT_CAP_BYTES, DEFAULT_TIMEOUT_MS, MAX_OUTPUT_CAP_BYTES,
};
