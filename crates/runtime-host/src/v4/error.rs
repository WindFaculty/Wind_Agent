//! v3 errors in the words of v4.

use windagent_api_v4::error::{ApiError, ErrorCode, ErrorDetails};
use windagent_protocol::v3::{ErrorCode as V3, RpcError, SafeU64};
use windagent_types::Failure;

use super::convert::{file_version, num};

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

pub fn invalid_state(message: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidState, message)
}

pub fn from_code(code: V3) -> ApiError {
    from_v3(RpcError::from_code(code))
}

pub fn from_failure(failure: Failure) -> ApiError {
    from_v3(failure.into())
}

pub fn from_v3(error: RpcError) -> ApiError {
    let mut details = ErrorDetails::default();
    let mut retry_after_ms = None;
    let code = match error.data {
        V3::InvalidParams | V3::RequestConflict => ErrorCode::InvalidParams,
        V3::CapabilityNotNegotiated => ErrorCode::Unsupported,
        V3::VersionMismatch => ErrorCode::VersionMismatch,
        V3::NotFound => ErrorCode::NotFound,
        V3::Conflict { path, actual, .. } => {
            details.path = Some(path);
            details.current_version = Some(file_version(actual));
            ErrorCode::Conflict
        }
        V3::FileLocked { path } => {
            details.path = Some(path);
            ErrorCode::FileLocked
        }
        V3::WorkspaceBusy { turn_id } => {
            details.turn_id = Some(turn_id.0.into());
            ErrorCode::WorkspaceBusy
        }
        V3::PathOutOfScope => ErrorCode::PathOutOfScope,
        V3::SecretFile => ErrorCode::SecretFile,
        V3::ApprovalInvalid | V3::ApprovalExpired => ErrorCode::ApprovalExpired,
        V3::PolicyDenied => ErrorCode::PolicyDenied,
        V3::ProviderAuth => ErrorCode::ProviderAuth,
        V3::ProviderRateLimited { retry_after_s } => {
            let wait = SafeU64::saturating(retry_after_s.get().saturating_mul(1000));
            retry_after_ms = (wait.get() > 0).then(|| num(wait));
            ErrorCode::ProviderRateLimited
        }
        V3::ProviderOverloaded => ErrorCode::ProviderOverloaded,
        V3::ProviderError { .. } => ErrorCode::ProviderError,
        V3::Timeout => ErrorCode::Timeout,
        V3::Cancelled => ErrorCode::Cancelled,
        V3::FrameTooLarge => ErrorCode::FrameTooLarge,
        V3::Internal => ErrorCode::Internal,
        V3::HashMismatch | V3::DownloadFailed | V3::RegistryUnavailable { .. } => {
            ErrorCode::DownloadFailed
        }
        V3::DependencyUnmet { task_ids } => {
            details.missing = Some(task_ids);
            ErrorCode::DependencyMissing
        }
        V3::AcpNotProbed { .. } => ErrorCode::DependencyMissing,
        V3::SkillExists { .. } => ErrorCode::AlreadyExists,
        V3::HookChanged { .. } | V3::AnswerConflict => ErrorCode::Conflict,
        V3::RunStateConflict { state, .. } => {
            details.state = serde_json::to_value(state)
                .ok()
                .and_then(|state| state.as_str().map(str::to_owned));
            ErrorCode::InvalidState
        }
        V3::PlanNotExecutable { .. } | V3::LifecycleConflict | V3::StaleDispatch => {
            ErrorCode::InvalidState
        }
    };
    let mut converted = ApiError::new(code, error.message);
    converted.retry_after_ms = retry_after_ms;
    if details != ErrorDetails::default() {
        converted = converted.with_details(details);
    }
    converted
}

/// Why a turn failed. The log keeps either the name of an error or its text.
pub fn from_turn(text: &str) -> ApiError {
    serde_json::from_value::<V3>(serde_json::json!(text))
        .map_or_else(|_| ApiError::new(ErrorCode::ProviderError, text), from_code)
}
