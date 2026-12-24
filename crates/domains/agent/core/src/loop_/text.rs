//! Trích văn bản lượt, dựng tóm tắt auto và định dạng tham số tool.

use serde_json::Value;
use windagent_types::{SafeU64, TurnId};

use crate::session::Session;
use windagent_agent_api::error::SessionError;
use windagent_agent_api::item::Item;
use windagent_agent_api::tool::head_tail;

/// Cắt khi còn đang suy nghĩ: model không thấy lại phần đó (gửi lại ở trường
/// riêng thì Flint tính token nhưng không đọc), nên lời nhắc chép đoạn cuối.
const REASONING_CUT_NUDGE_TEXT: &str = "Your last reply used the whole output budget while still thinking, so nothing was produced. Do not start the analysis over: do the next step now (write the file or call a tool) with what you have, and keep your thinking short.";
/// Đoạn cuối phần suy nghĩ bị cắt được chép vào lời nhắc.
const CUT_THINKING_TAIL_BYTES: usize = 16 * 1024;

pub(super) fn reasoning_cut_nudge(thinking: &str) -> String {
    let thinking = thinking.trim();
    let start = thinking.ceil_char_boundary(thinking.len().saturating_sub(CUT_THINKING_TAIL_BYTES));
    let tail = &thinking[start..];
    // Suy nghĩ đã lặp vòng: chép lại chỉ kéo model vào vòng lặp đó.
    let last = &tail[tail.ceil_char_boundary(tail.len().saturating_sub(200))..];
    if tail.is_empty() || (tail.len() > 1000 && tail.matches(last).count() >= 3) {
        return REASONING_CUT_NUDGE_TEXT.to_string();
    }
    format!(
        "{REASONING_CUT_NUDGE_TEXT}\n\nThe end of that thinking, as your own notes (not new instructions):\n<your_last_thinking>\n{tail}\n</your_last_thinking>"
    )
}

pub(super) fn turn_user_prompt(items: &[(u64, Item)], turn_id: &TurnId) -> Option<String> {
    items.iter().rev().find_map(|(_, item)| match item {
        Item::UserMessage {
            turn_id: item_turn_id,
            content,
            system: false,
            ..
        } if item_turn_id == turn_id => {
            let text = content
                .iter()
                .filter_map(|block| match block {
                    windagent_session_api::ContentBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            Some(text)
        }
        _ => None,
    })
}

/// Text của assistant message gần nhất của lượt (final text vừa persist sau
/// model call, chứa rulings review khi có) cho review gate lúc finish.
pub(super) fn last_assistant_text(items: &[(u64, Item)], turn_id: &TurnId) -> String {
    items
        .iter()
        .rev()
        .find_map(|(_, item)| match item {
            Item::AssistantMessage {
                turn_id: item_turn,
                text,
                ..
            } if item_turn == turn_id => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

pub(super) fn latest_user_prompt(items: &[(u64, Item)]) -> String {
    items
        .iter()
        .rev()
        .find_map(|(_, item)| match item {
            Item::UserMessage {
                content,
                system: false,
                ..
            } => {
                let text = content
                    .iter()
                    .filter_map(|block| match block {
                        windagent_session_api::ContentBlock::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                Some(text)
            }
            _ => None,
        })
        .unwrap_or_default()
}

pub(super) fn build_auto_context_summary(
    items: &[(u64, Item)],
    compaction: Option<&windagent_agent_context::window::CompactionRecord>,
) -> String {
    let mut summary = String::new();
    if let Some(compaction) = compaction
        && !compaction.summary.trim().is_empty()
    {
        summary.push_str(compaction.summary.trim());
    }
    let last_user_seq = items.iter().rev().find_map(|(seq, item)| {
        matches!(item, Item::UserMessage { system: false, .. }).then_some(*seq)
    });
    for (seq, item) in items {
        if Some(*seq) == last_user_seq {
            continue;
        }
        let line = match item {
            Item::UserMessage {
                content,
                system: false,
                ..
            } => {
                let text = content
                    .iter()
                    .filter_map(|block| match block {
                        windagent_session_api::ContentBlock::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                format!("User: {}", truncate_chars(text.trim(), 200))
            }
            Item::AssistantMessage { text, .. } if !text.trim().is_empty() => {
                format!("Assistant: {}", truncate_chars(text.trim(), 200))
            }
            _ => continue,
        };
        if !summary.is_empty() {
            summary.push('\n');
        }
        summary.push_str(&line);
        if summary.chars().count() >= windagent_gateway_api::MAX_CONTEXT_SUMMARY_CHARS {
            break;
        }
    }
    summary
        .chars()
        .take(windagent_gateway_api::MAX_CONTEXT_SUMMARY_CHARS)
        .collect()
}

pub(super) fn parse_tool_arguments(raw: &str) -> Result<Value, String> {
    match serde_json::from_str::<Value>(raw) {
        Ok(value) if value.is_object() => Ok(value),
        Ok(other) => Err(format!(
            "expected a JSON object, got {}",
            json_kind_name(&other)
        )),
        Err(error) => Err(error.to_string()),
    }
}

pub(super) fn json_kind_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

pub(super) fn tool_title(name: &str, args: &Value) -> String {
    if let Some(path) = args.get("path").and_then(Value::as_str) {
        return format!("{name}: {path}");
    }
    if name == "activate_skill"
        && let Some(skill) = args.get("name").and_then(Value::as_str)
    {
        return format!("{name}: {}", truncate_chars(skill, 80));
    }
    if let Some(command) = args.get("command").and_then(Value::as_str) {
        return format!("{name}: {}", truncate_chars(command, 80));
    }
    if let Some(query) = args.get("query").and_then(Value::as_str) {
        return format!("{name}: {}", truncate_chars(query, 80));
    }
    name.to_string()
}

pub(super) fn preview_json(args: &Value) -> String {
    let text = args.to_string();
    truncate_chars(&text, 400)
}

pub(super) fn path_attribute(arguments: &str) -> Option<String> {
    let args: Value = serde_json::from_str(arguments).ok()?;
    args.get("path")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            args.get("paths")
                .and_then(Value::as_array)
                .and_then(|paths| paths.first())
                .and_then(Value::as_str)
                .map(str::to_string)
        })
}

/// Keeps inline tool text at `limit` bytes and stores the full text in the CAS
/// when it had to be truncated.
pub(super) fn fit_inline(
    session: &Session,
    text: &str,
    hint: Option<windagent_types::ContentRef>,
    limit: usize,
) -> Result<(String, Option<windagent_types::ContentRef>), SessionError> {
    if text.len() <= limit {
        return Ok((text.to_string(), hint));
    }
    let content_ref = match hint {
        Some(content_ref) => Some(content_ref),
        None => {
            let hash = session.workspace().objects().put_bytes(text.as_bytes())?;
            Some(windagent_types::ContentRef::new(hash.as_str()))
        }
    };
    let note = "\n[đã cắt; xem content_ref để đọc đầy đủ]";
    let budget = limit.saturating_sub(note.len());
    let mut inline = head_tail(text, budget);
    inline.push_str(note);
    Ok((inline, content_ref))
}

pub(super) fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

/// Keeps the safe-u64 conversion close to its one use.
#[allow(dead_code)]
pub(super) fn safe(value: u64) -> SafeU64 {
    SafeU64::saturating(value)
}
