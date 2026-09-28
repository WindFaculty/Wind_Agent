//! Unit tests for [`super::StreamAssembler`].
//!
//! Split out of `assembler.rs` so the production file carries only production
//! code, but kept as a child module rather than a `tests/` integration test:
//! two cases below assert on the private `tools` and `tool_calls` fields, and
//! promoting them to the public surface just to test them would be the wrong
//! trade.

use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

struct FixedIds(AtomicU64);

impl FixedIds {
    fn new() -> Self {
        Self(AtomicU64::new(0))
    }
}

impl IdSource for FixedIds {
    fn next_id(&self, kind: IdKind) -> String {
        let next = self.0.fetch_add(1, Ordering::SeqCst) + 1;
        format!("{}{next}", kind.prefix())
    }
}

fn assembler() -> StreamAssembler {
    StreamAssembler::new("mreq_test", Arc::new(FixedIds::new()))
}

fn started(assembler: &mut StreamAssembler) {
    assembler
        .observe(ModelStreamEvent::Started {
            request_id: "mreq_test".to_string(),
            provider: "scripted".to_string(),
            model_id: "scripted/main".to_string(),
            attempt: 1,
            at: Timestamp::from_unix_seconds(0).unwrap(),
        })
        .unwrap();
}

#[test]
fn commitment_happens_on_first_visible_text() {
    let mut assembler = assembler();
    started(&mut assembler);
    let events = assembler
        .observe(ModelStreamEvent::TextDelta {
            text: "Hello".to_string(),
        })
        .unwrap();
    assert!(matches!(
        events.first(),
        Some(ModelStreamEvent::Committed {
            reason: CommitmentReason::UserVisibleContent,
            ..
        })
    ));
    assert!(assembler.committed());
}

#[test]
fn reasoning_does_not_commit_or_become_content() {
    let mut assembler = assembler();
    started(&mut assembler);
    assembler
        .observe(ModelStreamEvent::ReasoningDelta {
            text: "thinking".to_string(),
        })
        .unwrap();
    assert!(!assembler.committed());
    assert!(assembler.text().is_empty());
    assert_eq!(assembler.reasoning(), "thinking");
}

/// The first-token wait is armed off *visible* output, so a model that
/// only thinks must not look like one that already answered. Reasoning
/// still counts as activity — the transport is alive — which is why the
/// two flags disagree here by design.
#[test]
fn reasoning_is_activity_but_not_visible_output() {
    let mut thinking = assembler();
    started(&mut thinking);
    thinking
        .observe(ModelStreamEvent::ReasoningDelta {
            text: "thinking".to_string(),
        })
        .unwrap();
    assert!(thinking.saw_activity());
    assert!(!thinking.saw_visible_output());
    // `Started` alone proves neither: a request that was dispatched has
    // produced nothing yet.
    let mut fresh = assembler();
    started(&mut fresh);
    assert!(fresh.saw_started());
    assert!(!fresh.saw_activity());
    assert!(!fresh.saw_visible_output());
}

/// Tool fragments are the other half of "visible": a model that answers by
/// calling a tool has produced output, and the first-token wait must not
/// stay armed against it.
#[test]
fn tool_fragments_count_as_visible_output() {
    let mut started_only = assembler();
    started(&mut started_only);
    started_only
        .observe(ModelStreamEvent::ToolCallStarted {
            index: 0,
            provider_call_id: Some("call_1".to_string()),
            tool_name: Some("read_file".to_string()),
        })
        .unwrap();
    assert!(started_only.saw_visible_output());
    assert!(started_only.saw_tool_calls());

    // A provider may stream arguments with no preceding start event; the
    // arguments alone still prove the model is acting.
    let mut args_only = assembler();
    started(&mut args_only);
    args_only
        .observe(ModelStreamEvent::ToolCallArgumentsDelta {
            index: 0,
            arguments_delta: "{\"path\":\"a.txt\"}".to_string(),
        })
        .unwrap();
    assert!(args_only.saw_visible_output());
}

/// Usage ticks are provider bookkeeping, not something the user sees, and
/// they commit nothing.
#[test]
fn usage_updates_are_activity_but_not_visible_output() {
    let mut assembler = assembler();
    started(&mut assembler);
    assembler
        .observe(ModelStreamEvent::UsageUpdate {
            usage: Usage::default(),
        })
        .unwrap();
    assert!(assembler.saw_activity());
    assert!(!assembler.saw_visible_output());
    assert!(!assembler.committed());
}

#[test]
fn fragmented_tool_arguments_are_validated_on_completion() {
    let mut assembler = assembler();
    started(&mut assembler);
    assembler
        .observe(ModelStreamEvent::ToolCallStarted {
            index: 0,
            provider_call_id: Some("call_1".to_string()),
            tool_name: Some("read_file".to_string()),
        })
        .unwrap();
    assembler
        .observe(ModelStreamEvent::ToolCallArgumentsDelta {
            index: 0,
            arguments_delta: "{\"path\":\"a".to_string(),
        })
        .unwrap();
    assembler
        .observe(ModelStreamEvent::ToolCallArgumentsDelta {
            index: 0,
            arguments_delta: ".txt\"}".to_string(),
        })
        .unwrap();
    let events = assembler
        .observe(ModelStreamEvent::Completed {
            finish_reason: FinishReason::ToolCalls,
            usage: Usage::default(),
            provider_request_id: None,
        })
        .unwrap();
    assert!(events.iter().any(|event| matches!(
        event,
        ModelStreamEvent::ToolCallCompleted {
            status: ToolCallStatus::Validated,
            ..
        }
    )));
    let response = assembler.build_response().unwrap();
    assert_eq!(response.tool_calls.len(), 1);
    assert_eq!(response.tool_calls[0].tool_name, "read_file");
    assert_eq!(response.tool_calls[0].arguments["path"], "a.txt");
}

#[test]
fn invalid_tool_arguments_are_marked_invalid_not_dropped() {
    let mut assembler = assembler();
    started(&mut assembler);
    assembler
        .observe(ModelStreamEvent::ToolCallStarted {
            index: 0,
            provider_call_id: None,
            tool_name: Some("read_file".to_string()),
        })
        .unwrap();
    assembler
        .observe(ModelStreamEvent::ToolCallArgumentsDelta {
            index: 0,
            arguments_delta: "{not-json".to_string(),
        })
        .unwrap();
    assembler
        .observe(ModelStreamEvent::Completed {
            finish_reason: FinishReason::ToolCalls,
            usage: Usage::default(),
            provider_request_id: None,
        })
        .unwrap();
    let response = assembler.build_response().unwrap();
    assert_eq!(response.tool_calls[0].status, ToolCallStatus::Invalid);
}

#[test]
fn nameless_tool_call_at_first_index_keeps_later_calls_accumulated() {
    let mut assembler = assembler();
    started(&mut assembler);
    assembler
        .observe(ModelStreamEvent::ToolCallStarted {
            index: 0,
            provider_call_id: Some("call_bad".to_string()),
            tool_name: Some("  ".to_string()),
        })
        .unwrap();
    assembler
        .observe(ModelStreamEvent::ToolCallStarted {
            index: 1,
            provider_call_id: Some("call_good".to_string()),
            tool_name: Some("read_file".to_string()),
        })
        .unwrap();
    assembler
        .observe(ModelStreamEvent::ToolCallArgumentsDelta {
            index: 1,
            arguments_delta: "{\"path\":\"a.txt\"}".to_string(),
        })
        .unwrap();
    let error = assembler
        .observe(ModelStreamEvent::Completed {
            finish_reason: FinishReason::ToolCalls,
            usage: Usage::default(),
            provider_request_id: None,
        })
        .unwrap_err();
    assert_eq!(error.kind, ProviderErrorKind::MalformedResponse);
    assert_eq!(
        error.message_safe,
        "provider stream contained a tool call without a name"
    );
    // The valid call at index 1 survived the malformed one at index 0.
    assert!(assembler.tool_calls.is_empty());
    assert_eq!(assembler.tools.len(), 2);
    assert_eq!(assembler.tools[&1].name, "read_file");
    assert_eq!(assembler.tools[&1].arguments, "{\"path\":\"a.txt\"}");
}

#[test]
fn nameless_tool_call_at_last_index_keeps_earlier_calls_accumulated() {
    let mut assembler = assembler();
    started(&mut assembler);
    assembler
        .observe(ModelStreamEvent::ToolCallStarted {
            index: 0,
            provider_call_id: Some("call_good".to_string()),
            tool_name: Some("read_file".to_string()),
        })
        .unwrap();
    assembler
        .observe(ModelStreamEvent::ToolCallStarted {
            index: 1,
            provider_call_id: Some("call_bad".to_string()),
            tool_name: Some("  ".to_string()),
        })
        .unwrap();
    let error = assembler
        .observe(ModelStreamEvent::Completed {
            finish_reason: FinishReason::ToolCalls,
            usage: Usage::default(),
            provider_request_id: None,
        })
        .unwrap_err();
    assert_eq!(error.kind, ProviderErrorKind::MalformedResponse);
    assert_eq!(
        error.message_safe,
        "provider stream contained a tool call without a name"
    );
    // The valid call at index 0 survived the malformed one at index 1.
    assert!(assembler.tool_calls.is_empty());
    assert_eq!(assembler.tools.len(), 2);
    assert_eq!(assembler.tools[&0].name, "read_file");
}

#[test]
fn response_is_not_fabricated_without_completion() {
    let mut assembler = assembler();
    started(&mut assembler);
    assembler
        .observe(ModelStreamEvent::TextDelta {
            text: "partial".to_string(),
        })
        .unwrap();
    assert!(assembler.build_response().is_err());
}
