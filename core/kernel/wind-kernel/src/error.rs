//! Canonical error taxonomy (G00-03, `docs/contracts/errors.md`);
//! moved to the kernel at P02.
//!
//! Two layers exist:
//!
//! * [`DomainError`] and [`InternalErrorKind`] — typed internal errors used by
//!   Rust code. Infrastructure errors (`reqwest`, `sqlx`, `rusqlite`, ...) MUST
//!   be mapped into these before crossing into the domain.
//! * [`RuntimeError`] — the public, deterministic serialization
//!   (`{code, message_safe, retryable, correlation_id, details_safe}`) shared
//!   with Python and clients through generated schemas.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

/// Maximum length of a public `message_safe` (schema: `maxLength: 512`).
pub const MAX_MESSAGE_SAFE_LEN: usize = 512;

/// Canonical fallible result returned across kernel-facing boundaries.
pub type Result<T> = std::result::Result<T, RuntimeError>;

/// Category taxonomy from `docs/contracts/errors.md` §2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ErrorCategory {
    ValidationError,
    AuthorizationError,
    ConflictError,
    NotFoundError,
    CapabilityUnsupported,
    TimeoutError,
    CancelledError,
    ProviderError,
    ToolError,
    StorageError,
    ProtocolError,
    InternalError,
}

impl ErrorCategory {
    pub const ALL: [ErrorCategory; 12] = [
        ErrorCategory::ValidationError,
        ErrorCategory::AuthorizationError,
        ErrorCategory::ConflictError,
        ErrorCategory::NotFoundError,
        ErrorCategory::CapabilityUnsupported,
        ErrorCategory::TimeoutError,
        ErrorCategory::CancelledError,
        ErrorCategory::ProviderError,
        ErrorCategory::ToolError,
        ErrorCategory::StorageError,
        ErrorCategory::ProtocolError,
        ErrorCategory::InternalError,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            ErrorCategory::ValidationError => "ValidationError",
            ErrorCategory::AuthorizationError => "AuthorizationError",
            ErrorCategory::ConflictError => "ConflictError",
            ErrorCategory::NotFoundError => "NotFoundError",
            ErrorCategory::CapabilityUnsupported => "CapabilityUnsupported",
            ErrorCategory::TimeoutError => "TimeoutError",
            ErrorCategory::CancelledError => "CancelledError",
            ErrorCategory::ProviderError => "ProviderError",
            ErrorCategory::ToolError => "ToolError",
            ErrorCategory::StorageError => "StorageError",
            ErrorCategory::ProtocolError => "ProtocolError",
            ErrorCategory::InternalError => "InternalError",
        }
    }
}

impl fmt::Display for ErrorCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for ErrorCategory {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// Stable public error codes from `schemas/errors.schema.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ErrorCode {
    InvalidCommand,
    InvalidTransition,
    TurnAlreadyActive,
    SessionTerminal,
    TaskAlreadyClaimed,
    VersionConflict,
    IdempotencyPayloadMismatch,
    PreconditionMismatch,
    PathOutsideWorkspace,
    PolicyDenied,
    ApprovalDenied,
    ApprovalExpired,
    ApprovalMismatch,
    SandboxUnavailable,
    ProviderTimeout,
    ProviderMalformedStream,
    ProviderRateLimited,
    ProviderAuthentication,
    ProviderConnection,
    ProviderInternal,
    ContextOverflow,
    IpcMessageTooLarge,
    IpcVersionMismatch,
    IpcTimeout,
    EffectUnknownRequiresReconcile,
    LaunchFailed,
    NotFound,
    /// P02: a task/execution workspace could not be resolved from durable
    /// state (missing registry row or a root that no longer exists). The
    /// runtime must reject the request instead of falling back to the host
    /// root.
    WorkspaceUnresolved,
    CapabilityUnsupported,
    Cancelled,
    StorageError,
    ProtocolError,
    Internal,
}

impl ErrorCode {
    pub const ALL: [ErrorCode; 33] = [
        ErrorCode::InvalidCommand,
        ErrorCode::InvalidTransition,
        ErrorCode::TurnAlreadyActive,
        ErrorCode::SessionTerminal,
        ErrorCode::TaskAlreadyClaimed,
        ErrorCode::VersionConflict,
        ErrorCode::IdempotencyPayloadMismatch,
        ErrorCode::PreconditionMismatch,
        ErrorCode::PathOutsideWorkspace,
        ErrorCode::PolicyDenied,
        ErrorCode::ApprovalDenied,
        ErrorCode::ApprovalExpired,
        ErrorCode::ApprovalMismatch,
        ErrorCode::SandboxUnavailable,
        ErrorCode::ProviderTimeout,
        ErrorCode::ProviderMalformedStream,
        ErrorCode::ProviderRateLimited,
        ErrorCode::ProviderAuthentication,
        ErrorCode::ProviderConnection,
        ErrorCode::ProviderInternal,
        ErrorCode::ContextOverflow,
        ErrorCode::IpcMessageTooLarge,
        ErrorCode::IpcVersionMismatch,
        ErrorCode::IpcTimeout,
        ErrorCode::EffectUnknownRequiresReconcile,
        ErrorCode::LaunchFailed,
        ErrorCode::NotFound,
        ErrorCode::WorkspaceUnresolved,
        ErrorCode::CapabilityUnsupported,
        ErrorCode::Cancelled,
        ErrorCode::StorageError,
        ErrorCode::ProtocolError,
        ErrorCode::Internal,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            ErrorCode::InvalidCommand => "INVALID_COMMAND",
            ErrorCode::InvalidTransition => "INVALID_TRANSITION",
            ErrorCode::TurnAlreadyActive => "TURN_ALREADY_ACTIVE",
            ErrorCode::SessionTerminal => "SESSION_TERMINAL",
            ErrorCode::TaskAlreadyClaimed => "TASK_ALREADY_CLAIMED",
            ErrorCode::VersionConflict => "VERSION_CONFLICT",
            ErrorCode::IdempotencyPayloadMismatch => "IDEMPOTENCY_PAYLOAD_MISMATCH",
            ErrorCode::PreconditionMismatch => "PRECONDITION_MISMATCH",
            ErrorCode::PathOutsideWorkspace => "PATH_OUTSIDE_WORKSPACE",
            ErrorCode::PolicyDenied => "POLICY_DENIED",
            ErrorCode::ApprovalDenied => "APPROVAL_DENIED",
            ErrorCode::ApprovalExpired => "APPROVAL_EXPIRED",
            ErrorCode::ApprovalMismatch => "APPROVAL_MISMATCH",
            ErrorCode::SandboxUnavailable => "SANDBOX_UNAVAILABLE",
            ErrorCode::ProviderTimeout => "PROVIDER_TIMEOUT",
            ErrorCode::ProviderMalformedStream => "PROVIDER_MALFORMED_STREAM",
            ErrorCode::ProviderRateLimited => "PROVIDER_RATE_LIMITED",
            ErrorCode::ProviderAuthentication => "PROVIDER_AUTHENTICATION",
            ErrorCode::ProviderConnection => "PROVIDER_CONNECTION",
            ErrorCode::ProviderInternal => "PROVIDER_INTERNAL",
            ErrorCode::ContextOverflow => "CONTEXT_OVERFLOW",
            ErrorCode::IpcMessageTooLarge => "IPC_MESSAGE_TOO_LARGE",
            ErrorCode::IpcVersionMismatch => "IPC_VERSION_MISMATCH",
            ErrorCode::IpcTimeout => "IPC_TIMEOUT",
            ErrorCode::EffectUnknownRequiresReconcile => "EFFECT_UNKNOWN_REQUIRES_RECONCILE",
            ErrorCode::LaunchFailed => "LAUNCH_FAILED",
            ErrorCode::NotFound => "NOT_FOUND",
            ErrorCode::WorkspaceUnresolved => "WORKSPACE_UNRESOLVED",
            ErrorCode::CapabilityUnsupported => "CAPABILITY_UNSUPPORTED",
            ErrorCode::Cancelled => "CANCELLED",
            ErrorCode::StorageError => "STORAGE_ERROR",
            ErrorCode::ProtocolError => "PROTOCOL_ERROR",
            ErrorCode::Internal => "INTERNAL",
        }
    }

    /// Parse a public code. Returns `None` for unknown codes; the caller
    /// decides how to surface the rejection.
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.as_str() == code)
    }

    pub const fn category(self) -> ErrorCategory {
        match self {
            ErrorCode::InvalidCommand => ErrorCategory::ValidationError,
            ErrorCode::InvalidTransition
            | ErrorCode::TurnAlreadyActive
            | ErrorCode::SessionTerminal
            | ErrorCode::TaskAlreadyClaimed
            | ErrorCode::VersionConflict
            | ErrorCode::IdempotencyPayloadMismatch
            | ErrorCode::PreconditionMismatch => ErrorCategory::ConflictError,
            ErrorCode::PathOutsideWorkspace
            | ErrorCode::PolicyDenied
            | ErrorCode::ApprovalDenied
            | ErrorCode::ApprovalExpired
            | ErrorCode::ApprovalMismatch
            | ErrorCode::ProviderAuthentication => ErrorCategory::AuthorizationError,
            ErrorCode::SandboxUnavailable | ErrorCode::CapabilityUnsupported => {
                ErrorCategory::CapabilityUnsupported
            }
            ErrorCode::ProviderTimeout | ErrorCode::IpcTimeout => ErrorCategory::TimeoutError,
            ErrorCode::ProviderMalformedStream
            | ErrorCode::ProviderRateLimited
            | ErrorCode::ProviderConnection
            | ErrorCode::ProviderInternal => ErrorCategory::ProviderError,
            ErrorCode::ContextOverflow => ErrorCategory::ValidationError,
            ErrorCode::IpcMessageTooLarge
            | ErrorCode::IpcVersionMismatch
            | ErrorCode::ProtocolError => ErrorCategory::ProtocolError,
            ErrorCode::EffectUnknownRequiresReconcile | ErrorCode::LaunchFailed => {
                ErrorCategory::ToolError
            }
            ErrorCode::NotFound | ErrorCode::WorkspaceUnresolved => ErrorCategory::NotFoundError,
            ErrorCode::Cancelled => ErrorCategory::CancelledError,
            ErrorCode::StorageError => ErrorCategory::StorageError,
            ErrorCode::Internal => ErrorCategory::InternalError,
        }
    }

    /// Technical retryability per `docs/contracts/errors.md` §3.
    ///
    /// This is a hint only: policies and side-effect safety still gate any real
    /// retry (G04).
    pub const fn default_retryable(self) -> bool {
        matches!(
            self,
            ErrorCode::VersionConflict
                | ErrorCode::PreconditionMismatch
                | ErrorCode::ProviderTimeout
                | ErrorCode::ProviderMalformedStream
                | ErrorCode::ProviderRateLimited
                | ErrorCode::ProviderConnection
                | ErrorCode::ProviderInternal
                | ErrorCode::IpcTimeout
                | ErrorCode::EffectUnknownRequiresReconcile
                | ErrorCode::StorageError
                | ErrorCode::Internal
        )
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for ErrorCode {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ErrorCode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        ErrorCode::from_str(&raw)
            .ok_or_else(|| serde::de::Error::custom(format!("unknown error code: {raw}")))
    }
}

/// Internal error kinds mapped deterministically onto public [`ErrorCode`]s.
///
/// This mirrors the mapping verified by G00 contract test T05. Unknown kinds
/// always map to [`ErrorCode::Internal`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InternalErrorKind {
    CommandValidation,
    StateInvalidTransition,
    IdempotencyMismatch,
    WorkspacePathEscape,
    PolicyDenied,
    ApprovalExpired,
    SandboxNotEnforced,
    ProviderDeadline,
    ProviderRateLimit,
    IpcTooLarge,
    IpcVersion,
    ToolEffectUnknown,
    StorageIo,
    CancellationRequested,
    EntityMissing,
    CapabilityMissing,
    Unknown(String),
}

impl InternalErrorKind {
    pub fn from_kind_str(kind: &str) -> Self {
        match kind {
            "command.validation" => InternalErrorKind::CommandValidation,
            "state.invalid_transition" => InternalErrorKind::StateInvalidTransition,
            "idempotency.mismatch" => InternalErrorKind::IdempotencyMismatch,
            "workspace.path_escape" => InternalErrorKind::WorkspacePathEscape,
            "policy.denied" => InternalErrorKind::PolicyDenied,
            "approval.expired" => InternalErrorKind::ApprovalExpired,
            "sandbox.not_enforced" => InternalErrorKind::SandboxNotEnforced,
            "provider.deadline" => InternalErrorKind::ProviderDeadline,
            "provider.rate_limit" => InternalErrorKind::ProviderRateLimit,
            "ipc.too_large" => InternalErrorKind::IpcTooLarge,
            "ipc.version" => InternalErrorKind::IpcVersion,
            "tool.effect_unknown" => InternalErrorKind::ToolEffectUnknown,
            "storage.io" => InternalErrorKind::StorageIo,
            "cancellation.requested" => InternalErrorKind::CancellationRequested,
            "entity.missing" => InternalErrorKind::EntityMissing,
            "capability.missing" => InternalErrorKind::CapabilityMissing,
            other => InternalErrorKind::Unknown(other.to_string()),
        }
    }

    pub const fn code(&self) -> ErrorCode {
        match self {
            InternalErrorKind::CommandValidation => ErrorCode::InvalidCommand,
            InternalErrorKind::StateInvalidTransition => ErrorCode::InvalidTransition,
            InternalErrorKind::IdempotencyMismatch => ErrorCode::IdempotencyPayloadMismatch,
            InternalErrorKind::WorkspacePathEscape => ErrorCode::PathOutsideWorkspace,
            InternalErrorKind::PolicyDenied => ErrorCode::PolicyDenied,
            InternalErrorKind::ApprovalExpired => ErrorCode::ApprovalExpired,
            InternalErrorKind::SandboxNotEnforced => ErrorCode::SandboxUnavailable,
            InternalErrorKind::ProviderDeadline => ErrorCode::ProviderTimeout,
            InternalErrorKind::ProviderRateLimit => ErrorCode::ProviderRateLimited,
            InternalErrorKind::IpcTooLarge => ErrorCode::IpcMessageTooLarge,
            InternalErrorKind::IpcVersion => ErrorCode::IpcVersionMismatch,
            InternalErrorKind::ToolEffectUnknown => ErrorCode::EffectUnknownRequiresReconcile,
            InternalErrorKind::StorageIo => ErrorCode::StorageError,
            InternalErrorKind::CancellationRequested => ErrorCode::Cancelled,
            InternalErrorKind::EntityMissing => ErrorCode::NotFound,
            InternalErrorKind::CapabilityMissing => ErrorCode::CapabilityUnsupported,
            InternalErrorKind::Unknown(_) => ErrorCode::Internal,
        }
    }
}

/// Canonical typed domain errors (G01-02).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DomainError {
    #[error("validation failed for {field}: {reason}")]
    Validation { field: String, reason: String },
    #[error("{entity} {id} was not found")]
    NotFound { entity: String, id: String },
    #[error("conflict: {reason}")]
    Conflict { reason: String },
    #[error("unauthorized: {reason}")]
    Unauthorized { reason: String },
    #[error("forbidden: {reason}")]
    Forbidden { reason: String },
    #[error("capability unsupported: {capability}")]
    Unsupported { capability: String },
    #[error("timeout during {operation}")]
    Timeout { operation: String },
    #[error("cancelled: {reason}")]
    Cancelled { reason: String },
    #[error("storage failure: {reason}")]
    Storage { reason: String },
    #[error("protocol violation: {reason}")]
    Protocol { reason: String },
    #[error("internal failure: {reason}")]
    Internal { reason: String },
}

impl DomainError {
    pub const fn code(&self) -> ErrorCode {
        match self {
            DomainError::Validation { .. } => ErrorCode::InvalidCommand,
            DomainError::NotFound { .. } => ErrorCode::NotFound,
            DomainError::Conflict { .. } => ErrorCode::InvalidTransition,
            DomainError::Unauthorized { .. } | DomainError::Forbidden { .. } => {
                ErrorCode::PolicyDenied
            }
            DomainError::Unsupported { .. } => ErrorCode::CapabilityUnsupported,
            DomainError::Timeout { .. } => ErrorCode::ProviderTimeout,
            DomainError::Cancelled { .. } => ErrorCode::Cancelled,
            DomainError::Storage { .. } => ErrorCode::StorageError,
            DomainError::Protocol { .. } => ErrorCode::ProtocolError,
            DomainError::Internal { .. } => ErrorCode::Internal,
        }
    }

    pub const fn category(&self) -> ErrorCategory {
        self.code().category()
    }

    pub const fn retryable(&self) -> bool {
        self.code().default_retryable()
    }

    /// Convert to the public, safe serialization. `message_safe` is derived
    /// from the typed variant and never contains raw infrastructure payloads.
    pub fn to_runtime(&self, correlation_id: &str) -> RuntimeError {
        RuntimeError::new(self.code(), self.to_string(), correlation_id)
    }
}

/// Public deterministic error serialization (invariants 65/66).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeError {
    pub code: ErrorCode,
    pub message_safe: String,
    pub retryable: bool,
    pub correlation_id: String,
    #[serde(default)]
    pub details_safe: Option<serde_json::Value>,
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message_safe)
    }
}

impl RuntimeError {
    pub fn new(code: ErrorCode, message_safe: impl Into<String>, correlation_id: &str) -> Self {
        let message_safe = Self::conform_message(code, message_safe.into());
        Self {
            code,
            message_safe,
            retryable: code.default_retryable(),
            correlation_id: correlation_id.to_string(),
            details_safe: None,
        }
    }

    /// Ép `message_safe` về đúng ràng buộc mà `schemas/errors.schema.json` công
    /// bố (`minLength: 1, maxLength: 512`).
    ///
    /// Trước đây đây chỉ là `debug_assert!`, nên release build và mọi đường
    /// `Deserialize` đều đi vòng qua — `RuntimeError` serialize ra có thể vi phạm
    /// schema do chính crate này sinh ra.
    ///
    /// Hàm này **không** panic và không phụ thuộc build profile: đây là bước
    /// chuẩn hóa, không phải kiểm tra. Trước đây debug và release hành vi khác
    /// nhau, tức hợp đồng lỗi phụ thuộc cách compile — không chấp nhận được ở
    /// crate nền.
    ///
    /// JSON Schema đếm `maxLength` theo **code point**, không theo byte, nên cắt
    /// theo `char` để không đứt UTF-8 giữa chừng. Kết quả là deterministic: cùng
    /// input luôn cho cùng output.
    fn conform_message(code: ErrorCode, message: String) -> String {
        if message.is_empty() {
            return code.as_str().to_string();
        }
        if message.chars().count() > MAX_MESSAGE_SAFE_LEN {
            return message.chars().take(MAX_MESSAGE_SAFE_LEN).collect();
        }
        message
    }

    pub fn with_details_safe(mut self, details: serde_json::Value) -> Self {
        self.details_safe = Some(details);
        self
    }

    pub fn from_internal_kind(
        kind: &str,
        message_safe: impl Into<String>,
        correlation_id: &str,
    ) -> Self {
        let code = InternalErrorKind::from_kind_str(kind).code();
        Self::new(code, message_safe, correlation_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_code_has_category_and_retryable() {
        for code in ErrorCode::ALL {
            let category = code.category();
            assert!(ErrorCategory::ALL.contains(&category), "{code:?}");
            let _ = code.default_retryable();
        }
    }

    #[test]
    fn unknown_internal_kind_maps_to_internal() {
        assert_eq!(
            InternalErrorKind::from_kind_str("something.unmapped").code(),
            ErrorCode::Internal
        );
    }

    #[test]
    fn serialization_is_deterministic() {
        let err = RuntimeError::new(ErrorCode::ProviderTimeout, "timeout", "corr_x");
        let a = serde_json::to_string(&err).unwrap();
        let b = serde_json::to_string(&err).unwrap();
        assert_eq!(a, b);
        let parsed: RuntimeError = serde_json::from_str(&a).unwrap();
        assert_eq!(parsed, err);
    }

    #[test]
    fn message_safe_is_conformed_to_schema_bounds() {
        // Non-empty: schema khai minLength 1.
        let empty = RuntimeError::new(ErrorCode::Internal, "", "corr_x");
        assert!(!empty.message_safe.is_empty());
        assert_eq!(empty.message_safe, ErrorCode::Internal.as_str());

        // maxLength đếm code point, KHÔNG đếm byte: 400 ký tự 3-byte vẫn hợp lệ
        // và phải được giữ nguyên — bản cũ dùng `.len()` (byte) sẽ cắt nhầm.
        let wide = "é".repeat(400);
        assert_eq!(wide.len(), 800, "precondition: 800 byte");
        let kept = RuntimeError::new(ErrorCode::Internal, wide.clone(), "corr_x");
        assert_eq!(kept.message_safe.chars().count(), 400);
        assert_eq!(kept.message_safe, wide);

        // Vượt biên theo code point thì bị cắt, và không đứt UTF-8.
        let over = "é".repeat(MAX_MESSAGE_SAFE_LEN + 50);
        let cut = RuntimeError::new(ErrorCode::Internal, over, "corr_x");
        assert_eq!(cut.message_safe.chars().count(), MAX_MESSAGE_SAFE_LEN);
        assert!(
            serde_json::to_string(&cut).is_ok(),
            "cắt phải giữ UTF-8 hợp lệ"
        );

        // Ràng buộc phải giữ được sau khi serialize: đây là điều trước đây hỏng.
        for err in [&empty, &kept, &cut] {
            let json = serde_json::to_value(err).unwrap();
            let len = json["message_safe"].as_str().unwrap().chars().count();
            assert!((1..=MAX_MESSAGE_SAFE_LEN).contains(&len), "len={len}");
        }
    }
}
