//! Agent runtime (G03-07): direct single-agent strategy.
//!
//! Owns turn creation, the direct turn state machine, model request
//! persistence, cancellation registration and startup reconciliation.
//! G03 does not execute tools: normalized tool calls are persisted and
//! displayed only.

// Agent errors carry structured provenance (turn/request context).
#![allow(clippy::result_large_err)]

pub mod coding;
pub mod error;
pub mod service;
pub mod types;
pub mod verification;

pub use coding::{
    CodingBudget, CodingLoop, CodingOutcome, CodingReport, ToolDispatch, ToolDispatchOutcome,
};
pub use error::AgentError;
pub use service::{gateway_error_summary, AgentRuntime, NullConsumer};
pub use types::{
    AgentConfig, InterruptReport, TurnCancellation, TurnCreation, TurnInput, TurnOutcome,
    TurnRunReport, DEFAULT_CODING_INSTRUCTION, DEFAULT_PRODUCT_INSTRUCTION, MAX_TURN_INPUT_BYTES,
};
pub use verification::{command_plan, VerificationRunner};

// Re-export the gateway consumer vocabulary so callers (CLI, tests) do not
// need to depend on the gateway crate directly.
pub use wind_model_gateway::{ConsumeOutcome, GatewayConsumer};
