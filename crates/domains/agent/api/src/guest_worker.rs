//! Worker điều phối chạy trong máy ảo: host gắn nhiệm vụ cho phiên guest, còn
//! guest nhờ host làm các việc chỉ host quyết định được (hỏi, ghi chú, báo xong).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use windagent_types::{OrchDispatchId, OrchRunId, OrchTaskId, SafeU64, ToolCallId, TurnId};

pub const METHOD_WORKER_BIND: &str = "worker/bind";
pub const METHOD_HOST_REPLY: &str = "host/reply";
pub const NOTIFY_HOST_CALL: &str = "host/call";

/// Tham số `worker/bind`. Gọi lại sau mỗi lần tiến trình guest khởi động.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestWorkerBindParams {
    pub run_id: OrchRunId,
    pub task_id: OrchTaskId,
    pub task_title: String,
    pub dispatch_id: OrchDispatchId,
    pub depth: u32,
    /// Loại worker (`code`, `web`, ...), quyết định bộ công cụ.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub stream_retries: u32,
    pub step_limit: SafeU64,
    pub token_limit: SafeU64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestWorkerBindResult {}

/// Việc guest nhờ host; nội dung là tham số của công cụ `orch_*` tương ứng.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "tool", content = "params", rename_all = "snake_case")]
pub enum GuestHostRequest {
    Ask(Value),
    Note(Value),
    Done(Value),
}

/// Thông báo `host/call`. Host trả lời bằng `host/reply` cùng `call_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestHostCall {
    pub call_id: String,
    pub turn_id: TurnId,
    pub tool_call_id: ToolCallId,
    pub request: GuestHostRequest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GuestHostOutcome {
    Ok(Value),
    Error(String),
}

/// Tham số `host/reply`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestHostReplyParams {
    pub call_id: String,
    pub outcome: GuestHostOutcome,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuestHostReplyResult {}
