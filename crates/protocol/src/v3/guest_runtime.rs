//! Giao thức JSON-RPC 2.0 nội bộ host ↔ `windagent-guest-runtime` (ADR-G7-005).
//!
//! Các kiểu trong module này dùng chung giữa `windagent-guest-runtime` (P4) và
//! proxy phía host (P5). Chúng KHÔNG đăng ký vào bảng phương thức desktop
//! (`ClientMethod`).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::v3::common::*;
use crate::v3::notification::{SessionUpdateNotification, WorkspaceUpdateNotification};
use crate::v3::session::{ContentBlock, SessionMode};
use crate::v3::settings::{ContextSettings, SkillsSettings, WebSearchSettings};

/// Phiên bản giao thức host ↔ guest hiện tại.
pub const GUEST_RUNTIME_PROTOCOL_VERSION: u32 = 1;

// Phương thức host → guest.
pub const METHOD_INITIALIZE: &str = "initialize";
pub const METHOD_TURN_START: &str = "turn/start";
pub const METHOD_TURN_CANCEL: &str = "turn/cancel";
pub const METHOD_TURN_STEER: &str = "turn/steer";
pub const METHOD_SESSION_SET_MODEL: &str = "session/set_model";
pub const METHOD_SESSION_SET_MODE: &str = "session/set_mode";
pub const METHOD_GATEWAY_ROTATE: &str = "gateway/rotate";
pub const METHOD_EVENTS_SINCE: &str = "events/since";
pub const METHOD_PING: &str = "ping";
pub const METHOD_SHUTDOWN: &str = "shutdown";

// Thông báo guest → host.
pub const NOTIFY_SESSION_UPDATE: &str = "session/update";
pub const NOTIFY_WORKSPACE_UPDATE: &str = "workspace/update";
pub const NOTIFY_RUNTIME_NOTICE: &str = "runtime/notice";

/// Giao thức HTTP mà cổng lease loopback trên host phục vụ cho phiên guest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GuestGatewayProtocol {
    OpenaiChat,
    #[serde(alias = "anthropic_messages")]
    Anthropic,
    OpenaiResponses,
}

impl GuestGatewayProtocol {
    #[must_use]
    pub const fn to_v3_protocol(self) -> Protocol {
        match self {
            Self::OpenaiChat => Protocol::OpenaiChat,
            Self::Anthropic => Protocol::AnthropicMessages,
            Self::OpenaiResponses => Protocol::OpenaiResponses,
        }
    }
}

/// Thông tin kết nối cổng lease loopback của host (chỉ mang token ngắn hạn,
/// không bao giờ chứa khóa provider thật).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestGatewayConfig {
    pub base_url: String,
    pub token: String,
    pub protocol: GuestGatewayProtocol,
}

/// Một tệp ngữ cảnh chỉ đọc host gửi vào guest lúc khởi tạo (`AGENTS.md`,
/// skills, memory).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestContextFile {
    pub path: String,
    pub content: String,
}

/// Tập con của `HostSettings` mà vòng lặp agent trong guest cần dùng.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestAgentSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_steps: Option<SafeU64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_timeout_s: Option<SafeU64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<ContextSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<SafeU64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deny_path_globs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deny_command_prefixes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_search: Option<WebSearchSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<SkillsSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_enabled: Option<bool>,
}

/// Tham số phương thức `initialize`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestInitializeParams {
    pub protocol_version: u32,
    pub session_id: SessionId,
    pub model_ref: ModelRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<SessionMode>,
    #[serde(default)]
    pub settings: GuestAgentSettings,
    pub gateway: GuestGatewayConfig,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context_files: Vec<GuestContextFile>,
    #[serde(default)]
    pub resume: bool,
}

/// Kết quả phương thức `initialize`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestInitializeResult {
    pub guest_version: String,
    pub seq_head: SafeU64,
}

/// Tham số phương thức `turn/start`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestTurnStartParams {
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<ContentBlock>,
}

/// Kết quả phương thức `turn/start`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestTurnStartResult {
    pub turn_id: TurnId,
}

/// Tham số phương thức `turn/cancel`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestTurnCancelParams {
    pub turn_id: TurnId,
}

/// Kết quả phương thức `turn/cancel`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestTurnCancelResult {
    pub turn_id: TurnId,
    pub state: TurnState,
}

/// Tham số phương thức `turn/steer`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestTurnSteerParams {
    pub turn_id: TurnId,
    pub text: String,
}

/// Kết quả phương thức `turn/steer`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestTurnSteerResult {
    pub accepted: bool,
}

/// Tham số phương thức `session/set_model`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestSessionSetModelParams {
    pub model_ref: ModelRef,
}

/// Kết quả phương thức `session/set_model`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestSessionSetModelResult {
    pub model_ref: ModelRef,
}

/// Tham số phương thức `session/set_mode`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestSessionSetModeParams {
    pub mode: SessionMode,
}

/// Kết quả phương thức `session/set_mode`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestSessionSetModeResult {
    pub mode: SessionMode,
}

/// Tham số phương thức `gateway/rotate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestGatewayRotateParams {
    pub base_url: String,
    pub token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<GuestGatewayProtocol>,
}

/// Kết quả phương thức `gateway/rotate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestGatewayRotateResult {
    pub rotated: bool,
}

/// Tham số phương thức `events/since`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestEventsSinceParams {
    pub seq: SafeU64,
}

/// Thông báo `session/update` từ guest gửi host (kèm `seq` đơn điệu của journal).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestSessionUpdateNotification {
    pub seq: SafeU64,
    pub notification: SessionUpdateNotification,
}

/// Thông báo `workspace/update` từ guest gửi host (kèm `seq` đơn điệu của journal).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestWorkspaceUpdateNotification {
    pub seq: SafeU64,
    pub notification: WorkspaceUpdateNotification,
}

/// Mức độ của thông báo `runtime/notice`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GuestNoticeLevel {
    Info,
    Warn,
    Error,
}

/// Thông báo `runtime/notice` cho lỗi hoặc sự kiện môi trường trong guest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestRuntimeNotice {
    pub level: GuestNoticeLevel,
    pub message: String,
}

/// Một bản ghi sự kiện lưu trong journal của `guest-runtime` và trả về qua
/// `events/since`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "method", content = "params")]
pub enum GuestJournalEvent {
    #[serde(rename = "session/update")]
    SessionUpdate(GuestSessionUpdateNotification),
    #[serde(rename = "workspace/update")]
    WorkspaceUpdate(GuestWorkspaceUpdateNotification),
}

impl GuestJournalEvent {
    #[must_use]
    pub const fn seq(&self) -> u64 {
        match self {
            Self::SessionUpdate(item) => item.seq.get(),
            Self::WorkspaceUpdate(item) => item.seq.get(),
        }
    }
}

/// Kết quả phương thức `events/since`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestEventsSinceResult {
    pub seq_head: SafeU64,
    pub events: Vec<GuestJournalEvent>,
}

/// Tham số phương thức `ping`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestPingParams {}

/// Kết quả phương thức `ping`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestPingResult {
    pub pong: bool,
    pub seq_head: SafeU64,
}

/// Tham số phương thức `shutdown`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestShutdownParams {
    #[serde(default)]
    pub graceful: bool,
}

/// Kết quả phương thức `shutdown`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestShutdownResult {
    pub ok: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v3::{SessionUpdate, TurnId};

    #[test]
    fn guest_initialize_round_trip_and_strict_fields() {
        let params = GuestInitializeParams {
            protocol_version: GUEST_RUNTIME_PROTOCOL_VERSION,
            session_id: SessionId::from("sess-1"),
            model_ref: ModelRef {
                provider_id: ProviderId::from("openai"),
                model_id: ModelId::from("gpt-4.1"),
            },
            title: Some("Phiên thử".to_string()),
            mode: Some(SessionMode::Normal),
            settings: GuestAgentSettings {
                max_steps: Some(SafeU64::new(30)),
                command_timeout_s: Some(SafeU64::new(60)),
                ..GuestAgentSettings::default()
            },
            gateway: GuestGatewayConfig {
                base_url: "http://10.0.0.1:18080/v1".to_string(),
                token: "lease-token".to_string(),
                protocol: GuestGatewayProtocol::OpenaiChat,
            },
            context_files: vec![GuestContextFile {
                path: "AGENTS.md".to_string(),
                content: "# Hướng dẫn".to_string(),
            }],
            resume: false,
        };
        let encoded = serde_json::to_string(&params).expect("serialize");
        let decoded: GuestInitializeParams = serde_json::from_str(&encoded).expect("deserialize");
        assert_eq!(decoded, params);

        let schema = schemars::schema_for!(GuestInitializeParams);
        assert!(serde_json::to_value(&schema).is_ok());

        // Từ chối trường lạ.
        let bad = serde_json::from_str::<GuestShutdownParams>(r#"{"graceful":true,"extra":1}"#);
        assert!(bad.is_err());
    }

    #[test]
    fn guest_journal_event_preserves_seq_and_method_tag() {
        let event = GuestJournalEvent::SessionUpdate(GuestSessionUpdateNotification {
            seq: SafeU64::new(7),
            notification: SessionUpdateNotification {
                session_id: SessionId::from("sess-1"),
                seq: SafeU64::new(7),
                update: SessionUpdate::TurnCompleted {
                    turn_id: TurnId::from("turn-1"),
                    state: TurnState::Completed,
                    stop_reason: "end_turn".to_string(),
                    error: None,
                },
            },
        });
        let raw = serde_json::to_string(&event).expect("serialize");
        assert!(raw.contains(r#""method":"session/update""#));
        let back: GuestJournalEvent = serde_json::from_str(&raw).expect("deserialize");
        assert_eq!(back.seq(), 7);
        assert_eq!(back, event);
    }
}
