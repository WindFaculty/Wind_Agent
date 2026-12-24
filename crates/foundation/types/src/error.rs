//! Error codes and plan execution error reasons shared by every layer.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::optional;
use crate::run::RunState;
use crate::version::VersionToken;
use crate::{SafeU64, TurnId};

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
    /// A service with a process of its own is not running or stopped before it
    /// answered.
    ServiceUnavailable,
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
            Self::ServiceUnavailable => "service_unavailable",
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
            Self::ServiceUnavailable => "Dịch vụ nền đang khởi động lại. Hãy thử lại sau ít giây.",
        }
    }
}
