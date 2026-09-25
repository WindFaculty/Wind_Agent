//! Tool runtime errors. Every variant maps to a typed `ErrorCode` so the
//! ledger and the model receive the same vocabulary.

use thiserror::Error;
use wind_kernel::{ErrorCode, RuntimeError};
use wind_protocol::ContractError;
use wind_tooling::domain::ToolArgumentError;

#[derive(Debug, Error)]
pub enum ToolError {
    #[error("unknown tool: {0}")]
    UnknownTool(String),
    #[error("invalid arguments: {0}")]
    InvalidArguments(String),
    #[error("schema invalid for {tool_id}: {reason}")]
    SchemaInvalid { tool_id: String, reason: String },
    #[error(transparent)]
    Path(#[from] wind_workspace::PathError),
    #[error("workspace does not grant capability {0}")]
    CapabilityMissing(String),
    #[error("policy denied the operation: {0}")]
    PolicyDenied(String),
    #[error("approval required: {0}")]
    ApprovalRequired(String),
    #[error("approval invalid: {0}")]
    ApprovalInvalid(String),
    #[error("sandbox profile unsupported: {0}")]
    SandboxUnsupported(String),
    #[error("process spawn failed: {0}")]
    ProcessSpawn(String),
    #[error("unknown owned process: {0}")]
    ProcessNotFound(String),
    #[error("process is closed: {0}")]
    ProcessClosed(String),
    #[error("output exceeds the configured limit")]
    OutputTooLarge,
    /// WA01 B07: the volume cannot accept the write (admission floor or a
    /// filesystem `disk full` failure). Finite and safe to surface.
    #[error("insufficient disk space: {0}")]
    InsufficientStorage(String),
    #[error("precondition changed: {0}")]
    PreconditionChanged(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("cancelled")]
    Cancelled,
    #[error("io error: {0}")]
    Io(String),
    #[error("invariant violation: {0}")]
    Invariant(String),
    #[error(transparent)]
    Storage(#[from] wind_platform::database::StorageError),
    #[error(transparent)]
    Approval(#[from] wind_security::ApprovalError),
    #[error(transparent)]
    Contract(#[from] ContractError),
    #[error("sandbox error: {0}")]
    Sandbox(String),
    #[error("event error: {0}")]
    Event(String),
    #[error("code intelligence unavailable: {0}")]
    IntelligenceUnavailable(String),
}

impl From<wind_security::BrokerError> for ToolError {
    fn from(error: wind_security::BrokerError) -> Self {
        match error {
            wind_security::BrokerError::Path(message) => {
                ToolError::Path(wind_workspace::PathError::OutsideScope(message))
            }
            wind_security::BrokerError::Denied { reason, .. }
            | wind_security::BrokerError::ApprovalRequired { reason, .. } => {
                ToolError::PolicyDenied(reason)
            }
            wind_security::BrokerError::Effect(message) => ToolError::Io(message),
        }
    }
}

impl From<wind_security::SandboxError> for ToolError {
    fn from(error: wind_security::SandboxError) -> Self {
        ToolError::Sandbox(error.to_string())
    }
}

/// Platform mechanics never leak their own error type into the capability
/// vocabulary; the mapping below preserves the pre-P06 `ToolError` shapes.
impl From<wind_platform::PlatformError> for ToolError {
    fn from(error: wind_platform::PlatformError) -> Self {
        match error {
            wind_platform::PlatformError::InvalidArguments(message) => {
                ToolError::InvalidArguments(message)
            }
            wind_platform::PlatformError::ProcessSpawn(message) => ToolError::ProcessSpawn(message),
            wind_platform::PlatformError::ProcessNotFound(message) => {
                ToolError::ProcessNotFound(message)
            }
            wind_platform::PlatformError::ProcessClosed(message) => {
                ToolError::ProcessClosed(message)
            }
            wind_platform::PlatformError::SandboxUnsupported(message) => {
                ToolError::SandboxUnsupported(message)
            }
            wind_platform::PlatformError::Sandbox(message) => ToolError::Sandbox(message),
            wind_platform::PlatformError::Invariant(message) => ToolError::Invariant(message),
        }
    }
}

/// Filesystem mechanics map back to the path vocabulary one-to-one so the
/// pipeline keeps reporting `PathOutsideWorkspace` for every path failure
/// (P09 moved the implementation to `wind-platform`).
impl From<wind_platform::filesystem::FileOperationError> for ToolError {
    fn from(error: wind_platform::filesystem::FileOperationError) -> Self {
        use wind_platform::filesystem::FileOperationError as FileOp;
        use wind_workspace::PathError;
        ToolError::Path(match error {
            FileOp::Empty => PathError::Empty,
            FileOp::AbsoluteOrRooted(value) => PathError::AbsoluteOrRooted(value),
            FileOp::DevicePath(value) => PathError::DevicePath(value),
            FileOp::ParentTraversal(value) => PathError::ParentTraversal(value),
            FileOp::OutsideScope(value) => PathError::OutsideScope(value),
            FileOp::NotFound(value) => PathError::NotFound(value),
            FileOp::NotAFile(value) => PathError::NotAFile(value),
            FileOp::Io(value) => PathError::Io(value),
        })
    }
}

impl From<ToolArgumentError> for ToolError {
    fn from(error: ToolArgumentError) -> Self {
        match error {
            ToolArgumentError::NotAnObject => {
                ToolError::InvalidArguments("tool arguments must be a JSON object".to_string())
            }
            ToolArgumentError::Json(error) => ToolError::InvalidArguments(error.to_string()),
        }
    }
}

impl ToolError {
    pub fn code(&self) -> ErrorCode {
        match self {
            ToolError::UnknownTool(_) => ErrorCode::NotFound,
            ToolError::InvalidArguments(_)
            | ToolError::SchemaInvalid { .. }
            | ToolError::Contract(_) => ErrorCode::InvalidCommand,
            ToolError::Path(_) => ErrorCode::PathOutsideWorkspace,
            ToolError::CapabilityMissing(_) => ErrorCode::CapabilityUnsupported,
            ToolError::PolicyDenied(_) => ErrorCode::PolicyDenied,
            ToolError::ApprovalRequired(_) | ToolError::ApprovalInvalid(_) => {
                ErrorCode::ApprovalMismatch
            }
            ToolError::Approval(error) => match error {
                wind_security::ApprovalError::Expired { .. } => ErrorCode::ApprovalExpired,
                wind_security::ApprovalError::Denied
                | wind_security::ApprovalError::WrongState { .. } => ErrorCode::ApprovalDenied,
                wind_security::ApprovalError::Mismatch(_) => ErrorCode::ApprovalMismatch,
                _ => ErrorCode::ApprovalDenied,
            },
            ToolError::SandboxUnsupported(_) | ToolError::Sandbox(_) => {
                ErrorCode::SandboxUnavailable
            }
            ToolError::ProcessSpawn(_) => ErrorCode::LaunchFailed,
            ToolError::ProcessNotFound(_) | ToolError::ProcessClosed(_) => ErrorCode::Internal,
            ToolError::OutputTooLarge => ErrorCode::Internal,
            ToolError::InsufficientStorage(_) => ErrorCode::StorageError,
            ToolError::PreconditionChanged(_) | ToolError::Conflict(_) => {
                ErrorCode::PreconditionMismatch
            }
            ToolError::Cancelled => ErrorCode::Cancelled,
            ToolError::Io(_) => ErrorCode::StorageError,
            ToolError::Invariant(_) => ErrorCode::Internal,
            ToolError::IntelligenceUnavailable(_) => ErrorCode::CapabilityUnsupported,
            ToolError::Storage(error) => match error {
                wind_platform::database::StorageError::NotFound { .. } => ErrorCode::NotFound,
                _ => ErrorCode::StorageError,
            },
            ToolError::Event(_) => ErrorCode::Internal,
        }
    }

    pub fn message_safe(&self) -> String {
        self.to_string()
    }

    pub fn to_runtime_error(&self, correlation_id: &str) -> RuntimeError {
        RuntimeError::new(self.code(), self.message_safe(), correlation_id)
    }

    pub fn is_cancelled(&self) -> bool {
        matches!(self, ToolError::Cancelled)
    }
}
