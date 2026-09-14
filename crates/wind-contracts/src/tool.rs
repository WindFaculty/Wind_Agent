//! Compatibility re-export (P11): tool contracts are owned by
//! `wind-tooling::domain` (descriptors, operations, execution receipts),
//! `wind-security::approval` (approval binding) and `wind-agent::verification`
//! (deterministic verification).
//!
//! The compatibility wrapper functions below keep the old `ContractError`
//! signature for existing callers; they delegate to the tooling owner.

use crate::error::ContractError;
use serde_json::Value;
use wind_tooling::domain::ToolArgumentError;

pub use wind_agent::verification::{
    VerificationCheckResult, VerificationCriterion, VerificationRequest, VerificationResult,
};
pub use wind_security::approval::{ApprovalDecision, ApprovalRequest};
pub use wind_tooling::domain::{
    empty_arguments, PolicyClass, SideEffectClass, ToolCallRequest, ToolDefinition,
    ToolExecutionContext, ToolExecutionReceipt, ToolOperation, ToolOutputPolicy, ToolTimeoutPolicy,
};

/// Canonical JSON for operation arguments (ownership: `wind-tooling`). The
/// compatibility error type stays `ContractError` for existing callers.
pub fn canonical_arguments(arguments: &Value) -> Result<String, ContractError> {
    wind_tooling::domain::canonical_arguments(arguments).map_err(map_argument_error)
}

/// Stable SHA-256 of canonical arguments (ownership: `wind-tooling`).
pub fn arguments_hash(arguments: &Value) -> Result<String, ContractError> {
    wind_tooling::domain::arguments_hash(arguments).map_err(map_argument_error)
}

fn map_argument_error(error: ToolArgumentError) -> ContractError {
    match error {
        ToolArgumentError::NotAnObject => {
            ContractError::field("arguments", "tool arguments must be a JSON object")
        }
        ToolArgumentError::Json(error) => ContractError::Json(error),
    }
}
