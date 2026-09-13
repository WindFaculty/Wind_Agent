//! `wind-tooling` — tool capability (Core V2, P06).
//!
//! Owns the tool domain vocabulary (`domain/`), call validation (`registry/`),
//! execution semantics such as attempt budgets and result normalization
//! (`execution/`) and the durable lifecycle with the transition contract
//! (`lifecycle/`).
//!
//! It depends only on `wind-kernel`: no SQLite, no HTTP, no Win32, no policy,
//! approval, sandbox or workspace implementation. Physical tool execution
//! (filesystem, shell, git) lives in the adapter; process mechanics live in
//! `wind-platform`.
//!
//! See `README.md` for the routing table and `ARCHITECTURE.md` for authority.

pub mod domain;
pub mod execution;
pub mod lifecycle;
pub mod registry;

pub use domain::{
    arguments_hash, canonical_arguments, empty_arguments, CanonicalToolCall, EffectStatus,
    ExecutionOutcome, PolicyClass, SideEffectClass, ToolArgumentError, ToolCallRequest,
    ToolCallScope, ToolDefinition, ToolEvidence, ToolOperation, ToolOutcome, ToolOutput,
    ToolOutputPolicy, ToolResult, ToolTimeoutPolicy,
};
pub use execution::{
    bound_output, collect_artifact_refs, effect_tag, execution_tag, AttemptBudget,
    AttemptBudgetError, MAX_RESULT_DATA_BYTES,
};
pub use lifecycle::{attempt_state_for, ToolAttemptState, ToolOperationState, TransitionResult};
pub use registry::{canonicalize_arguments, validate_arguments};
