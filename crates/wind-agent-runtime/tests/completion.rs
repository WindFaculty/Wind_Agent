//! Completion classification (I15): a model response is only usable when it
//! carries visible text or tool calls. Empty, reasoning-only, truncated and
//! filtered responses are never final answers.
//!
//! This file lives next to `src/completion/` so a completion bug routes to the
//! capability folder plus this suite, without reading the execution loop.

use wind_agent_runtime::completion::{classifier::completion_output, CompletionOutput};
use wind_contracts::model::{
    CanonicalToolCall, CommitmentState, FinishReason, ModelResponse, ProviderMetadata,
    ToolCallStatus,
};
use wind_domain::{Timestamp, ToolCallId};

fn response(
    text: &str,
    reasoning: &str,
    tool_calls: Vec<CanonicalToolCall>,
    finish_reason: FinishReason,
) -> ModelResponse {
    ModelResponse {
        request_id: "mreq_completion".to_string(),
        text: text.to_string(),
        reasoning: reasoning.to_string(),
        tool_calls,
        structured_output: None,
        usage: Default::default(),
        finish_reason,
        provider: ProviderMetadata {
            provider: "test".to_string(),
            model_id: "test/model".to_string(),
            provider_model_id: "model".to_string(),
            provider_request_id: None,
            raw_finish_reason: None,
            extra: Default::default(),
        },
        commitment: CommitmentState::Uncommitted,
        started_at: Timestamp::from_unix_seconds(0).unwrap(),
        finished_at: Timestamp::from_unix_seconds(1).unwrap(),
    }
}

fn tool_call() -> CanonicalToolCall {
    CanonicalToolCall {
        call_id: ToolCallId::new("tl_completion").unwrap(),
        provider_call_id: Some("call_1".to_string()),
        tool_name: "read_file".to_string(),
        arguments: serde_json::json!({"path": "README.md"}),
        status: ToolCallStatus::Validated,
    }
}

#[test]
fn visible_text_is_usable() {
    let output = completion_output(&response("done", "", Vec::new(), FinishReason::Stop));
    assert_eq!(output, CompletionOutput::Text);
    assert!(output.is_usable());
}

#[test]
fn tool_calls_are_usable() {
    let output = completion_output(&response(
        "",
        "",
        vec![tool_call()],
        FinishReason::ToolCalls,
    ));
    assert_eq!(output, CompletionOutput::ToolCalls);
    assert!(output.is_usable());
}

#[test]
fn reasoning_only_is_not_a_final_answer() {
    let output = completion_output(&response(
        "",
        "hidden chain of thought",
        Vec::new(),
        FinishReason::Stop,
    ));
    assert_eq!(output, CompletionOutput::ReasoningOnly);
    assert!(!output.is_usable());
}

#[test]
fn empty_stop_is_not_a_final_answer() {
    let output = completion_output(&response("", "", Vec::new(), FinishReason::Stop));
    assert_eq!(output, CompletionOutput::Empty);
    assert!(!output.is_usable());
}

#[test]
fn truncated_output_is_not_a_final_answer() {
    let output = completion_output(&response(
        "",
        "partial reasoning",
        Vec::new(),
        FinishReason::Length,
    ));
    assert_eq!(output, CompletionOutput::Truncated);
    assert!(!output.is_usable());
}

#[test]
fn filtered_output_is_not_a_final_answer() {
    let output = completion_output(&response("", "", Vec::new(), FinishReason::ContentFilter));
    assert_eq!(output, CompletionOutput::Filtered);
    assert!(!output.is_usable());
}

#[test]
fn whitespace_only_text_is_empty_output() {
    let output = completion_output(&response("  \n ", "", Vec::new(), FinishReason::Stop));
    assert_eq!(output, CompletionOutput::Empty);
    assert!(!output.is_usable());
}
