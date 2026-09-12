//! Sandbox errors.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum SandboxError {
    #[error("sandbox profile {profile} is unsupported: {reason}")]
    Unsupported { profile: String, reason: String },
    #[error("invalid sandbox configuration: {0}")]
    InvalidConfig(String),
    #[error("sandbox setup failed: {0}")]
    Setup(String),
}
