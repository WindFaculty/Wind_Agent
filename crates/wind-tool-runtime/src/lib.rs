//! Tool runtime (G04): registry, managed processes and the single execution
//! pipeline. No other crate may call a tool executor directly.

pub mod error;
pub mod pipeline;
pub mod process;
pub mod registry;
pub mod schema;
pub mod tools;
pub mod windows_sandbox;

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
