//! P16.3 semantic history units.
//!
//! History is a sequence of [`ContextUnit`]s, not raw messages. The invariant
//! that matters for compaction:
//!
//! ```text
//! ToolCall + ToolResult = atomic ContextUnit
//! ```
//!
//! A tool exchange is only constructible through [`ToolExchange::pair`], which
//! requires both halves and matching call ids, so no compaction pass can split
//! a call from its result.

use crate::budget::estimate_tokens;
use crate::history::{block_tokens, HistoryMessage};
use serde_json::Value;
use thiserror::Error;
use wind_model::domain::{ChatMessage, ChatRole, ContentBlock};

/// The request half of one tool exchange (P16.3).
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCallUnit {
    /// Provider/canonical call id. May be empty when the provider omitted it.
    pub tool_call_id: String,
    pub tool_name: String,
    pub arguments: Value,
}

/// The response half of one tool exchange (P16.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolResultUnit {
    pub tool_call_id: String,
    pub content: String,
}

/// One complete tool exchange. Fields are private: a call can never exist
/// without its result inside a context unit.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolExchange {
    call: ToolCallUnit,
    result: ToolResultUnit,
}

impl ToolExchange {
    /// Pair a call with its result. The ids must agree when both are present;
    /// an id-less call accepts its result in order.
    pub fn pair(call: ToolCallUnit, result: ToolResultUnit) -> Result<Self, UnitError> {
        let id_matches = call.tool_call_id.is_empty()
            || result.tool_call_id.is_empty()
            || call.tool_call_id == result.tool_call_id;
        if !id_matches {
            return Err(UnitError::MismatchedToolPair {
                call_id: call.tool_call_id.clone(),
                result_id: result.tool_call_id.clone(),
            });
        }
        Ok(Self { call, result })
    }

    pub fn call(&self) -> &ToolCallUnit {
        &self.call
    }

    pub fn result(&self) -> &ToolResultUnit {
        &self.result
    }

    pub(crate) fn token_estimate(&self) -> u64 {
        estimate_tokens(&self.call.tool_name)
            + estimate_tokens(&self.call.arguments.to_string())
            + estimate_tokens(&self.result.content)
    }
}

/// A runtime observation recorded while executing the task (P16.3/P16.6).
/// The tool-economy digest is the legacy rendering of exactly this state.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RuntimeObservation {
    /// File the observation is about, when it is about one.
    pub path: Option<String>,
    /// Short deterministic detail (`read ok`, `edited ok`, `process exited 1`).
    pub detail: String,
    pub succeeded: bool,
    /// True when the observed action changed workspace state.
    pub mutating: bool,
}

/// A deterministic verification outcome (P16.3).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct VerificationObservation {
    pub verification_id: String,
    pub passed: bool,
    pub detail: String,
}

/// P16.3: one semantic unit of conversation context.
#[derive(Debug, Clone, PartialEq)]
pub enum ContextUnit {
    UserTurn {
        blocks: Vec<ContentBlock>,
    },
    AssistantTurn {
        blocks: Vec<ContentBlock>,
    },
    /// Atomic: the call and its result travel together.
    ToolExchange(ToolExchange),
    RuntimeObservation {
        observation: RuntimeObservation,
    },
    VerificationObservation {
        observation: VerificationObservation,
    },
    /// A compacted representation of earlier units (P19).
    Summary {
        text: String,
    },
}

impl ContextUnit {
    pub fn is_tool_exchange(&self) -> bool {
        matches!(self, Self::ToolExchange(_))
    }

    pub fn tool_exchange(&self) -> Option<&ToolExchange> {
        match self {
            Self::ToolExchange(exchange) => Some(exchange),
            _ => None,
        }
    }

    /// Deterministic token estimate of the whole unit. A tool exchange is
    /// accounted as call + result together.
    pub fn token_estimate(&self) -> u64 {
        match self {
            Self::UserTurn { blocks } | Self::AssistantTurn { blocks } => {
                blocks.iter().map(block_tokens).sum()
            }
            Self::ToolExchange(exchange) => exchange.token_estimate(),
            Self::RuntimeObservation { observation } => {
                estimate_tokens(&observation.detail)
                    + observation.path.as_deref().map_or(0, estimate_tokens)
            }
            Self::VerificationObservation { observation } => {
                estimate_tokens(&observation.verification_id) + estimate_tokens(&observation.detail)
            }
            Self::Summary { text } => estimate_tokens(text),
        }
    }

    /// Render the unit back into model messages. A tool exchange always renders
    /// as its call message followed by its result message.
    pub fn to_messages(&self) -> Vec<ChatMessage> {
        match self {
            Self::UserTurn { blocks } => vec![ChatMessage {
                role: ChatRole::User,
                blocks: blocks.clone(),
            }],
            Self::AssistantTurn { blocks } => vec![ChatMessage {
                role: ChatRole::Assistant,
                blocks: blocks.clone(),
            }],
            Self::ToolExchange(exchange) => vec![
                ChatMessage {
                    role: ChatRole::Assistant,
                    blocks: vec![ContentBlock::ToolCall {
                        provider_call_id: if exchange.call.tool_call_id.is_empty() {
                            None
                        } else {
                            Some(exchange.call.tool_call_id.clone())
                        },
                        tool_name: exchange.call.tool_name.clone(),
                        arguments: exchange.call.arguments.clone(),
                    }],
                },
                ChatMessage {
                    role: ChatRole::Tool,
                    blocks: vec![ContentBlock::ToolResult {
                        tool_call_id: exchange.result.tool_call_id.clone(),
                        content: exchange.result.content.clone(),
                    }],
                },
            ],
            Self::RuntimeObservation { observation } => vec![ChatMessage {
                role: ChatRole::User,
                blocks: vec![ContentBlock::Text {
                    text: format!(
                        "[runtime observation] {}{}",
                        observation
                            .path
                            .as_deref()
                            .map(|path| format!("{path}: "))
                            .unwrap_or_default(),
                        observation.detail
                    ),
                }],
            }],
            Self::VerificationObservation { observation } => vec![ChatMessage {
                role: ChatRole::User,
                blocks: vec![ContentBlock::Text {
                    text: format!(
                        "[verification {}] {}",
                        observation.verification_id, observation.detail
                    ),
                }],
            }],
            Self::Summary { text } => vec![ChatMessage {
                role: ChatRole::User,
                blocks: vec![ContentBlock::Text {
                    text: format!("[summary] {text}"),
                }],
            }],
        }
    }
}

/// P16.3: pair durable history messages into semantic units. A tool call
/// without its result and a result without its call are both errors: an atomic
/// exchange is never split.
pub fn units_from_history(messages: &[HistoryMessage]) -> Result<Vec<ContextUnit>, UnitError> {
    let mut units = Vec::new();
    let mut pending: Vec<ToolCallUnit> = Vec::new();

    for message in messages {
        match message.role {
            ChatRole::Tool => collect_tool_results(&message.blocks, &mut pending, &mut units)?,
            ChatRole::Assistant => {
                flush_pending(&pending)?;
                let mut calls = Vec::new();
                let mut rest = Vec::new();
                for block in &message.blocks {
                    match block {
                        ContentBlock::ToolCall {
                            provider_call_id,
                            tool_name,
                            arguments,
                        } => calls.push(ToolCallUnit {
                            tool_call_id: provider_call_id.clone().unwrap_or_default(),
                            tool_name: tool_name.clone(),
                            arguments: arguments.clone(),
                        }),
                        other => rest.push(other.clone()),
                    }
                }
                // `rest` is everything that is not a tool call, and it is what
                // the AssistantTurn unit will carry. Reasoning is discarded at
                // the wire boundary (openrouter_body.rs:122), so a turn whose
                // `rest` is reasoning alone serializes to an assistant message
                // with `content: ""` and no `tool_calls` - which OpenAI-compatible
                // providers reject with "must have non-empty content or tool
                // calls", and because the turn stays in history every later
                // request in the same run fails the same way.
                //
                // Only visible text justifies the unit. The tool call is not lost
                // by dropping this: `pending` carries it and the following tool
                // message pairs it into a ToolExchange, which renders as its own
                // assistant message. Measured on cohere/north-mini-code:free, where
                // this empty message was the only defect in the request body and
                // cost the trial every model call in the turn.
                let visible = rest.iter().any(|block| {
                    matches!(block, ContentBlock::Text { text } if !text.is_empty())
                });
                if visible {
                    units.push(ContextUnit::AssistantTurn { blocks: rest });
                }
                pending = calls;
            }
            ChatRole::User => {
                flush_pending(&pending)?;
                if !message.blocks.is_empty() {
                    units.push(ContextUnit::UserTurn {
                        blocks: message.blocks.clone(),
                    });
                }
            }
            // Instructions own the single system message; persisted history
            // never carries one, so a system row is ignored rather than
            // promoted into the conversation.
            ChatRole::System => {}
        }
    }
    flush_pending(&pending)?;
    Ok(units)
}

/// Units that survived a window cut, and what the cut cost.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowedUnits {
    pub units: Vec<ContextUnit>,
    /// Tool results dropped because the window opened after their call.
    pub orphaned_results: u64,
}

/// P1.2: pair a message window that may have been cut through an exchange.
///
/// [`units_from_history`] is strict on purpose: a tool result whose call is
/// missing is corrupt history and it refuses. That is right for a whole
/// session and wrong for a *window*, because a window is expected to land in
/// the middle of a long exchange. The assistant message that carried the call
/// is older than the first row; its result is not corrupt, it is headless.
///
/// So the leading tool messages are dropped, counted rather than silently
/// swallowed, and the interior still goes through the strict pairing: a hole
/// in the middle of the window is a real defect and keeps erroring.
///
/// Before this, the headless result reached [`units_from_history`] as
/// `UnpairedToolResult`, and `build_context` answered that by falling back to
/// `legacy_history` -- per-message truncation, the one path that *can* orphan
/// a result. A window was therefore only safe while the session fit inside it.
pub fn units_from_windowed_history(
    messages: &[HistoryMessage],
) -> Result<WindowedUnits, UnitError> {
    let start = messages
        .iter()
        .position(|message| !matches!(&message.role, ChatRole::Tool))
        .unwrap_or(messages.len());
    let orphaned_results: u64 = messages[..start]
        .iter()
        .flat_map(|message| message.blocks.iter())
        .filter(|block| matches!(block, ContentBlock::ToolResult { .. }))
        .count() as u64;
    Ok(WindowedUnits {
        units: units_from_history(&messages[start..])?,
        orphaned_results,
    })
}

/// P16.3: drop whole units from the front while `fixed + total` exceeds the
/// available budget. A tool exchange is never split: it is removed or kept as
/// one unit. Returns the number of dropped units.
pub fn drop_oldest_units(units: &mut Vec<ContextUnit>, fixed_tokens: u64, available: u64) -> u64 {
    let mut total: u64 = units.iter().map(ContextUnit::token_estimate).sum();
    let mut dropped = 0;
    while !units.is_empty() && fixed_tokens.saturating_add(total) > available {
        let removed = units.remove(0);
        total = total.saturating_sub(removed.token_estimate());
        dropped += 1;
    }
    dropped
}

fn collect_tool_results(
    blocks: &[ContentBlock],
    pending: &mut Vec<ToolCallUnit>,
    units: &mut Vec<ContextUnit>,
) -> Result<(), UnitError> {
    for block in blocks {
        let ContentBlock::ToolResult {
            tool_call_id,
            content,
        } = block
        else {
            continue;
        };
        let Some(index) = pending
            .iter()
            .position(|call| !call.tool_call_id.is_empty() && call.tool_call_id == *tool_call_id)
            .or_else(|| pending.iter().position(|call| call.tool_call_id.is_empty()))
        else {
            return Err(match pending.first() {
                Some(call) => UnitError::MismatchedToolPair {
                    call_id: call.tool_call_id.clone(),
                    result_id: tool_call_id.clone(),
                },
                None => UnitError::UnpairedToolResult {
                    call_id: tool_call_id.clone(),
                },
            });
        };
        let call = pending.remove(index);
        let exchange = ToolExchange::pair(
            call,
            ToolResultUnit {
                tool_call_id: tool_call_id.clone(),
                content: content.clone(),
            },
        )?;
        units.push(ContextUnit::ToolExchange(exchange));
    }
    Ok(())
}

fn flush_pending(pending: &[ToolCallUnit]) -> Result<(), UnitError> {
    if let Some(call) = pending.first() {
        return Err(UnitError::UnpairedToolCall {
            call_id: call.tool_call_id.clone(),
        });
    }
    Ok(())
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum UnitError {
    #[error("tool call {call_id:?} has no matching tool result; a tool exchange is atomic")]
    UnpairedToolCall { call_id: String },
    #[error("tool result {call_id:?} has no matching tool call; a tool exchange is atomic")]
    UnpairedToolResult { call_id: String },
    #[error("tool call {call_id:?} cannot be paired with tool result {result_id:?}")]
    MismatchedToolPair { call_id: String, result_id: String },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::HistoryMessage;

    fn text_block(text: &str) -> ContentBlock {
        ContentBlock::Text {
            text: text.to_string(),
        }
    }

    fn assistant_call(id: Option<&str>, name: &str) -> HistoryMessage {
        HistoryMessage {
            role: ChatRole::Assistant,
            blocks: vec![ContentBlock::ToolCall {
                provider_call_id: id.map(str::to_string),
                tool_name: name.to_string(),
                arguments: serde_json::json!({"path": "a.rs"}),
            }],
        }
    }

    fn tool_result(id: &str, content: &str) -> HistoryMessage {
        HistoryMessage {
            role: ChatRole::Tool,
            blocks: vec![ContentBlock::ToolResult {
                tool_call_id: id.to_string(),
                content: content.to_string(),
            }],
        }
    }

    #[test]
    fn call_and_result_become_one_unit() {
        let units = units_from_history(&[
            assistant_call(Some("call_1"), "read_file"),
            tool_result("call_1", "fn main()"),
        ])
        .unwrap();
        assert_eq!(units.len(), 1);
        let exchange = units[0].tool_exchange().expect("exchange");
        assert_eq!(exchange.call().tool_call_id, "call_1");
        assert_eq!(exchange.result().content, "fn main()");
    }

    /// A model that only thinks and never emits text or a tool call produces an
    /// assistant turn holding nothing but a Reasoning block. Replaying it
    /// serializes an assistant message with an empty `content` and no
    /// `tool_calls`, which OpenAI-compatible providers reject with "missing
    /// required parameter: 'messages[N].content'". That is not hypothetical:
    /// it is what cohere/north-mini-code:free did on regex-log, and it cost
    /// the trial every model call in the turn.
    #[test]
    fn a_reasoning_only_turn_is_dropped() {
        let units = units_from_history(&[
            HistoryMessage {
                role: ChatRole::User,
                blocks: vec![text_block("go")],
            },
            HistoryMessage {
                role: ChatRole::Assistant,
                blocks: vec![ContentBlock::Reasoning {
                    text: "I should inspect the repository first.".to_string(),
                }],
            },
        ])
        .unwrap();
        assert!(
            units.iter().all(|unit| unit.tool_exchange().is_none()),
            "reasoning-only turn must not become an assistant unit"
        );
        assert!(
            !units
                .iter()
                .any(|unit| matches!(unit, ContextUnit::AssistantTurn { blocks }
                    if blocks.iter().any(|b| matches!(b, ContentBlock::Reasoning { .. })))),
            "no AssistantTurn may carry only Reasoning"
        );
    }

    /// Dropping a reasoning-only assistant turn must not cost the turn its tool
    /// call. The call travels separately: `pending` holds it and the following
    /// tool message pairs it into a ToolExchange, so the exchange - and with it
    /// the only part of the turn the provider can see - survives intact. What
    /// must not survive is the bare reasoning turn, which would serialize to an
    /// empty assistant message.
    #[test]
    fn a_turn_with_a_tool_call_keeps_the_exchange_and_drops_the_reasoning() {
        let units = units_from_history(&[
            HistoryMessage {
                role: ChatRole::Assistant,
                blocks: vec![
                    ContentBlock::Reasoning {
                        text: "read the file".to_string(),
                    },
                    ContentBlock::ToolCall {
                        provider_call_id: Some("call_1".to_string()),
                        tool_name: "read_file".to_string(),
                        arguments: serde_json::json!({"path": "a.rs"}),
                    },
                ],
            },
            tool_result("call_1", "fn main()"),
        ])
        .unwrap();
        assert_eq!(
            units.len(),
            1,
            "only the tool exchange remains: a reasoning-only AssistantTurn \
             would serialize to an empty assistant message"
        );
        let exchange = units[0].tool_exchange().expect("exchange");
        assert_eq!(exchange.call().tool_call_id, "call_1");
        assert_eq!(exchange.call().tool_name, "read_file");
        assert_eq!(exchange.result().content, "fn main()");
    }

    /// A turn with reasoning *and* visible text still keeps its text. The drop is
    /// about reasoning being unreplayable, not about turns that carry content.
    #[test]
    fn a_turn_with_text_and_reasoning_keeps_its_text() {
        let units = units_from_history(&[
            HistoryMessage {
                role: ChatRole::Assistant,
                blocks: vec![
                    ContentBlock::Reasoning {
                        text: "the user wants a regex".to_string(),
                    },
                    ContentBlock::Text {
                        text: "Here it is.".to_string(),
                    },
                ],
            },
        ])
        .unwrap();
        assert_eq!(units.len(), 1);
        assert!(
            units
                .iter()
                .any(|unit| matches!(unit, ContextUnit::AssistantTurn { blocks }
                    if blocks.iter().any(|b| matches!(b, ContentBlock::Text { .. })))),
            "visible text keeps the turn"
        );
    }

    #[test]
    fn a_call_without_result_is_rejected() {
        let error = units_from_history(&[assistant_call(Some("call_1"), "read_file")]).unwrap_err();
        assert_eq!(
            error,
            UnitError::UnpairedToolCall {
                call_id: "call_1".to_string()
            }
        );
    }

    #[test]
    fn a_result_without_call_is_rejected() {
        let error = units_from_history(&[tool_result("call_1", "x")]).unwrap_err();
        assert_eq!(
            error,
            UnitError::UnpairedToolResult {
                call_id: "call_1".to_string()
            }
        );
    }

    #[test]
    fn a_mismatched_pair_is_rejected() {
        let error = units_from_history(&[
            assistant_call(Some("call_1"), "read_file"),
            tool_result("call_2", "x"),
        ])
        .unwrap_err();
        assert_eq!(
            error,
            UnitError::MismatchedToolPair {
                call_id: "call_1".to_string(),
                result_id: "call_2".to_string(),
            }
        );
    }

    #[test]
    fn dropping_units_never_splits_a_tool_exchange() {
        let mut units = units_from_history(&[
            HistoryMessage {
                role: ChatRole::User,
                blocks: vec![text_block(&"a".repeat(400))],
            },
            assistant_call(Some("call_1"), "read_file"),
            tool_result("call_1", &"b".repeat(400)),
        ])
        .unwrap();
        assert_eq!(units.len(), 2);
        let exchange_tokens = units[1].token_estimate();
        let dropped = drop_oldest_units(&mut units, 0, exchange_tokens);
        assert_eq!(dropped, 1, "the older user turn is dropped first");
        assert!(units[0].is_tool_exchange(), "the exchange stays whole");
        assert_eq!(units[0].to_messages().len(), 2);

        let dropped = drop_oldest_units(&mut units, 0, exchange_tokens - 1);
        assert_eq!(dropped, 1, "the exchange is dropped as one unit");
        assert!(units.is_empty(), "never a half exchange");
    }

    /// The strict pass refuses a headless tool result, and that refusal is what
    /// pushed `build_context` into per-message truncation. This is the window
    /// shape that triggered it: the call fell before the window, the result did
    /// not.
    #[test]
    fn a_window_that_opens_mid_exchange_drops_the_headless_result() {
        let window = [
            // The window starts here: this result's call is older than the
            // first row, so it can never be paired.
            tool_result("call_0", "the call is gone"),
            HistoryMessage {
                role: ChatRole::User,
                blocks: vec![text_block("next request")],
            },
            assistant_call(Some("call_1"), "read_file"),
            tool_result("call_1", "fn main()"),
        ];
        let windowed = units_from_windowed_history(&window).expect("a window is not corruption");
        assert_eq!(
            windowed.orphaned_results, 1,
            "the loss is reported, not swallowed"
        );
        assert_eq!(windowed.units.len(), 2);
        assert!(
            windowed.units.iter().all(|u| u.tool_exchange().is_some()
                || matches!(u, ContextUnit::UserTurn { .. })),
            "no half exchange survives the cut"
        );
    }

    /// Only the *leading* fragment is a boundary. A hole in the middle of a
    /// window is a real defect and must keep failing, or a corrupt session
    /// would be silently rendered as a short one.
    #[test]
    fn a_hole_in_the_middle_of_a_window_still_errors() {
        let window = [
            assistant_call(Some("call_1"), "read_file"),
            tool_result("call_1", "ok"),
            HistoryMessage {
                role: ChatRole::User,
                blocks: vec![text_block("middle")],
            },
            tool_result("call_404", "a result with no call in this window"),
        ];
        assert!(
            units_from_windowed_history(&window).is_err(),
            "boundary tolerance must not become general tolerance"
        );
    }

    /// The whole session fits: nothing is dropped and the windowed pass is
    /// indistinguishable from the strict one.
    #[test]
    fn a_window_entirely_inside_a_session_drops_nothing() {
        let session = [
            HistoryMessage {
                role: ChatRole::User,
                blocks: vec![text_block("go")],
            },
            assistant_call(Some("call_1"), "read_file"),
            tool_result("call_1", "fn main()"),
        ];
        let windowed = units_from_windowed_history(&session).unwrap();
        assert_eq!(windowed.orphaned_results, 0);
        assert_eq!(windowed.units, units_from_history(&session).unwrap());
    }

    /// P1.2's first clause, and the one no other test in this module covers:
    /// a session longer than the window must still show the turn that just
    /// happened. `drop_oldest_units` drops from the front, so this holds by
    /// construction -- and "by construction" is exactly the kind of claim that
    /// stops being true the moment someone reorders the drop loop.
    #[test]
    fn a_session_longer_than_the_window_still_shows_the_newest_turn() {
        const TURNS: usize = 300;
        let mut session = Vec::with_capacity(TURNS * 2);
        for index in 0..TURNS {
            session.push(HistoryMessage {
                role: ChatRole::User,
                blocks: vec![text_block(&format!("request {index}"))],
            });
            session.push(HistoryMessage {
                role: ChatRole::Assistant,
                blocks: vec![text_block(&format!("reply {index}"))],
            });
        }
        assert!(
            session.len() > 500,
            "the gate names a session over 500 messages, this one has {}",
            session.len()
        );

        let mut units = units_from_windowed_history(&session).unwrap().units;
        // One unit per message, not per turn: the newest unit is the assistant
        // reply that closes the last exchange.
        assert_eq!(units.len(), session.len());

        // A budget for the last three units, so the drop loop has to run.
        let newest: u64 = units[units.len() - 3..]
            .iter()
            .map(ContextUnit::token_estimate)
            .sum();
        let dropped = drop_oldest_units(&mut units, 0, newest);
        assert!(
            dropped > 0,
            "a {} message session cannot fit a 3 unit budget", session.len()
        );
        assert!(
            units.len() >= 1 && units.len() <= 3,
            "dropping is all-or-nothing per unit, got {}",
            units.len()
        );

        let kept: String = units
            .iter()
            .flat_map(ContextUnit::to_messages)
            .flat_map(|message| message.blocks)
            .filter_map(|block| match block {
                ContentBlock::Text { text } => Some(text),
                _ => None,
            })
            .collect();
        assert!(
            kept.contains(&format!("reply {}", TURNS - 1)),
            "the newest turn must survive the window, kept only: {kept}"
        );
    }
}
