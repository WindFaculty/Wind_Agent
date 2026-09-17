//! Bounded feedback for a model response that carried no usable output.
//!
//! Consecutive unusable responses are counted by the coding loop; once the
//! bound is exceeded the turn fails with a specific reason instead of spinning
//! until the budget dies (G04 invariant I15).

use crate::completion::completion_output::CompletionOutput;

/// How many consecutive unusable responses get a nudge before the turn fails.
pub(crate) const MAX_UNUSABLE_ROUNDS: u32 = 2;

/// Repair prompt for an empty / reasoning-only / truncated / filtered answer.
pub(crate) fn unusable_output_feedback(output: CompletionOutput, round: u32) -> String {
    let guidance = match output {
        CompletionOutput::Empty => {
            "Your previous response contained no text and no tool call. If the task requires \
             a change, call the appropriate tool now. If the work is already complete, reply \
             with the final answer."
        }
        CompletionOutput::ReasoningOnly => {
            "Your previous response contained only hidden reasoning. Hidden reasoning is not \
             shown to the user and does not complete the task. Call a tool now, or produce \
             the final answer as visible text."
        }
        CompletionOutput::Truncated => {
            "Your previous response was cut off by the output limit before it finished. \
             Continue in smaller steps: call one tool at a time, or split the output."
        }
        CompletionOutput::Filtered => {
            "The provider blocked the previous response with a content filter."
        }
        CompletionOutput::Text | CompletionOutput::ToolCalls => "The previous response was usable.",
    };
    format!("{guidance} (no-usable-output attempt {round}/{MAX_UNUSABLE_ROUNDS})")
}
