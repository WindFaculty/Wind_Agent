//! Platform primitives (P06).
//!
//! The platform owns infrastructure mechanics that capabilities must not embed:
//! managed process execution (`process`) and OS-specific launchers
//! (`os/windows`, portable `std::process` elsewhere). It depends only on
//! `wind-kernel` for primitives and never imports capability business types.

pub mod error;
pub mod os;
pub mod process;

pub use error::PlatformError;
pub use process::{
    sanitized_environment, AppContainerPolicy, CapturedOutput, ProcessManager, ProcessOutcome,
    ProcessSandbox, ProcessSpec, ProcessState, ProcessStatus, StartObserver,
    DEFAULT_OUTPUT_CAP_BYTES, DEFAULT_TIMEOUT_MS, MAX_OUTPUT_CAP_BYTES,
};
