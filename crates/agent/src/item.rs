//! Session items and session/turn/call id helpers: the durable model-context
//! history (DES-G3-030 step 8).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use windagent_gateway_api::SearchCitation;
use windagent_session_api::ContentBlock;
use windagent_types::{CallId, ContentRef, ItemId, RequestId, SessionId, ToolCallId, TurnId};

pub const KIND_USER_MESSAGE: &str = "user_message";
pub const KIND_SYSTEM_NOTE: &str = "system_note";
pub const KIND_AGENT_MESSAGE: &str = "agent_message";
pub const KIND_AGENT_REASONING: &str = "agent_reasoning";
pub const KIND_TOOL_RESULT: &str = "tool_result";
pub const KIND_NOTE: &str = "note";
pub const KIND_ERROR: &str = "error";
pub const KIND_COMPACTION: &str = "compaction";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasoningData {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

/// One tool call as the model asked for it, kept on the assistant item so a
/// later request can repeat it verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedToolCall {
    pub tool_call_id: ToolCallId,
    pub tool: String,
    pub arguments: String,
}

/// One durable item. Sequence numbers are event-log sequence numbers and live
/// next to the item in the session, not inside it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Item {
    UserMessage {
        item_id: ItemId,
        turn_id: TurnId,
        content: Vec<ContentBlock>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        system: bool,
    },
    AssistantMessage {
        item_id: ItemId,
        turn_id: TurnId,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reasoning: Option<ReasoningData>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tool_calls: Vec<PersistedToolCall>,
    },
    ToolResult {
        item_id: ItemId,
        turn_id: TurnId,
        tool_call_id: ToolCallId,
        tool: String,
        /// Content already wrapped in an untrusted block or a policy message.
        text: String,
        is_error: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content_ref: Option<ContentRef>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        citations: Option<Vec<SearchCitation>>,
    },
    /// System note in the conversation, e.g. the resume warning.
    Note {
        item_id: ItemId,
        turn_id: TurnId,
        text: String,
    },
    Error {
        item_id: ItemId,
        turn_id: TurnId,
        message: String,
    },
    Compaction {
        item_id: ItemId,
        turn_id: TurnId,
        summary: String,
        covers_until_seq: u64,
        tokens_before: u64,
        tokens_after: u64,
    },
}

impl Item {
    #[must_use]
    pub fn item_id(&self) -> &ItemId {
        match self {
            Self::UserMessage { item_id, .. }
            | Self::AssistantMessage { item_id, .. }
            | Self::ToolResult { item_id, .. }
            | Self::Note { item_id, .. }
            | Self::Error { item_id, .. }
            | Self::Compaction { item_id, .. } => item_id,
        }
    }

    #[must_use]
    pub fn turn_id(&self) -> &TurnId {
        match self {
            Self::UserMessage { turn_id, .. }
            | Self::AssistantMessage { turn_id, .. }
            | Self::ToolResult { turn_id, .. }
            | Self::Note { turn_id, .. }
            | Self::Error { turn_id, .. }
            | Self::Compaction { turn_id, .. } => turn_id,
        }
    }

    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::UserMessage { system: true, .. } => KIND_SYSTEM_NOTE,
            Self::UserMessage { system: false, .. } => KIND_USER_MESSAGE,
            Self::AssistantMessage { .. } => KIND_AGENT_MESSAGE,
            Self::ToolResult { .. } => KIND_TOOL_RESULT,
            Self::Note { .. } => KIND_NOTE,
            Self::Error { .. } => KIND_ERROR,
            Self::Compaction { .. } => KIND_COMPACTION,
        }
    }

    /// Short preview for the `item_completed` event and the index.
    #[must_use]
    pub fn text_preview(&self) -> String {
        let text = match self {
            Self::UserMessage { content, .. } => user_preview(content),
            Self::AssistantMessage { text, .. } => text.clone(),
            Self::ToolResult { text, .. } => text.clone(),
            Self::Note { text, .. } => text.clone(),
            Self::Error { message, .. } => message.clone(),
            Self::Compaction { summary, .. } => summary.clone(),
        };
        truncate_chars(&text, 400)
    }

    /// Bytes this item contributes to the model context, used by the token
    /// estimate before the next provider call.
    #[must_use]
    pub fn context_bytes(&self) -> u64 {
        let bytes = match self {
            Self::UserMessage { content, .. } => content_bytes(content),
            Self::AssistantMessage {
                text,
                reasoning,
                tool_calls,
                ..
            } => {
                text.len()
                    + reasoning
                        .as_ref()
                        .map(|value| value.text.len())
                        .unwrap_or(0)
                    + tool_calls
                        .iter()
                        .map(|call| call.tool.len() + call.arguments.len())
                        .sum::<usize>()
            }
            Self::ToolResult { text, .. } => text.len(),
            Self::Note { text, .. } => text.len(),
            Self::Error { message, .. } => message.len(),
            Self::Compaction { summary, .. } => summary.len(),
        };
        u64::try_from(bytes).unwrap_or(u64::MAX)
    }

    #[must_use]
    pub fn to_value(&self) -> Option<serde_json::Value> {
        serde_json::to_value(self).ok()
    }

    #[must_use]
    pub fn from_value(value: &serde_json::Value) -> Option<Self> {
        serde_json::from_value(value.clone()).ok()
    }

    /// Text sent to the user for a model error item.
    #[must_use]
    pub fn error_item(item_id: ItemId, turn_id: TurnId, message: impl Into<String>) -> Self {
        Self::Error {
            item_id,
            turn_id,
            message: message.into(),
        }
    }
}

fn user_preview(content: &[ContentBlock]) -> String {
    match content.first() {
        Some(ContentBlock::Text { text }) => text.clone(),
        Some(ContentBlock::File { path, .. }) => format!("[tệp] {path}"),
        None => String::new(),
    }
}

fn content_bytes(content: &[ContentBlock]) -> usize {
    content
        .iter()
        .map(|block| match block {
            ContentBlock::Text { text } => text.len(),
            ContentBlock::File { path, .. } => path.len(),
        })
        .sum()
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

pub(crate) fn new_session_id() -> SessionId {
    SessionId::new(uuid::Uuid::new_v4().to_string())
}

pub(crate) fn new_item_id() -> ItemId {
    ItemId::new(uuid::Uuid::new_v4().to_string())
}

pub(crate) fn new_turn_id() -> TurnId {
    TurnId::new(uuid::Uuid::new_v4().to_string())
}

pub(crate) fn new_request_id() -> RequestId {
    RequestId::new(uuid::Uuid::new_v4().to_string())
}

pub fn new_call_id() -> CallId {
    CallId::new(uuid::Uuid::new_v4().to_string())
}

/// Maximum scratchpad length in chars (not bytes).
pub const MAX_SCRATCHPAD_CHARS: usize = 2000;

/// Latest `scratchpad_write` text from persisted items, parsed from its
/// call arguments like `pinned_checklist`. `None` (section omitted) when
/// there is no such call or its arguments do not parse. The 2,000-char cap
/// is re-applied on read: a rejected over-cap call is still persisted as the
/// latest call, and the pinned render must never exceed the cap.
#[must_use]
pub fn latest_scratchpad(items: &[(u64, Item)]) -> Option<String> {
    let call = items.iter().rev().find_map(|(_, item)| {
        let Item::AssistantMessage { tool_calls, .. } = item else {
            return None;
        };
        tool_calls
            .iter()
            .rev()
            .find(|call| call.tool == "scratchpad_write")
    })?;
    let args: Value = serde_json::from_str(&call.arguments).ok()?;
    let text = args.get("text")?.as_str()?;
    Some(text.chars().take(MAX_SCRATCHPAD_CHARS).collect())
}

/// Đường dẫn đã đọc/đã sửa suy từ các tool call đã lưu, làm marker
/// `[R]`/`[E]` cho repo map (M4 P1.3). Chuẩn hoá `/` và bỏ `./`; thứ tự
/// theo lần xuất hiện đầu, không trùng.
pub fn repo_map_marker_paths(items: &[(u64, Item)]) -> (Vec<String>, Vec<String>) {
    fn push_path(target: &mut Vec<String>, raw: &str) {
        let path = raw.trim().trim_start_matches("./").replace('\\', "/");
        if !path.is_empty() && path != "." && !target.iter().any(|seen| seen == &path) {
            target.push(path);
        }
    }
    let mut read = Vec::new();
    let mut edited = Vec::new();
    for (_, item) in items {
        let Item::AssistantMessage { tool_calls, .. } = item else {
            continue;
        };
        for call in tool_calls {
            let Ok(args) = serde_json::from_str::<serde_json::Value>(&call.arguments) else {
                continue;
            };
            match call.tool.as_str() {
                "read_file" => {
                    if let Some(path) = args.get("path").and_then(serde_json::Value::as_str) {
                        push_path(&mut read, path);
                    }
                }
                "read_many" => {
                    if let Some(paths) = args.get("paths").and_then(serde_json::Value::as_array) {
                        for path in paths.iter().filter_map(serde_json::Value::as_str) {
                            push_path(&mut read, path);
                        }
                    }
                }
                "edit" | "write_file" => {
                    if let Some(path) = args.get("path").and_then(serde_json::Value::as_str) {
                        push_path(&mut edited, path);
                    }
                }
                "apply_patch" => {
                    if let Some(patch) = args.get("patch").and_then(serde_json::Value::as_str) {
                        for line in patch.lines() {
                            for header in
                                ["*** Add File: ", "*** Update File: ", "*** Delete File: "]
                            {
                                if let Some(rest) = line.strip_prefix(header) {
                                    push_path(&mut edited, rest.trim());
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    (read, edited)
}
