//! Agent capability errors.
//!
//! Ports return [`wind_kernel::RuntimeError`] (retry/operation errors); the
//! agent wraps them with its own validity failures. Domain conflicts keep the
//! shared taxonomy so callers map one error type.

use thiserror::Error;
use wind_kernel::{DomainError, RuntimeError};

#[derive(Debug, Error)]
pub enum AgentError {
    #[error("runtime failure: {0}")]
    Runtime(RuntimeError),
    #[error("domain conflict: {0}")]
    Domain(#[from] DomainError),
    #[error("turn {turn_id} is not in a runnable state: {state}")]
    TurnNotRunnable { turn_id: String, state: String },
}

impl From<RuntimeError> for AgentError {
    fn from(error: RuntimeError) -> Self {
        AgentError::Runtime(error)
    }
}

impl AgentError {
    /// Operator-safe reason, for a turn failure event. `Display` on the
    /// wrapped runtime error is not safe to persist: the terminal events and the
    /// `turn.failed` reason are read by operators and replayed by tests.
    pub fn message_safe(&self) -> String {
        match self {
            AgentError::Runtime(error) => error.message_safe.clone(),
            AgentError::Domain(error) => error.to_string(),
            AgentError::TurnNotRunnable { state, .. } => {
                format!("turn is not in a runnable state: {state}")
            }
        }
    }
}
