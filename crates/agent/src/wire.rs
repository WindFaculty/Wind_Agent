//! Error codes of protocol v3 for the errors of the crates below.
//!
//! Those crates know nothing about the wire. The agent and the host turn their
//! errors into codes here, and only here, until API v4 replaces this protocol.

use windagent_gateway::GatewayError;
use windagent_gateway_api::CallFailure;
use windagent_policy::TokenError;
use windagent_protocol::v3::ErrorCode;
use windagent_workspace::paths::PathError;
use windagent_workspace::{WorkspaceError, slash_path};

/// The stable v3 code of an error.
pub trait WireCode {
    fn error_code(&self) -> ErrorCode;
}

impl WireCode for WorkspaceError {
    fn error_code(&self) -> ErrorCode {
        match self {
            Self::InvalidParams(_) | Self::InvalidPatch(_) => ErrorCode::InvalidParams,
            Self::NotFound(_) => ErrorCode::NotFound,
            Self::Conflict {
                path,
                expected,
                actual,
            } => ErrorCode::Conflict {
                path: slash_path(path),
                expected: expected.clone(),
                actual: actual.clone(),
            },
            Self::FileLocked { path } => ErrorCode::FileLocked {
                path: slash_path(path),
            },
            Self::OutsideWorkspace { .. } => ErrorCode::PathOutOfScope,
            Self::SecretFile { .. } => ErrorCode::SecretFile,
            Self::Io { .. }
            | Self::Store(_)
            | Self::Platform(_)
            | Self::RollbackFailed { .. }
            | Self::Internal(_) => ErrorCode::Internal,
        }
    }
}

impl WireCode for PathError {
    fn error_code(&self) -> ErrorCode {
        match self {
            Self::OutsideWorkspace { .. } => ErrorCode::PathOutOfScope,
            Self::Invalid { .. } | Self::Io { .. } => ErrorCode::InvalidParams,
            Self::NotFound { .. } => ErrorCode::NotFound,
        }
    }
}

impl WireCode for CallFailure {
    fn error_code(&self) -> ErrorCode {
        match self {
            Self::ProviderAuth => ErrorCode::ProviderAuth,
            Self::ProviderRateLimited { retry_after_s } => ErrorCode::ProviderRateLimited {
                retry_after_s: *retry_after_s,
            },
            Self::ProviderOverloaded => ErrorCode::ProviderOverloaded,
            Self::ProviderError { status } => ErrorCode::ProviderError { status: *status },
            Self::Timeout => ErrorCode::Timeout,
            Self::Cancelled => ErrorCode::Cancelled,
        }
    }
}

impl WireCode for GatewayError {
    fn error_code(&self) -> ErrorCode {
        self.failure().error_code()
    }
}

impl WireCode for TokenError {
    fn error_code(&self) -> ErrorCode {
        match self {
            Self::Invalid => ErrorCode::ApprovalInvalid,
            Self::Expired => ErrorCode::ApprovalExpired,
            Self::Internal => ErrorCode::Internal,
        }
    }
}
