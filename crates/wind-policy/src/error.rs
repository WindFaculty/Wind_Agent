//! Policy engine errors.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum PolicyError {
    #[error("invalid policy configuration: {0}")]
    InvalidConfig(String),
    #[error("policy input is invalid: {0}")]
    InvalidInput(String),
}
