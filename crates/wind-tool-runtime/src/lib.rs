//! Tool runtime adapter (G04, P06).
//!
//! The executable registry, the concrete builtin tools and the single
//! execution pipeline live here. Tool *semantics* are owned by
//! `core/tooling/wind-tooling`; process and Win32 mechanics are owned by
//! `platform/wind-platform`. No other crate may call a tool executor directly.
//!
//! P06 compatibility: existing paths (`ProcessManager`, `ProcessSandbox`,
//! `windows_sandbox`, `ToolOutcome`, ...) keep working; the crate becomes a
//! re-export bridge at P13.

pub mod error;
pub mod pipeline;
pub mod registry;
pub mod tools;

/// Process primitives are owned by `wind-platform` (P06); the module path is
/// preserved for existing callers.
pub use wind_platform::process;
/// Compatibility alias for the pre-P06 module layout.
pub mod windows_sandbox {
    pub use wind_platform::process::{AppContainerPolicy, ProcessSandbox};
}

pub use error::ToolError;
pub use pipeline::{
    DispatchOutcome, DispatchRequest, PipelineConfig, PipelineMetrics, ReconcileReport,
    ToolPipeline,
};
pub use process::{
    sanitized_environment, CapturedOutput, ProcessManager, ProcessOutcome, ProcessSpec,
    ProcessState, ProcessStatus, DEFAULT_OUTPUT_CAP_BYTES, DEFAULT_TIMEOUT_MS,
};
pub use registry::{
    builtin_registry, canonicalize_arguments, OutputSpill, Tool, ToolOutcome, ToolRegistry,
    ToolRunContext,
};
pub use tools::builtin_tools;
pub use windows_sandbox::{AppContainerPolicy, ProcessSandbox};
