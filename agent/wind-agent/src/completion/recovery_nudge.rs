//! Bounded feedback for a model response that carried no usable output.
//!
//! Consecutive unusable responses are counted by the coding loop; once the
//! bound is exceeded the turn fails with a specific reason instead of spinning
//! until the budget dies (G04 invariant I15).

use crate::completion::completion_output::CompletionOutput;

/// How many consecutive unusable responses get a nudge before the turn fails.
pub(crate) const MAX_UNUSABLE_ROUNDS: u32 = 2;

/// How many consecutive failing verifications with no work in between get a
/// nudge before the turn fails. Separate from [`MAX_UNUSABLE_ROUNDS`] on
/// purpose: the two conditions are different (the model said nothing usable vs
/// the model worked but changed nothing), and the usable-output counter is reset
/// on every usable response, so sharing one counter let a stalled run reset its
/// own bound on each step and spin until the model-call budget died.
pub(crate) const MAX_STALLED_ROUNDS: u32 = 2;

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

/// Feedback for a failing verification that is re-observed while the workspace
/// is unchanged. The verdict is cached, so re-running the check would return
/// the same failure: this counts as a stalled round, not a repair round, and the
/// model is told that prose does not move the verdict.
pub(crate) fn stalled_verification_feedback(round: u32) -> String {
    format!(
        "Verification is still failing and nothing in the workspace has changed since it last \
         ran, so running it again returns the same verdict. Do not answer with prose: read the \
         failing check, change the files or the command it exercises, and only then report back. \
         (no-progress attempt {round}/{MAX_STALLED_ROUNDS})"
    )
}

/// Phase A: feedback for a model request that died before producing anything
/// the user could see (timeout, 5xx, rate limit). The turn survived, so the
/// model is asked to carry on — the request that failed is not a turn-level
/// event and the previous attempt contributed nothing to the conversation, so
/// there is no partial answer to reconcile.
pub(crate) fn request_failure_feedback(
    message_safe: &str,
    consecutive: u32,
    max_consecutive: u32,
) -> String {
    format!(
        "The previous request did not complete: {message_safe}. Nothing you wrote in it was \
         kept, so do not try to continue that answer — restate the next step from what the \
         transcript already contains. Keep each step small: one tool call per request, and a \
         short answer when you are done. (failed request {consecutive}/{max_consecutive} in a row)"
    )
}
