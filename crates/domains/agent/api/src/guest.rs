//! Giao thức JSON-RPC 2.0 nội bộ host ↔ `windagent-guest-runtime` (ADR-G7-005).
//!
//! Các kiểu trong module này dùng chung giữa `windagent-guest-runtime` (P4) và
//! proxy phía host (P5). Chúng KHÔNG đăng ký vào bảng phương thức desktop
//! (`ClientMethod`).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::settings::{ContextSettings, WebSearchSettings};
use windagent_extension_api::SkillsSettings;
use windagent_gateway_api::Protocol;
use windagent_session_api::{ContentBlock, SessionMode, SessionUpdateNotification, TurnState};
use windagent_types::{ModelRef, SafeU64, SessionId, TurnId};
use windagent_workspace_api::WorkspaceUpdateNotification;

/// Phiên bản giao thức host ↔ guest hiện tại.
pub const GUEST_RUNTIME_PROTOCOL_VERSION: u32 = 1;

// Phương thức host → guest.
pub const METHOD_INITIALIZE: &str = "initialize";
pub const METHOD_TURN_START: &str = "turn/start";
pub const METHOD_TURN_CANCEL: &str = "turn/cancel";
pub const METHOD_TURN_STEER: &str = "turn/steer";
pub const METHOD_SESSION_SET_MODEL: &str = "session/set_model";
pub const METHOD_SESSION_SET_MODE: &str = "session/set_mode";
pub const METHOD_SESSION_SET_GUI: &str = "session/set_gui";
pub const METHOD_GUI_LEASE: &str = "gui/lease";
pub const METHOD_GATEWAY_ROTATE: &str = "gateway/rotate";
pub const METHOD_EVENTS_SINCE: &str = "events/since";
pub const METHOD_CHANGES_EXPORT: &str = "changes/export";
pub const METHOD_PING: &str = "ping";
pub const METHOD_SHUTDOWN: &str = "shutdown";

// Thông báo guest → host.
pub const NOTIFY_SESSION_UPDATE: &str = "session/update";
pub const NOTIFY_WORKSPACE_UPDATE: &str = "workspace/update";
pub const NOTIFY_RUNTIME_NOTICE: &str = "runtime/notice";
pub const NOTIFY_CHANGES_CHUNK: &str = "changes/chunk";
pub const NOTIFY_ACTIVITY: &str = "activity/add";

/// Giới hạn kích thước tối đa (16 MiB) của một tệp được gửi kèm nội dung qua `changes/export`.
pub const GUEST_EXPORT_MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// Kích thước khối byte thô mặc định (64 KiB) trước mã hóa base64 cho mỗi thông báo `changes/chunk`.
pub const GUEST_EXPORT_CHUNK_BYTES: usize = 64 * 1024;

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

/// Bên đang giữ quyền điều khiển màn hình máy ảo (lease input GUI).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GuestGuiLeaseHolder {
    Agent,
    Human,
}

/// Lý do chặn `gui_act` khi người dùng đang giữ quyền điều khiển màn hình.
pub const HUMAN_CONTROLS_REASON: &str =
    "Người dùng đang giữ quyền điều khiển màn hình máy ảo; chờ họ trả quyền";

/// Tham số phương thức `session/set_gui`: bật/tắt công cụ GUI trong guest-runtime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestSessionSetGuiParams {
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket: Option<String>,
}

/// Kết quả phương thức `session/set_gui`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestSessionSetGuiResult {
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket: Option<String>,
}

/// Tham số phương thức `gui/lease`: host báo bên giữ quyền điều khiển màn hình.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestGuiLeaseParams {
    pub holder: GuestGuiLeaseHolder,
}

/// Kết quả phương thức `gui/lease`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestGuiLeaseResult {
    pub holder: GuestGuiLeaseHolder,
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

/// Thông báo `activity/add`: một việc agent vừa làm xong trong guest, để host
/// ghi vào nhật ký của máy. Không nằm trong journal vì ảnh màn hình quá lớn để
/// giữ và gửi lại; việc làm xong lúc host vắng mặt thì nhật ký không có.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum GuestActivity {
    Gui(crate::GuiStep),
    /// Bản ghi audit của một lệnh, đã che bí mật.
    Command {
        ts: SafeU64,
        record: serde_json::Value,
    },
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

// ---------------------------------------------------------------------------
// Xuất thay đổi từ guest về host (`changes/export`, ADR-G7-005 quyết định 7)
//
// Quy ước truyền tải trên kênh JSON-RPC 2.0 theo dòng:
// 1. Host gửi yêu cầu `changes/export` kèm danh sách `base_files` (`rel`, `sha256`).
// 2. Guest quét `<root>/work` (bỏ `target/`, `node_modules/`, `.git/`,
//    `.windagent/`, `.windagent-cache/`, `.windagent-synced/`), KHÔNG đi theo
//    symlink hay tệp đặc biệt.
// 3. Với mỗi tệp thường `added` hoặc `modified` có `size <= 16 MiB`, guest gửi
//    lần lượt các thông báo JSON-RPC `changes/chunk` (mỗi khối mặc định 64 KiB
//    byte thô mã hóa base64 chuẩn RFC 4648, `chunk_index` tăng từ 0, khối cuối
//    có `eof: true`). Tệp `deleted`, `symlink`, `special` và tệp > 16 MiB
//    KHÔNG gửi chunk (`content_omitted: true`), chỉ báo metadata.
// 4. Sau khi đẩy hết các chunk, guest trả phản hồi `GuestChangesExportResult`
//    chứa toàn bộ danh sách `entries` đã sắp xếp theo `rel`.
// ---------------------------------------------------------------------------

/// Một tệp cơ sở mà host gửi sang guest trong `changes/export` để so sánh.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestBaseFile {
    pub rel: String,
    pub sha256: String,
}

/// Tham số phương thức `changes/export`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestChangesExportParams {
    #[serde(default)]
    pub base_files: Vec<GuestBaseFile>,
    /// Kích thước khối byte thô (trước base64) cho mỗi thông báo `changes/chunk`.
    /// Bỏ trống dùng mặc định `GUEST_EXPORT_CHUNK_BYTES` (64 KiB).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chunk_bytes: Option<SafeU64>,
    /// Mã phiên xuất tùy chọn để ghép các thông báo `changes/chunk` với đúng lời gọi.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export_id: Option<String>,
}

/// Phân loại thay đổi một mục trong `<root>/work` so với cơ sở.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GuestChangeKind {
    Added,
    Modified,
    Deleted,
    Symlink,
    Special,
}

/// Bản ghi metadata của một mục thay đổi trong kết quả `changes/export`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestChangeEntry {
    pub rel: String,
    pub kind: GuestChangeKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    pub size: SafeU64,
    /// Quyền POSIX của tệp (0 nếu đã xóa hoặc không có trên Windows).
    pub mode: u32,
    /// `true` khi nội dung không gửi qua `changes/chunk` (deleted, symlink,
    /// special, hoặc tệp > 16 MiB).
    #[serde(default)]
    pub content_omitted: bool,
}

/// Thông báo `changes/chunk` mang một khối nội dung mã hóa base64 của tệp
/// `added` hoặc `modified`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestChangeChunk {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export_id: Option<String>,
    pub rel: String,
    pub chunk_index: SafeU64,
    pub data_base64: String,
    pub eof: bool,
}

/// Kết quả phương thức `changes/export`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestChangesExportResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export_id: Option<String>,
    pub entries: Vec<GuestChangeEntry>,
}

const BASE64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Mã hóa lát byte sang chuỗi base64 chuẩn RFC 4648 (có padding `=`).
#[must_use]
pub fn encode_base64(input: &[u8]) -> String {
    if input.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(BASE64_TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(BASE64_TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(BASE64_TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(BASE64_TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Giải mã chuỗi base64 chuẩn RFC 4648 (từ chối ký tự lạ hoặc padding sai).
pub fn decode_base64(input: &str) -> Result<Vec<u8>, &'static str> {
    let bytes = input.as_bytes();
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    if !bytes.len().is_multiple_of(4) {
        return Err("độ dài chuỗi base64 không chia hết cho 4");
    }
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    let mut seen_pad = false;
    for chunk in bytes.chunks_exact(4) {
        if seen_pad {
            return Err("dữ liệu xuất hiện sau padding base64");
        }
        let mut vals = [0u8; 4];
        let mut pad = 0usize;
        for (idx, &b) in chunk.iter().enumerate() {
            if b == b'=' {
                if idx < 2 {
                    return Err("vị trí padding base64 không hợp lệ");
                }
                pad += 1;
                vals[idx] = 0;
            } else {
                if pad > 0 {
                    return Err("ký tự dữ liệu xuất hiện sau padding base64");
                }
                vals[idx] = match b {
                    b'A'..=b'Z' => b - b'A',
                    b'a'..=b'z' => b - b'a' + 26,
                    b'0'..=b'9' => b - b'0' + 52,
                    b'+' => 62,
                    b'/' => 63,
                    _ => return Err("ký tự base64 không hợp lệ"),
                };
            }
        }
        if pad > 0 {
            seen_pad = true;
        }
        out.push((vals[0] << 2) | (vals[1] >> 4));
        if pad < 2 {
            out.push((vals[1] << 4) | (vals[2] >> 2));
        }
        if pad < 1 {
            out.push((vals[2] << 6) | vals[3]);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_session_api::SessionUpdate;
    use windagent_types::{ModelId, ProviderId, TurnId};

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

    #[test]
    fn changes_export_types_round_trip_and_base64_works() {
        let params = GuestChangesExportParams {
            base_files: vec![GuestBaseFile {
                rel: "src/lib.rs".to_string(),
                sha256: "deadbeef".to_string(),
            }],
            chunk_bytes: Some(SafeU64::new(4096)),
            export_id: Some("exp-1".to_string()),
        };
        let encoded = serde_json::to_string(&params).expect("serialize params");
        let decoded: GuestChangesExportParams =
            serde_json::from_str(&encoded).expect("deserialize params");
        assert_eq!(decoded, params);

        let chunk = GuestChangeChunk {
            export_id: Some("exp-1".to_string()),
            rel: "src/lib.rs".to_string(),
            chunk_index: SafeU64::new(0),
            data_base64: encode_base64(b"hello world"),
            eof: true,
        };
        let chunk_raw = serde_json::to_string(&chunk).expect("serialize chunk");
        let chunk_back: GuestChangeChunk =
            serde_json::from_str(&chunk_raw).expect("deserialize chunk");
        assert_eq!(chunk_back, chunk);
        assert_eq!(
            decode_base64(&chunk_back.data_base64).expect("decode"),
            b"hello world"
        );

        let result = GuestChangesExportResult {
            export_id: Some("exp-1".to_string()),
            entries: vec![
                GuestChangeEntry {
                    rel: "src/lib.rs".to_string(),
                    kind: GuestChangeKind::Modified,
                    sha256: Some("cafebabe".to_string()),
                    size: SafeU64::new(11),
                    mode: 0o644,
                    content_omitted: false,
                },
                GuestChangeEntry {
                    rel: "evil-link".to_string(),
                    kind: GuestChangeKind::Symlink,
                    sha256: None,
                    size: SafeU64::new(0),
                    mode: 0o777,
                    content_omitted: true,
                },
            ],
        };
        let res_raw = serde_json::to_string(&result).expect("serialize result");
        let res_back: GuestChangesExportResult =
            serde_json::from_str(&res_raw).expect("deserialize result");
        assert_eq!(res_back, result);

        // Kiểm tra biên base64 (0, 1, 2, 3, 256 byte) và chuỗi lỗi.
        for sample in [
            &b""[..],
            &b"f"[..],
            &b"fo"[..],
            &b"foo"[..],
            &b"foob"[..],
            &b"fooba"[..],
            &b"foobar"[..],
        ] {
            let b64 = encode_base64(sample);
            assert_eq!(decode_base64(&b64).expect("valid"), sample);
        }
        let all_bytes: Vec<u8> = (0u8..=255).collect();
        assert_eq!(
            decode_base64(&encode_base64(&all_bytes)).expect("all bytes"),
            all_bytes
        );
        assert!(decode_base64("abc").is_err());
        assert!(decode_base64("Zm9v!").is_err());
        assert!(decode_base64("Zg=a").is_err());
        assert!(decode_base64("====").is_err());
    }
}
