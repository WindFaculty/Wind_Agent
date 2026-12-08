pub mod redaction;
pub mod transport;
pub mod v3;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u16 = 1;
pub const PROTOCOL_VERSION_V2: u16 = 2;
pub const SUPPORTED_PROTOCOL_VERSIONS: [u16; 2] = [PROTOCOL_VERSION, PROTOCOL_VERSION_V2];
pub const JSON_RPC: &str = "2.0";
pub const MAX_FRAME_BYTES: usize = 4096;
pub const MAX_V2_FRAME_BYTES: usize = 1_048_576;
pub const PROBE_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const V2_CAPABILITIES: &[&str] = &[
    "tasks.v1",
    "events.stream.v1",
    "approvals.v1",
    "cancellation.v1",
    "tools.policy.v1",
];
pub const NOTIFICATION_METHOD_RUNTIME_EVENT: &str = "runtime_event";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    Dev,
    Production,
}

impl Profile {
    pub fn app_identifier(self) -> &'static str {
        match self {
            Self::Dev => "io.windagent.v2.dev",
            Self::Production => "io.windagent.v2",
        }
    }

    pub fn credential_namespace(self) -> &'static str {
        match self {
            Self::Dev => "WindAgentV2.Dev",
            Self::Production => "WindAgentV2.Prod",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ProbeStatus {
    Starting,
    Ready,
    Degraded,
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    ProbeMissing,
    ProbeSpawnFailed,
    ProbeTimeout,
    ProbeDisconnected,
    InvalidResponse,
    VersionMismatch,
    BridgeUnavailable,
    PolicyDenied,
    ApprovalRequired,
    PathOutOfScope,
    SecretRedacted,
    BudgetExceeded,
    CleanupTimeout,
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ProbeMissing => "PROBE_MISSING",
            Self::ProbeSpawnFailed => "PROBE_SPAWN_FAILED",
            Self::ProbeTimeout => "PROBE_TIMEOUT",
            Self::ProbeDisconnected => "PROBE_DISCONNECTED",
            Self::InvalidResponse => "INVALID_RESPONSE",
            Self::VersionMismatch => "VERSION_MISMATCH",
            Self::BridgeUnavailable => "BRIDGE_UNAVAILABLE",
            Self::PolicyDenied => "POLICY_DENIED",
            Self::ApprovalRequired => "APPROVAL_REQUIRED",
            Self::PathOutOfScope => "PATH_OUT_OF_SCOPE",
            Self::SecretRedacted => "SECRET_REDACTED",
            Self::BudgetExceeded => "BUDGET_EXCEEDED",
            Self::CleanupTimeout => "CLEANUP_TIMEOUT",
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub contract_version: u16,
    pub version: &'static str,
    pub build: &'static str,
    pub profile: Profile,
    pub bridge: ProbeStatus,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Health {
    pub contract_version: u16,
    pub status: ProbeStatus,
    pub probe_version: Option<String>,
    pub handshake_ms: Option<u64>,
    pub error_code: Option<ErrorCode>,
    pub correlation_id: Option<String>,
}

impl Health {
    pub fn status(status: ProbeStatus) -> Self {
        Self {
            contract_version: PROTOCOL_VERSION,
            status,
            probe_version: None,
            handshake_ms: None,
            error_code: None,
            correlation_id: None,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub jsonrpc: String,
    pub id: u64,
    pub method: Method,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    Handshake,
    Health,
    Shutdown,
    StartTask,
    CancelTask,
    SubmitApproval,
    GetTaskSnapshot,
    ListTasks,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Response<T> {
    pub jsonrpc: String,
    pub id: u64,
    pub result: T,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RpcError {
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ErrorResponse {
    pub jsonrpc: String,
    pub id: u64,
    pub error: RpcError,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Notification {
    pub jsonrpc: String,
    pub method: String,
    pub params: RuntimeEvent,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WireMessage {
    Response(ResponseValue),
    Error(ErrorResponse),
    Notification(Notification),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResponseValue {
    pub jsonrpc: String,
    pub id: u64,
    pub result: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HandshakeParams {
    pub supported_versions: Vec<u16>,
    pub capabilities: Vec<String>,
    pub max_frame_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Handshake {
    pub protocol_version: u16,
    pub probe_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub negotiated_max_frame_bytes: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovered_interrupted_tasks: Option<usize>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProbeHealth {
    pub status: ProbeStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskState {
    Queued,
    Running,
    CancelRequested,
    CancelAcknowledged,
    Cancelled,
    FailedCleanup,
    Completed,
    Failed,
    Interrupted,
}

impl TaskState {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Cancelled
                | Self::FailedCleanup
                | Self::Completed
                | Self::Failed
                | Self::Interrupted
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CancelState {
    CancelRequested,
    CancelAcknowledged,
    Cancelled,
    FailedCleanup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    AllowOnce,
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskTier {
    ReadScoped,
    WriteScoped,
    Process,
    External,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StartTaskRequest {
    pub session_id: String,
    pub goal_prompt: String,
    pub workspace_id: String,
    pub client_request_id: String,
}

impl StartTaskRequest {
    pub fn validate(&self) -> Result<(), ErrorCode> {
        let valid_id = |value: &str| {
            let trimmed = value.trim();
            !trimmed.is_empty() && trimmed.len() <= 128 && !trimmed.contains('\0')
        };
        let prompt = self.goal_prompt.trim();
        if !valid_id(&self.session_id)
            || !valid_id(&self.workspace_id)
            || !valid_id(&self.client_request_id)
            || prompt.is_empty()
            || self.goal_prompt.len() > 16_384
            || self.goal_prompt.contains('\0')
        {
            Err(ErrorCode::InvalidResponse)
        } else {
            Ok(())
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TaskHandle {
    pub task_id: String,
    pub session_id: String,
    pub state: TaskState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CancelTaskRequest {
    pub task_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CancelAck {
    pub task_id: String,
    pub state: TaskState,
    pub idempotent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubmitApprovalRequest {
    pub approval_id: String,
    pub decision: ApprovalDecision,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubmitApprovalResult {
    pub approval_id: String,
    pub task_id: String,
    pub decision: ApprovalDecision,
    pub accepted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GetTaskSnapshotRequest {
    pub task_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TaskSnapshot {
    pub task_id: String,
    pub session_id: String,
    pub workspace_id: String,
    pub goal_prompt: String,
    pub state: TaskState,
    pub seq_no: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<ErrorCode>,
    pub output_preview: String,
    pub updated_utc: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TokenUsage {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub total_tokens: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "eventType", rename_all = "snake_case", deny_unknown_fields)]
pub enum RuntimeEvent {
    #[serde(rename_all = "camelCase")]
    TaskStateChanged {
        event_id: String,
        schema_version: u16,
        task_id: String,
        session_id: String,
        seq_no: u64,
        prev_state: TaskState,
        next_state: TaskState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error_code: Option<ErrorCode>,
        timestamp_utc: String,
    },
    #[serde(rename_all = "camelCase")]
    TaskCancelAcknowledged {
        event_id: String,
        task_id: String,
        cancel_state: CancelState,
        cleanup_ms: u64,
    },
    #[serde(rename_all = "camelCase")]
    ApprovalRequested {
        approval_id: String,
        task_id: String,
        tool_id: String,
        risk_tier: RiskTier,
        target_summary: String,
        scope_paths: Vec<String>,
        expires_ms: u64,
    },
    #[serde(rename_all = "camelCase")]
    ModelStreamChunk {
        task_id: String,
        turn_id: String,
        chunk_index: u32,
        delta_text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<TokenUsage>,
        is_final: bool,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_v1_and_v2_round_trip_and_deny_unknown_fields() {
        let v1_json = serde_json::to_string(&Handshake {
            protocol_version: PROTOCOL_VERSION,
            probe_version: "0.1.0".into(),
            capabilities: None,
            negotiated_max_frame_bytes: None,
            recovered_interrupted_tasks: None,
        })
        .unwrap();
        assert!(!v1_json.contains("capabilities"));

        let v2: Handshake = serde_json::from_str(
            r#"{"protocol_version":2,"probe_version":"0.1.0","capabilities":["tasks.v1"],"negotiated_max_frame_bytes":1048576,"recovered_interrupted_tasks":1}"#,
        )
        .unwrap();
        assert_eq!(v2.protocol_version, 2);
        assert_eq!(v2.recovered_interrupted_tasks, Some(1));

        let unknown_req = serde_json::from_str::<Request>(
            r#"{"jsonrpc":"2.0","id":1,"method":"health","extra":1}"#,
        );
        assert!(unknown_req.is_err());

        let unknown_params = serde_json::from_str::<HandshakeParams>(
            r#"{"supportedVersions":[1,2],"capabilities":[],"maxFrameBytes":4096,"bogus":true}"#,
        );
        assert!(unknown_params.is_err());
    }

    #[test]
    fn runtime_events_and_wire_messages_enforce_strict_schema() {
        let notif = Notification {
            jsonrpc: JSON_RPC.into(),
            method: NOTIFICATION_METHOD_RUNTIME_EVENT.into(),
            params: RuntimeEvent::TaskStateChanged {
                event_id: "evt-1".into(),
                schema_version: 1,
                task_id: "task-1".into(),
                session_id: "sess-1".into(),
                seq_no: 2,
                prev_state: TaskState::Queued,
                next_state: TaskState::Running,
                error_code: None,
                timestamp_utc: "2026-12-07T00:00:00Z".into(),
            },
        };
        let encoded = serde_json::to_string(&notif).unwrap();
        assert!(encoded.contains(r#""eventType":"task_state_changed""#));
        assert!(encoded.contains(r#""seqNo":2"#));
        assert!(!encoded.contains(r#""id""#));

        let decoded: WireMessage = serde_json::from_str(&encoded).unwrap();
        assert!(matches!(decoded, WireMessage::Notification(_)));

        let bad_event = serde_json::from_str::<WireMessage>(
            r#"{"jsonrpc":"2.0","method":"runtime_event","params":{"eventType":"model_stream_chunk","taskId":"t","turnId":"u","chunkIndex":0,"deltaText":"hi","isFinal":true,"extra":1}}"#,
        );
        assert!(bad_event.is_err());
    }
}
