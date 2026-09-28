//! Tool adapters (G04, P06/P13).
//!
//! The executable registry, the concrete builtin tools and the single
//! execution pipeline live here. Tool *semantics* are owned by
//! `runtime/execution/wind-tooling`; process and Win32 mechanics are owned by
//! `infrastructure/platform/wind-platform`. No other crate may call a tool executor directly.
//!
//! Moved from the removed `wind-tool-runtime` crate at P13.

pub mod concrete;
pub mod error;
pub mod paths;
pub mod pipeline;
pub mod registry;

pub use concrete::builtin_tools;
pub use error::ToolError;
pub use pipeline::{
    DispatchOutcome, DispatchRequest, PipelineConfig, PipelineMetrics, ReconcileReport,
    ToolPipeline,
};
pub use registry::{
    builtin_registry, canonicalize_arguments, OutputSpill, Tool, ToolOutcome, ToolRegistry,
    ToolRunContext,
};
pub use wind_platform::process::{
    sanitized_environment, CapturedOutput, ProcessManager, ProcessOutcome, ProcessSpec,
    ProcessState, ProcessStatus, DEFAULT_OUTPUT_CAP_BYTES, DEFAULT_TIMEOUT_MS,
};
pub use wind_platform::process::{AppContainerPolicy, ProcessSandbox};
