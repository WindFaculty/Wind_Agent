//! Response classification and the error shape for an unusable direct turn.

use crate::completion::completion_output::CompletionOutput;
use wind_contracts::model::{FinishReason, ModelResponse};

/// Classify what a completed response actually carries. `finish_reason` and
/// the content channels decide together; a provider that says `stop` with no
/// output is an empty completion, never a final answer.
pub fn completion_output(response: &ModelResponse) -> CompletionOutput {
    if !response.tool_calls.is_empty() {
        return CompletionOutput::ToolCalls;
    }
    let has_text = !response.text.trim().is_empty();
    let has_reasoning = !response.reasoning.trim().is_empty();
    if has_text {
        return CompletionOutput::Text;
    }
    match response.finish_reason {
        FinishReason::Length => CompletionOutput::Truncated,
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
    let code = wind_domain::ErrorCode::ProviderMalformedStream.as_str();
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
