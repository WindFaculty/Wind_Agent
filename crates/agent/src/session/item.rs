//! Session items: the durable model-context history (DES-G3-030 step 8).

use serde::{Deserialize, Serialize};
use windagent_protocol::v3::{
    ContentBlock, ContentRef, ItemId, SearchCitation, ToolCallId, TurnId,
};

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

    /// Bytes this item contributes to the model context with `File` blocks
    /// counted at their rendered content size (M4 P1.2): a file attachment
    /// renders the whole file (or range) into the request, so counting only
    /// the path understates the request and delays compaction. Falls back to
    /// the path length when the file cannot be read.
    #[must_use]
    pub fn context_bytes_with_workspace(
        &self,
        workspace: &windagent_workspace::registry::Workspace,
    ) -> u64 {
        let Self::UserMessage { content, .. } = self else {
            return self.context_bytes();
        };
        let rendered: usize = content
            .iter()
            .map(|block| match block {
                ContentBlock::Text { text } => text.len(),
                ContentBlock::File { path, range } => rendered_file_bytes(workspace, path, *range),
            })
            .sum();
        u64::try_from(rendered).unwrap_or(u64::MAX)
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

/// Rendered size of one `File` block: the text `render_file` in `context`
/// would emit (content plus the `<untrusted>` wrapper), or a path-sized
/// placeholder for binary/unreadable files.
fn rendered_file_bytes(
    workspace: &windagent_workspace::registry::Workspace,
    path: &str,
    range: Option<windagent_protocol::v3::LineRange>,
) -> usize {
    use windagent_workspace::paths;
    use windagent_workspace::read::{ReadResult, read_text, read_text_range};
    let resolved = match paths::resolve(workspace, path, None) {
        Ok(resolved) => resolved,
        Err(_) => return path.len() + 64,
    };
    let result = match range {
        Some(range) => read_text_range(
            workspace,
            &resolved,
            Some(range.start_line.get()),
            Some(
                range
                    .end_line
                    .get()
                    .saturating_sub(range.start_line.get())
                    .saturating_add(1),
            ),
        ),
        None => read_text(workspace, &resolved),
    };
    match result {
        Ok(ReadResult::Text(read)) => read.text.len() + 64,
        _ => path.len() + 64,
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
