//! Agent capability errors.
//!
//! Ports return [`wind_domain::RuntimeError`] (retry/operation errors); the
//! agent wraps them with its own validity failures. Domain conflicts keep the
//! shared taxonomy so callers map one error type.

use thiserror::Error;
use wind_domain::{DomainError, RuntimeError};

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
