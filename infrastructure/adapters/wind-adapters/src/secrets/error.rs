//! Secret store errors. Messages never contain credential material.

use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum SecretError {
    #[error("secret reference {0:?} is not valid")]
    InvalidReference(String),
    #[error("secret {0} was not found in the secret store")]
    NotFound(String),
    #[error("secret backend failure: {0}")]
    Backend(String),
    #[error("secret backend is not supported on this platform: {0}")]
    Unsupported(String),
}

impl SecretError {
    pub fn backend(error: impl std::fmt::Display) -> Self {
        SecretError::Backend(error.to_string())
    }
}
