//! Response classification and the error shape for an unusable direct turn.

use crate::completion::completion_output::CompletionOutput;
use wind_model::domain::{FinishReason, ModelResponse};

/// Classify what a completed response actually carries. `finish_reason` and
/// the content channels decide together; a provider that says `stop` with no
/// output is an empty completion, never a final answer.
pub fn completion_output(response: &ModelResponse) -> CompletionOutput {
    if !response.tool_calls.is_empty() {
        return CompletionOutput::ToolCalls;
    }
    // Truncation is checked before the text channel because a response cut off
    // by the output limit always carries partial text. Letting the text
    // short-circuit win classified a half-written answer as a final answer:
    // the turn ended with a fragment and the bounded nudge never ran.
    if response.finish_reason == FinishReason::Length {
        return CompletionOutput::Truncated;
    }
    let has_text = !response.text.trim().is_empty();
    let has_reasoning = !response.reasoning.trim().is_empty();
    if has_text {
        return CompletionOutput::Text;
    }
    match response.finish_reason {
        FinishReason::ContentFilter => CompletionOutput::Filtered,
        _ if has_reasoning => CompletionOutput::ReasoningOnly,
        _ => CompletionOutput::Empty,
    }
}

/// Error classification for a direct turn whose response is not usable.
pub(crate) fn unusable_completion_error(
    output: CompletionOutput,
    finish_reason: &str,
) -> (&'static str, &'static str, String) {
    let code = wind_kernel::ErrorCode::ProviderMalformedStream.as_str();
    let (kind, message) = match output {
        CompletionOutput::Empty => (
            "empty_completion",
            "provider completed with an empty response (no text, no reasoning, no tool call)"
                .to_string(),
        ),
        CompletionOutput::ReasoningOnly => (
            "reasoning_only_completion",
            "provider completed with reasoning only; hidden reasoning is not a final answer"
                .to_string(),
        ),
        CompletionOutput::Truncated => (
            "truncated_completion",
            format!(
                "provider response was cut off by the output limit (finish_reason={finish_reason})"
            ),
        ),
        CompletionOutput::Filtered => (
            "content_filtered",
            "provider blocked the response with a content filter".to_string(),
        ),
        CompletionOutput::Text | CompletionOutput::ToolCalls => (
            "usable_output",
            "response carried usable output".to_string(),
        ),
    };
    (kind, code, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wind_kernel::Timestamp;
    use wind_model::domain::{ModelResponse, ProviderMetadata};

    fn response(text: &str, finish_reason: FinishReason) -> ModelResponse {
        ModelResponse {
            request_id: "mreq_classifier".to_string(),
            text: text.to_string(),
            reasoning: String::new(),
            tool_calls: Vec::new(),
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
            commitment: wind_model::domain::CommitmentState::Uncommitted,
            started_at: Timestamp::from_unix_seconds(0).unwrap(),
            finished_at: Timestamp::from_unix_seconds(1).unwrap(),
        }
    }

    #[test]
    fn a_cut_off_response_with_partial_text_is_not_a_final_answer() {
        // Truncation always ships partial text. The `has_text` short-circuit used
        // to win over `finish_reason`, so a response cut off by the output limit
        // was classified as a complete answer: the turn ended with half a
        // sentence and the bounded nudge path in the execution loop never ran.
        let output = completion_output(&response(
            "The fix is to add a guard in the loop and then",
            FinishReason::Length,
        ));
        assert_eq!(output, CompletionOutput::Truncated);
        assert!(!output.is_usable());
    }

    #[test]
    fn a_stop_response_with_text_is_still_text() {
        // The other half of the invariant: making `Length` win must not demote
        // a provider that finished normally.
        let output = completion_output(&response("Done.", FinishReason::Stop));
        assert_eq!(output, CompletionOutput::Text);
        assert!(output.is_usable());
    }

    #[test]
    fn a_cut_off_response_without_text_is_still_truncated() {
        let output = completion_output(&response("", FinishReason::Length));
        assert_eq!(output, CompletionOutput::Truncated);
    }
}
