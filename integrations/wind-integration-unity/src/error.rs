//! Typed Unity integration failures.
//!
//! A missing engine/version is a capability gap, never a guessed API call; a
//! domain reload is a recoverable interruption that must be reconciled by
//! external operation id before any retry.

use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum UnityError {
    #[error("unsupported unity operation {operation:?}: {reason}")]
    CapabilityGap { operation: String, reason: String },
    #[error("unity bridge protocol error: {0}")]
    Protocol(String),
    #[error("unity bridge rejected the command: {0}")]
    Rejected(String),
    #[error("domain reload interrupted command {0}; reconcile before retry")]
    DomainReload(String),
    #[error("resource conflict: {0}")]
    Conflict(String),
    #[error("stale revision for {resource}: expected {expected}, found {found}")]
    StaleRevision {
        resource: String,
        expected: u64,
        found: u64,
    },
    #[error("invalid unity request: {0}")]
    Invalid(String),
    #[error("unsupported unity operation: {0}")]
    Unsupported(String),
}

impl UnityError {
    pub fn is_recoverable(&self) -> bool {
        matches!(self, UnityError::DomainReload(_) | UnityError::Protocol(_))
    }

    pub fn capability_gap(operation: impl Into<String>, reason: impl Into<String>) -> Self {
        UnityError::CapabilityGap {
            operation: operation.into(),
            reason: reason.into(),
        }
    }
}
