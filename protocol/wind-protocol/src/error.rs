//! Contract-level errors. These wrap serde issues into typed, deterministic
//! failures returned before any mutation happens.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum ContractError {
    #[error("invalid JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid field {field}: {reason}")]
    InvalidField { field: String, reason: String },
    #[error("unsupported schema_version {found} (supported: {supported})")]
    UnsupportedSchemaVersion { found: u32, supported: u32 },
    #[error("unsupported protocol_version {found} (supported: {supported})")]
    UnsupportedProtocolVersion { found: u32, supported: u32 },
    #[error("invalid command kind: {0}")]
    InvalidCommandKind(String),
    #[error("invalid event kind: {0}")]
    InvalidEventKind(String),
    #[error("invalid payload for {kind}: {reason}")]
    InvalidPayload { kind: String, reason: String },
}

impl ContractError {
    pub fn field(field: impl Into<String>, reason: impl Into<String>) -> Self {
        ContractError::InvalidField {
            field: field.into(),
            reason: reason.into(),
        }
    }

    pub fn payload(kind: impl Into<String>, reason: impl Into<String>) -> Self {
        ContractError::InvalidPayload {
            kind: kind.into(),
            reason: reason.into(),
        }
    }
}
