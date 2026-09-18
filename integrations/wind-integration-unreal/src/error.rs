//! Typed Unreal integration failures.

use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum UnrealError {
    #[error("unsupported unreal operation {operation:?}: {reason}")]
    CapabilityGap { operation: String, reason: String },
    #[error("unreal bridge protocol error: {0}")]
    Protocol(String),
    #[error("unreal editor crashed during operation {0}; reconcile before retry")]
    Crash(String),
    #[error("unreal bridge rejected the command: {0}")]
    Rejected(String),
    #[error("invalid unreal request: {0}")]
    Invalid(String),
    #[error("unsupported unreal operation: {0}")]
    Unsupported(String),
}

impl UnrealError {
    pub fn is_recoverable(&self) -> bool {
        matches!(self, UnrealError::Crash(_) | UnrealError::Protocol(_))
    }

    pub fn capability_gap(operation: impl Into<String>, reason: impl Into<String>) -> Self {
        UnrealError::CapabilityGap {
            operation: operation.into(),
            reason: reason.into(),
        }
    }
}
