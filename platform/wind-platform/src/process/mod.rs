//! Generic managed-process primitives.
//!
//! The vocabulary (`ProcessSpec`, `ProcessOutcome`, ...) and the ownership
//! manager are platform-neutral. The launcher mechanics live under
//! `crate::os`: Win32 Job Objects/pipes on Windows, `std::process` elsewhere.
//! A sandbox policy that the current OS cannot enforce fails the launch.

mod env;
mod managed;
mod sandbox;
mod spec;

pub use env::sanitized_environment;
pub use managed::{LiveProcess, ProcessManager, StartObserver};
pub use sandbox::{AppContainerPolicy, ProcessSandbox};
pub use spec::{
    CapturedOutput, ProcessOutcome, ProcessSpec, ProcessState, ProcessStatus,
    DEFAULT_OUTPUT_CAP_BYTES, DEFAULT_TIMEOUT_MS, MAX_OUTPUT_CAP_BYTES,
};

#[cfg(test)]
mod tests;
