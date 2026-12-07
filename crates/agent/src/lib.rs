//! MOD-EXEC-001 command execution.
//!
//! M1 only carries the command runner in this crate; the agent loop, tools and
//! external agent adapters are added by later phases.

pub mod exec;

pub use exec::{
    CommandResult, DEFAULT_TIMEOUT, ExecError, MAX_TIMEOUT, OutputPreview, OutputSink, RunSpec,
    RunStatus, Shell, ShellFlavor, run_command,
};
