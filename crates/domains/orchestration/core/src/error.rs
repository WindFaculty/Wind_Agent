//! Why a change to orchestration was refused.

use windagent_types::ErrorCode;

use crate::StoreError;
use crate::mailbox::MailboxError;

/// Lifecycle error carrying the protocol [`ErrorCode`] the RPC layer maps it
/// to. `invalid_params` covers bad batches, `lifecycle_conflict` illegal
/// state edges, `not_found` missing rows and `internal` store failures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifecycleError {
    pub code: Box<ErrorCode>,
    pub message: String,
}

impl LifecycleError {
    #[must_use]
    pub fn code(&self) -> &ErrorCode {
        &self.code
    }

    #[must_use]
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self {
            code: Box::new(ErrorCode::InvalidParams),
            message: message.into(),
        }
    }

    #[must_use]
    pub fn lifecycle_conflict(message: impl Into<String>) -> Self {
        Self {
            code: Box::new(ErrorCode::LifecycleConflict),
            message: message.into(),
        }
    }

    #[must_use]
    pub fn not_found(message: impl Into<String>) -> Self {
        Self {
            code: Box::new(ErrorCode::NotFound),
            message: message.into(),
        }
    }

    #[must_use]
    pub fn stale_dispatch(message: impl Into<String>) -> Self {
        Self {
            code: Box::new(ErrorCode::StaleDispatch),
            message: message.into(),
        }
    }

    #[must_use]
    pub fn request_conflict(message: impl Into<String>) -> Self {
        Self {
            code: Box::new(ErrorCode::RequestConflict),
            message: message.into(),
        }
    }

    pub(crate) fn internal(message: impl Into<String>) -> Self {
        Self {
            code: Box::new(ErrorCode::Internal),
            message: message.into(),
        }
    }
}

impl From<StoreError> for LifecycleError {
    fn from(error: StoreError) -> Self {
        Self::internal(error.to_string())
    }
}

impl From<rusqlite::Error> for LifecycleError {
    fn from(error: rusqlite::Error) -> Self {
        Self::internal(StoreError::from(error).to_string())
    }
}

impl From<serde_json::Error> for LifecycleError {
    fn from(error: serde_json::Error) -> Self {
        Self::internal(error.to_string())
    }
}

impl From<MailboxError> for LifecycleError {
    fn from(error: MailboxError) -> Self {
        Self {
            code: error.code,
            message: error.message,
        }
    }
}

impl std::fmt::Display for LifecycleError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for LifecycleError {}

impl From<LifecycleError> for windagent_types::Failure {
    fn from(error: LifecycleError) -> Self {
        Self::new(*error.code, error.message)
    }
}
