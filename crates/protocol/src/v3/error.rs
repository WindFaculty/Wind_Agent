//! Protocol v3 error codes, JSON-RPC mapping and Vietnamese default messages.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::v3::common::*;
use crate::v3::manager::RunState;

/// Stable JSON-RPC numeric codes, one per [`ErrorCode`] variant.
pub const ERROR_RPC_CODES: &[(&str, i32)] = &[
    ("invalid_params", -32001),
    ("capability_not_negotiated", -32002),
    ("version_mismatch", -32003),
    ("not_found", -32004),
    ("conflict", -32005),
    ("file_locked", -32006),
    ("workspace_busy", -32007),
    ("path_out_of_scope", -32008),
    ("secret_file", -32009),
    ("approval_invalid", -32010),
    ("approval_expired", -32011),
    ("policy_denied", -32012),
    ("provider_auth", -32013),
    ("provider_rate_limited", -32014),
    ("provider_overloaded", -32015),
    ("provider_error", -32016),
    ("timeout", -32017),
    ("cancelled", -32018),
    ("frame_too_large", -32019),
    ("internal", -32020),
    ("hash_mismatch", -32021),
    ("download_failed", -32022),
    ("dependency_unmet", -32023),
    ("plan_not_executable", -32024),
    ("skill_exists", -32025),
    ("hook_changed", -32026),
    // -32028 is intentionally unused: `claim_lost` is an internal settle
    // outcome, not a wire code (DES-G5-301).
    ("run_state_conflict", -32027),
    ("acp_not_probed", -32029),
    ("registry_unavailable", -32030),
    ("lifecycle_conflict", -32031),
    ("stale_dispatch", -32032),
    ("request_conflict", -32033),
    ("answer_conflict", -32034),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PlanNotExecutableReason {
    NotFound,
    AlreadyExecuted,
    Superseded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "code", rename_all = "snake_case", deny_unknown_fields)]
pub enum ErrorCode {
    InvalidParams,
    CapabilityNotNegotiated,
    VersionMismatch,
    NotFound,
    Conflict {
        path: String,
        expected: VersionToken,
        actual: VersionToken,
    },
    FileLocked {
        path: String,
    },
    WorkspaceBusy {
        turn_id: TurnId,
    },
    PathOutOfScope,
    SecretFile,
    ApprovalInvalid,
    ApprovalExpired,
    PolicyDenied,
    ProviderAuth,
    ProviderRateLimited {
        retry_after_s: SafeU64,
    },
    ProviderOverloaded,
    ProviderError {
        status: SafeU64,
    },
    Timeout,
    Cancelled,
    FrameTooLarge,
    Internal,
    HashMismatch,
    DownloadFailed,
    DependencyUnmet {
        task_ids: Vec<String>,
    },
    PlanNotExecutable {
        reason: PlanNotExecutableReason,
    },
    SkillExists {
        name: String,
    },
    HookChanged {
        hook_id: String,
        current_hash: String,
    },
    RunStateConflict {
        run_id: String,
        state: RunState,
    },
    AcpNotProbed {
        agent_id: String,
    },
    RegistryUnavailable {
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        agent_id: Option<String>,
    },
    LifecycleConflict,
    StaleDispatch,
    RequestConflict,
    AnswerConflict,
}

impl ErrorCode {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::InvalidParams => "invalid_params",
            Self::CapabilityNotNegotiated => "capability_not_negotiated",
            Self::VersionMismatch => "version_mismatch",
            Self::NotFound => "not_found",
            Self::Conflict { .. } => "conflict",
            Self::FileLocked { .. } => "file_locked",
            Self::WorkspaceBusy { .. } => "workspace_busy",
            Self::PathOutOfScope => "path_out_of_scope",
            Self::SecretFile => "secret_file",
            Self::ApprovalInvalid => "approval_invalid",
            Self::ApprovalExpired => "approval_expired",
            Self::PolicyDenied => "policy_denied",
            Self::ProviderAuth => "provider_auth",
            Self::ProviderRateLimited { .. } => "provider_rate_limited",
            Self::ProviderOverloaded => "provider_overloaded",
            Self::ProviderError { .. } => "provider_error",
            Self::Timeout => "timeout",
            Self::Cancelled => "cancelled",
            Self::FrameTooLarge => "frame_too_large",
            Self::Internal => "internal",
            Self::HashMismatch => "hash_mismatch",
            Self::DownloadFailed => "download_failed",
            Self::DependencyUnmet { .. } => "dependency_unmet",
            Self::PlanNotExecutable { .. } => "plan_not_executable",
            Self::SkillExists { .. } => "skill_exists",
            Self::HookChanged { .. } => "hook_changed",
            Self::RunStateConflict { .. } => "run_state_conflict",
            Self::AcpNotProbed { .. } => "acp_not_probed",
            Self::RegistryUnavailable { .. } => "registry_unavailable",
            Self::LifecycleConflict => "lifecycle_conflict",
            Self::StaleDispatch => "stale_dispatch",
            Self::RequestConflict => "request_conflict",
            Self::AnswerConflict => "answer_conflict",
        }
    }

    #[must_use]
    pub const fn rpc_code(&self) -> i32 {
        match self {
            Self::InvalidParams => -32001,
            Self::CapabilityNotNegotiated => -32002,
            Self::VersionMismatch => -32003,
            Self::NotFound => -32004,
            Self::Conflict { .. } => -32005,
            Self::FileLocked { .. } => -32006,
            Self::WorkspaceBusy { .. } => -32007,
            Self::PathOutOfScope => -32008,
            Self::SecretFile => -32009,
            Self::ApprovalInvalid => -32010,
            Self::ApprovalExpired => -32011,
            Self::PolicyDenied => -32012,
            Self::ProviderAuth => -32013,
            Self::ProviderRateLimited { .. } => -32014,
            Self::ProviderOverloaded => -32015,
            Self::ProviderError { .. } => -32016,
            Self::Timeout => -32017,
            Self::Cancelled => -32018,
            Self::FrameTooLarge => -32019,
            Self::Internal => -32020,
            Self::HashMismatch => -32021,
            Self::DownloadFailed => -32022,
            Self::DependencyUnmet { .. } => -32023,
            Self::PlanNotExecutable { .. } => -32024,
            Self::SkillExists { .. } => -32025,
            Self::HookChanged { .. } => -32026,
            Self::RunStateConflict { .. } => -32027,
            Self::AcpNotProbed { .. } => -32029,
            Self::RegistryUnavailable { .. } => -32030,
            Self::LifecycleConflict => -32031,
            Self::StaleDispatch => -32032,
            Self::RequestConflict => -32033,
            Self::AnswerConflict => -32034,
        }
    }

    #[must_use]
    pub const fn default_message(&self) -> &'static str {
        match self {
            Self::InvalidParams => "Tham số không hợp lệ.",
            Self::CapabilityNotNegotiated => "Phương thức chưa được thương lượng trong initialize.",
            Self::VersionMismatch => "Phiên bản protocol không khớp.",
            Self::NotFound => "Không tìm thấy đối tượng.",
            Self::Conflict { .. } => "Tệp đã thay đổi kể từ phiên bản cơ sở.",
            Self::FileLocked { .. } => "Tệp đang bị tiến trình khác giữ.",
            Self::WorkspaceBusy { .. } => "Workspace đang có lượt chạy.",
            Self::PathOutOfScope => "Đường dẫn nằm ngoài workspace.",
            Self::SecretFile => "Tệp được đánh dấu bí mật.",
            Self::ApprovalInvalid => "Token duyệt không hợp lệ.",
            Self::ApprovalExpired => "Token duyệt đã hết hạn.",
            Self::PolicyDenied => "Chính sách đã chặn thao tác.",
            Self::ProviderAuth => "Provider từ chối xác thực.",
            Self::ProviderRateLimited { .. } => "Provider giới hạn tần suất, hãy thử lại sau.",
            Self::ProviderOverloaded => "Provider đang quá tải.",
            Self::ProviderError { .. } => "Provider trả lỗi.",
            Self::Timeout => "Yêu cầu đã hết thời gian chờ.",
            Self::Cancelled => "Yêu cầu đã bị hủy.",
            Self::FrameTooLarge => "Khung vượt quá giới hạn byte.",
            Self::Internal => "Lỗi nội bộ của host.",
            Self::HashMismatch => "Mã băm SHA-256 của bản tải không khớp danh mục đã ghim.",
            Self::DownloadFailed => "Tải bản ghim thất bại.",
            Self::DependencyUnmet { .. } => "Các tác vụ phụ thuộc chưa hoàn thành.",
            Self::PlanNotExecutable { .. } => "Kế hoạch hoặc spec không thể thực thi.",
            Self::SkillExists { .. } => "Skill đã tồn tại trong kho.",
            Self::HookChanged { .. } => "Nội dung hook hoặc script tham chiếu đã thay đổi.",
            Self::RunStateConflict { .. } => "Thao tác không khớp trạng thái hiện tại của run.",
            Self::AcpNotProbed { .. } => "Agent ACP chưa đạt probe kết nối.",
            Self::RegistryUnavailable { .. } => {
                "Registry ACP không khả dụng và không có cache dự phòng."
            }
            Self::LifecycleConflict => "Chuyển trạng thái vòng đời không hợp lệ.",
            Self::StaleDispatch => "Dispatch đã cũ hoặc không còn hiệu lực.",
            Self::RequestConflict => "request_id đã được dùng cho một yêu cầu khác.",
            Self::AnswerConflict => "Câu trả lời không khớp với quyết định đã ghi.",
        }
    }
}

/// JSON-RPC error object for protocol v3.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RpcError {
    pub code: i32,
    pub message: String,
    pub data: ErrorCode,
}

impl RpcError {
    #[must_use]
    pub fn from_code(data: ErrorCode) -> Self {
        Self {
            code: data.rpc_code(),
            message: data.default_message().to_string(),
            data,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::v3::*;

    #[test]
    fn rpc_codes_are_unique_and_match_the_documented_table() {
        for (code, rpc_code) in ERROR_RPC_CODES {
            let variant = match *code {
                "invalid_params" => ErrorCode::InvalidParams,
                "capability_not_negotiated" => ErrorCode::CapabilityNotNegotiated,
                "version_mismatch" => ErrorCode::VersionMismatch,
                "not_found" => ErrorCode::NotFound,
                "conflict" => ErrorCode::Conflict {
                    path: "a".into(),
                    expected: VersionToken {
                        sha256: "0".into(),
                        size: SafeU64::new(0),
                        mtime_ms: SafeU64::new(0),
                    },
                    actual: VersionToken {
                        sha256: "0".into(),
                        size: SafeU64::new(0),
                        mtime_ms: SafeU64::new(0),
                    },
                },
                "file_locked" => ErrorCode::FileLocked { path: "a".into() },
                "workspace_busy" => ErrorCode::WorkspaceBusy {
                    turn_id: TurnId::from("t"),
                },
                "path_out_of_scope" => ErrorCode::PathOutOfScope,
                "secret_file" => ErrorCode::SecretFile,
                "approval_invalid" => ErrorCode::ApprovalInvalid,
                "approval_expired" => ErrorCode::ApprovalExpired,
                "policy_denied" => ErrorCode::PolicyDenied,
                "provider_auth" => ErrorCode::ProviderAuth,
                "provider_rate_limited" => ErrorCode::ProviderRateLimited {
                    retry_after_s: SafeU64::new(1),
                },
                "provider_overloaded" => ErrorCode::ProviderOverloaded,
                "provider_error" => ErrorCode::ProviderError {
                    status: SafeU64::new(500),
                },
                "timeout" => ErrorCode::Timeout,
                "cancelled" => ErrorCode::Cancelled,
                "frame_too_large" => ErrorCode::FrameTooLarge,
                "internal" => ErrorCode::Internal,
                "hash_mismatch" => ErrorCode::HashMismatch,
                "download_failed" => ErrorCode::DownloadFailed,
                "dependency_unmet" => ErrorCode::DependencyUnmet {
                    task_ids: vec!["t-1".into()],
                },
                "plan_not_executable" => ErrorCode::PlanNotExecutable {
                    reason: PlanNotExecutableReason::AlreadyExecuted,
                },
                "skill_exists" => ErrorCode::SkillExists {
                    name: "demo-skill".into(),
                },
                "hook_changed" => ErrorCode::HookChanged {
                    hook_id: "h-1".into(),
                    current_hash: "abc".into(),
                },
                "run_state_conflict" => ErrorCode::RunStateConflict {
                    run_id: "run-1".into(),
                    state: RunState::Done,
                },
                "acp_not_probed" => ErrorCode::AcpNotProbed {
                    agent_id: "opencode".into(),
                },
                "registry_unavailable" => ErrorCode::RegistryUnavailable {
                    agent_id: Some("opencode".into()),
                },
                "lifecycle_conflict" => ErrorCode::LifecycleConflict,
                "stale_dispatch" => ErrorCode::StaleDispatch,
                "request_conflict" => ErrorCode::RequestConflict,
                "answer_conflict" => ErrorCode::AnswerConflict,
                other => panic!("undocumented code {other}"),
            };
            assert_eq!(variant.as_str(), *code);
            assert_eq!(variant.rpc_code(), *rpc_code);
            assert!(!variant.default_message().is_empty());
        }

        let mut codes: Vec<i32> = ERROR_RPC_CODES.iter().map(|(_, code)| *code).collect();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), ERROR_RPC_CODES.len());
    }
}
