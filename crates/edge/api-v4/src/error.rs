//! The error every method can return.

use windagent_api_macros::dto;

use crate::value::{FileVersion, SafeU64, TurnId};

/// JSON-RPC code used for every [`ApiError`]; clients branch on [`ApiError::code`].
pub const RPC_ERROR_CODE: i32 = -32000;

/// Stable reason a client can branch on.
#[dto]
pub enum ErrorCode {
    /// The parameters do not match the contract.
    InvalidParams,
    /// The method is not connected yet, or this machine cannot offer it.
    Unsupported,
    VersionMismatch,
    NotFound,
    /// `expected_revision` or `expected_version` is out of date; `details` has the current one.
    Conflict,
    AlreadyExists,
    FileLocked,
    /// Another turn holds the workspace; see `details.turn_id`.
    WorkspaceBusy,
    PathOutOfScope,
    SecretFile,
    ApprovalExpired,
    PolicyDenied,
    ProviderAuth,
    ProviderRateLimited,
    ProviderOverloaded,
    ProviderError,
    /// Something this action needs is missing; see `details.missing`.
    DependencyMissing,
    /// The object is in a state that does not allow this action; see `details.state`.
    InvalidState,
    DownloadFailed,
    Timeout,
    Cancelled,
    FrameTooLarge,
    /// A backend service is restarting; see `details.service`.
    ServiceUnavailable,
    /// The requested events are gone; load a new snapshot.
    ResyncRequired,
    JobNotCancellable,
    Internal,
}

/// Extra facts about an error. Which fields are set depends on the code.
#[dto]
#[derive(Default)]
pub struct ErrorDetails {
    /// Parameter that was refused, such as `content[0].path`.
    pub field: Option<String>,
    pub path: Option<String>,
    pub turn_id: Option<TurnId>,
    pub provider_id: Option<String>,
    pub service: Option<String>,
    pub state: Option<String>,
    pub missing: Option<Vec<String>>,
    pub current_revision: Option<SafeU64>,
    pub current_version: Option<FileVersion>,
}

#[dto]
pub struct ApiError {
    pub code: ErrorCode,
    /// Vietnamese, ready to show.
    pub message: String,
    pub retryable: bool,
    pub retry_after_ms: Option<SafeU64>,
    pub details: Option<Box<ErrorDetails>>,
}

impl ApiError {
    #[must_use]
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            retryable: matches!(
                code,
                ErrorCode::FileLocked
                    | ErrorCode::WorkspaceBusy
                    | ErrorCode::ProviderRateLimited
                    | ErrorCode::ProviderOverloaded
                    | ErrorCode::Timeout
                    | ErrorCode::ServiceUnavailable
            ),
            retry_after_ms: None,
            details: None,
        }
    }

    #[must_use]
    pub fn with_details(mut self, details: ErrorDetails) -> Self {
        self.details = Some(Box::new(details));
        self
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{:?}: {}", self.code, self.message)
    }
}

impl std::error::Error for ApiError {}
