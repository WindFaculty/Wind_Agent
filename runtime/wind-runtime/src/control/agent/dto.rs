//! Wire DTOs for the desktop agent surface (camelCase:
//! `apps/desktop-app/src/shared/types/agent.ts`).

use serde::{Deserialize, Serialize};
use serde_json::Value;

// ---------------------------------------------------------------------------
// Wire DTOs (camelCase: `apps/desktop-app/src/shared/types/agent.ts`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenTotalsView {
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
    pub total: Option<u64>,
    pub cost_usd: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatAttachmentView {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub size_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum MessagePartView {
    Text {
        text: String,
    },
    Thinking {
        text: String,
    },
    ToolCall {
        call_id: String,
        tool: String,
        summary: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        risk: Option<String>,
    },
    ToolResult {
        call_id: String,
        tool: String,
        ok: bool,
        summary: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
    },
    Approval {
        approval_id: String,
        tool: String,
        reason: String,
        state: String,
    },
    Subagent {
        subagent_id: String,
        name: String,
        role: String,
        state: String,
    },
    Error {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentMessageView {
    pub id: String,
    pub session_id: String,
    pub role: String,
    pub at: i64,
    pub phase: String,
    pub parts: Vec<MessagePartView>,
    pub model: Option<String>,
    pub tokens: Option<TokenTotalsView>,
    pub attachments: Vec<ChatAttachmentView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageInfoView {
    pub total: u64,
    pub has_more: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentMessagePageView {
    pub messages: Vec<AgentMessageView>,
    pub page: PageInfoView,
    pub oldest_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionSummaryView {
    pub id: String,
    pub title: String,
    pub model: Option<String>,
    pub runtime_state: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub turn_count: u64,
    pub tokens: TokenTotalsView,
    pub active_subagents: u64,
    pub last_message_preview: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionDetailView {
    #[serde(flatten)]
    pub summary: AgentSessionSummaryView,
    pub workspace_root: Option<String>,
    pub parent_task_id: Option<String>,
    pub elapsed_ms: Option<i64>,
    pub cancellable: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubAgentNodeView {
    pub id: String,
    pub session_id: String,
    pub parent_id: Option<String>,
    pub name: String,
    pub role: String,
    pub model: Option<String>,
    pub state: String,
    pub task: String,
    pub tokens: TokenTotalsView,
    pub current_tool: Option<String>,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub children: Vec<SubAgentNodeView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubAgentDetailView {
    #[serde(flatten)]
    pub node: SubAgentNodeView,
    pub messages: Vec<AgentMessageView>,
    pub logs: Vec<LogEntryView>,
    pub tools: Vec<ToolInvocationView>,
    pub todos: Vec<TodoItemView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TodoItemView {
    pub id: String,
    pub session_id: String,
    pub text: String,
    pub status: String,
    pub created_by: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolInvocationView {
    pub id: String,
    pub session_id: String,
    pub subagent_id: Option<String>,
    pub tool: String,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub ok: Option<bool>,
    pub summary: String,
    pub risk: Option<String>,
    pub approved_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEntryView {
    pub seq: u64,
    pub session_id: String,
    pub at: i64,
    pub level: String,
    pub source: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsageBreakdownView {
    pub model: String,
    pub totals: TokenTotalsView,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolUsageBreakdownView {
    pub tool: String,
    pub calls: u64,
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentUsageView {
    pub session_id: String,
    pub totals: TokenTotalsView,
    pub by_model: Vec<ModelUsageBreakdownView>,
    pub by_tool: Vec<ToolUsageBreakdownView>,
    pub requests: Option<u64>,
    pub failures: Option<u64>,
    pub started_at: i64,
    pub last_turn_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopEventView {
    pub name: String,
    pub seq: u64,
    pub at: i64,
    pub payload: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SentTurnView {
    pub turn_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelledView {
    pub cancelled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeletedView {
    pub deleted: bool,
}
