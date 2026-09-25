//! Domain vocabulary of the tool capability (P06).
//!
//! Moved from `wind-contracts::{tool,dto}`: the canonical descriptor
//! (`ToolDefinition`), the runtime operation (`ToolOperation`), the canonical
//! call (`CanonicalToolCall`) and the normalized result (`ToolResult`). These
//! types are pure data; permission, approval and execution live elsewhere.

pub mod tool;
pub mod tool_call;
pub mod tool_execution;
pub mod tool_result;

pub use tool::{
    arguments_hash, canonical_arguments, empty_arguments, PolicyClass, SideEffectClass,
    ToolArgumentError, ToolCallRequest, ToolDefinition, ToolOperation, ToolOutputPolicy,
    ToolTimeoutPolicy,
};
pub use tool_call::{CanonicalToolCall, ToolCallScope};
pub use tool_execution::{ToolExecutionContext, ToolExecutionReceipt};
pub use tool_result::{
    EffectStatus, ExecutionOutcome, ToolEvidence, ToolOutcome, ToolOutput, ToolResult,
};
