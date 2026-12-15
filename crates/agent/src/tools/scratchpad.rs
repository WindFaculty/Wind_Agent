//! `scratchpad_write`: the model's persistent working notes (M4 P1.4,
//! A1 §3.8).
//!
//! Full-replacement semantics, persisted as an ordinary tool call: the
//! latest call's arguments are the state (the `pinned_checklist` pattern in
//! `context/mod.rs`), so no new store. Rendering happens only in the pinned
//! tail (P1.2); [`latest_scratchpad`] is the derivation it consumes.

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use windagent_protocol::v3::ToolKind;

use crate::session::Item;
use crate::tools::{DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, params_schema};

/// Maximum scratchpad length in chars (not bytes).
pub const MAX_SCRATCHPAD_CHARS: usize = 2000;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScratchpadWriteParams {
    /// The complete replacement notes (max 2,000 chars; empty clears them).
    pub text: String,
}

pub struct ScratchpadWrite;

impl Tool for ScratchpadWrite {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "scratchpad_write".to_string(),
            description: "Replace your persistent working notes (max 2,000 chars): the hypothesis you are testing, exact error strings, dead ends, and the next step. They are pinned in every request and survive masking and compaction. Keep them current. Send the full replacement every time; empty text clears the notes.".to_string(),
            parameters: params_schema::<ScratchpadWriteParams>(),
            kind: ToolKind::Other,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn execute<'a>(&'a self, _ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: ScratchpadWriteParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => {
                    return ToolOutcome::error(format!("Invalid parameters: {error}"))
                        .without_untrusted();
                }
            };
            outcome_for(&params.text)
        })
    }
}

/// Validates the replacement text and builds the confirmation. The notes
/// themselves live only in the persisted tool-call arguments; nothing else
/// is stored here.
fn outcome_for(text: &str) -> ToolOutcome {
    let count = text.chars().count();
    if count > MAX_SCRATCHPAD_CHARS {
        return ToolOutcome::error(format!(
            "scratchpad_write text is {count} chars; the maximum is {MAX_SCRATCHPAD_CHARS} \
             chars. Shorten the notes and call scratchpad_write again with the \
             full replacement text."
        ))
        .without_untrusted();
    }
    ToolOutcome::ok(format!(
        "Scratchpad saved ({count} chars). It fully replaces the previous scratchpad."
    ))
    .without_untrusted()
}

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

#[cfg(test)]
mod tests {
    use serde_json::json;
    use windagent_protocol::v3::{ItemId, ToolCallId, TurnId};

    use super::*;
    use crate::session::item::PersistedToolCall;

    fn call_item(seq: u64, tool: &str, arguments: String) -> (u64, Item) {
        (
            seq,
            Item::AssistantMessage {
                item_id: ItemId::new(format!("item-{seq}")),
                turn_id: TurnId::new("turn-1".to_string()),
                text: String::new(),
                reasoning: None,
                tool_calls: vec![PersistedToolCall {
                    tool_call_id: ToolCallId::from(format!("call-{seq}")),
                    tool: tool.to_string(),
                    arguments,
                }],
            },
        )
    }

    #[test]
    fn latest_call_wins() {
        let items = vec![
            call_item(
                1,
                "scratchpad_write",
                json!({"text": "first hypothesis"}).to_string(),
            ),
            call_item(2, "read_file", "{}".to_string()),
            call_item(
                3,
                "scratchpad_write",
                json!({"text": "second hypothesis"}).to_string(),
            ),
        ];
        assert_eq!(
            latest_scratchpad(&items).as_deref(),
            Some("second hypothesis")
        );
        assert_eq!(latest_scratchpad(&[]), None);
    }

    #[test]
    fn caps_at_2000_chars() {
        assert!(!outcome_for(&"x".repeat(2000)).is_error);
        // The cap counts chars, not bytes.
        assert!(!outcome_for(&"é".repeat(2000)).is_error);
        let over = outcome_for(&"x".repeat(2001));
        assert!(over.is_error, "{}", over.text);
        assert!(over.text.contains("2000"), "{}", over.text);
        assert!(over.text.contains("scratchpad_write"), "{}", over.text);
    }
}
