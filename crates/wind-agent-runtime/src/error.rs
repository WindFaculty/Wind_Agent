//! Agent runtime errors.

use thiserror::Error;
use wind_domain::{DomainError, RuntimeError};

#[derive(Debug, Error)]
pub enum AgentError {
    #[error("storage failure: {0}")]
    Storage(#[from] wind_storage::StorageError),
    #[error("event failure: {0}")]
    Event(#[from] wind_event_runtime::EventRuntimeError),
    #[error("context failure: {0}")]
    Context(#[from] wind_context_core::ContextError),
    #[error("instruction failure: {0}")]
    Instruction(#[from] wind_instruction_runtime::InstructionError),
    #[error("model gateway failure: {0}")]
    Gateway(#[from] wind_model_gateway::GatewayError),
    #[error("domain conflict: {0}")]
    Domain(#[from] DomainError),
    #[error("turn {turn_id} is not in a runnable state: {state}")]
    TurnNotRunnable { turn_id: String, state: String },
    #[error("runtime failure: {0}")]
    Runtime(RuntimeError),
}
