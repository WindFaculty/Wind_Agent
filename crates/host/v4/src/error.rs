//! The errors of the domains in the words of v4.

use windagent_api_v4::error::{ApiError, ErrorCode, ErrorDetails};
use windagent_types::{ErrorCode as Cause, Failure, SafeU64};

use super::value::{file_version, num};

pub fn internal(error: impl std::fmt::Display) -> ApiError {
    eprintln!("windagent-runtime-host: api v4: {error}");
    ApiError::new(ErrorCode::Internal, "Lỗi nội bộ của host.")
}

pub fn unsupported(field: &str, message: &str) -> ApiError {
    ApiError::new(ErrorCode::Unsupported, message).with_details(ErrorDetails {
        field: Some(field.to_owned()),
        ..ErrorDetails::default()
    })
}

pub fn invalid(field: &str, message: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidParams, message).with_details(ErrorDetails {
        field: Some(field.to_owned()),
        ..ErrorDetails::default()
    })
}

/// A service with a process of its own did not answer.
pub fn service_unavailable(service: &str, reason: &str) -> ApiError {
    eprintln!("windagent-runtime-host: api v4: {reason}");
    ApiError::new(
        ErrorCode::ServiceUnavailable,
        "Dịch vụ nền đang khởi động lại. Hãy thử lại sau ít giây.",
    )
    .with_details(ErrorDetails {
        service: Some(service.to_owned()),
        ..ErrorDetails::default()
    })
}

pub fn invalid_state(message: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidState, message)
}

pub fn from_code(code: Cause) -> ApiError {
    from_failure(code)
}

pub fn from_failure(failure: impl Into<Failure>) -> ApiError {
    let Failure { code, message } = failure.into();
    let mut details = ErrorDetails::default();
    let mut retry_after_ms = None;
    let code = match code {
        Cause::InvalidParams | Cause::RequestConflict => ErrorCode::InvalidParams,
        Cause::CapabilityNotNegotiated => ErrorCode::Unsupported,
        Cause::VersionMismatch => ErrorCode::VersionMismatch,
        Cause::NotFound => ErrorCode::NotFound,
        Cause::Conflict { path, actual, .. } => {
            details.path = Some(path);
            details.current_version = Some(file_version(actual));
            ErrorCode::Conflict
        }
        Cause::FileLocked { path } => {
            details.path = Some(path);
            ErrorCode::FileLocked
        }
        Cause::WorkspaceBusy { turn_id } => {
            details.turn_id = Some(turn_id.0.into());
            ErrorCode::WorkspaceBusy
        }
        Cause::PathOutOfScope => ErrorCode::PathOutOfScope,
        Cause::SecretFile => ErrorCode::SecretFile,
        Cause::ApprovalInvalid | Cause::ApprovalExpired => ErrorCode::ApprovalExpired,
        Cause::PolicyDenied => ErrorCode::PolicyDenied,
        Cause::ProviderAuth => ErrorCode::ProviderAuth,
        Cause::ProviderRateLimited { retry_after_s } => {
            let wait = SafeU64::saturating(retry_after_s.get().saturating_mul(1000));
            retry_after_ms = (wait.get() > 0).then(|| num(wait));
            ErrorCode::ProviderRateLimited
        }
        Cause::ProviderOverloaded => ErrorCode::ProviderOverloaded,
        Cause::ProviderError { .. } => ErrorCode::ProviderError,
        Cause::Timeout => ErrorCode::Timeout,
        Cause::Cancelled => ErrorCode::Cancelled,
        Cause::FrameTooLarge => ErrorCode::FrameTooLarge,
        Cause::Internal => ErrorCode::Internal,
        Cause::ServiceUnavailable => ErrorCode::ServiceUnavailable,
        Cause::HashMismatch | Cause::DownloadFailed | Cause::RegistryUnavailable { .. } => {
            ErrorCode::DownloadFailed
        }
        Cause::DependencyUnmet { task_ids } => {
            details.missing = Some(task_ids);
            ErrorCode::DependencyMissing
        }
        Cause::AcpNotProbed { .. } => ErrorCode::DependencyMissing,
        Cause::SkillExists { .. } => ErrorCode::AlreadyExists,
        Cause::HookChanged { .. } | Cause::AnswerConflict => ErrorCode::Conflict,
        Cause::RunStateConflict { state, .. } => {
            details.state = serde_json::to_value(state)
                .ok()
                .and_then(|state| state.as_str().map(str::to_owned));
            ErrorCode::InvalidState
        }
        Cause::PlanNotExecutable { .. } | Cause::LifecycleConflict | Cause::StaleDispatch => {
            ErrorCode::InvalidState
        }
    };
    let mut converted = ApiError::new(code, message);
    converted.retry_after_ms = retry_after_ms;
    if details != ErrorDetails::default() {
        converted = converted.with_details(details);
    }
    converted
}

/// Why a turn failed. The log keeps either the name of an error or its text.
pub fn from_turn(text: &str) -> ApiError {
    serde_json::from_value::<Cause>(serde_json::json!(text))
        .map_or_else(|_| ApiError::new(ErrorCode::ProviderError, text), from_code)
}
