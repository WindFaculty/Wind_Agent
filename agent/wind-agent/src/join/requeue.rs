//! Carrying the verifier's rejection into the next attempt (mechanism 4).
//!
//! A `RETRY` with no reason is a coin flip. The child comes back, is handed the
//! same prompt, and has the same information it had when it produced the work
//! that was rejected — so the one thing the round learned is thrown away and the
//! next attempt is a fresh sample from the same distribution. OpenAI's tool
//! guardrail is three-valued for the same reason: *reject-content* is a
//! different instruction from *allow* and from *raise-exception*.
//!
//! [`ChildPrompt`] is the join's half of that. The executor renders it into
//! whatever the child's model call looks like; what matters here is that the
//! feedback is a *field on the prompt for the next attempt*, not a line in a
//! receipt nobody re-reads. A rejection whose reason cannot be attached to a
//! prompt is not a rejection with a reason.

use wind_kernel::TaskId;

/// What a re-queued child is told before it runs again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildPrompt {
    pub task_id: TaskId,
    /// 1 for the first attempt, incremented on every re-queue.
    pub attempt: u32,
    /// The verifier's message from the round this child failed, verbatim.
    pub feedback: Option<String>,
}

/// The block the child model sees ahead of its task description.
pub const FEEDBACK_HEADER: &str = "VERIFIER FEEDBACK ON YOUR PREVIOUS ATTEMPT:";

impl ChildPrompt {
    pub fn first_attempt(task_id: TaskId) -> Self {
        Self {
            task_id,
            attempt: 1,
            feedback: None,
        }
    }

    /// A re-queue carrying the verifier's own words. `attempt` advances, so a
    /// child cannot be handed the same feedback twice and believe the message
    /// is stale.
    pub fn retry_of(&self, feedback: impl Into<String>) -> Self {
        let feedback = feedback.into();
        Self {
            task_id: self.task_id.clone(),
            attempt: self.attempt.saturating_add(1),
            feedback: if feedback.trim().is_empty() {
                None
            } else {
                Some(feedback)
            },
        }
    }

    /// The rendered instruction block. The base instruction is always present,
    /// so a caller can concatenate it onto whatever else it sends without
    /// having to know whether there was feedback.
    pub fn render(&self) -> String {
        match &self.feedback {
            Some(feedback) => {
                format!("{FEEDBACK_HEADER}\n{feedback}\n\nTASK:\n{}", self.task_id)
            }
            None => format!("TASK:\n{}", self.task_id),
        }
    }

    /// True when this prompt carries a rejection reason. A caller that wants to
    /// assert a retry was not a coin flip checks this.
    pub fn carries_feedback(&self) -> bool {
        self.feedback.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_retry_prompt_carries_the_verifier_message() {
        let first = ChildPrompt::first_attempt(TaskId::new("tsk_child").unwrap());
        assert!(!first.carries_feedback());
        assert!(!first.render().contains(FEEDBACK_HEADER));

        let retry = first.retry_of("the migration was never written");
        assert!(retry.carries_feedback());
        assert_eq!(retry.attempt, 2);
        let rendered = retry.render();
        assert!(
            rendered.contains(FEEDBACK_HEADER),
            "the header must be in the prompt, not in a receipt: {rendered}"
        );
        assert!(rendered.contains("the migration was never written"));
    }

    #[test]
    fn a_blank_feedback_is_not_attached() {
        let first = ChildPrompt::first_attempt(TaskId::new("tsk_child").unwrap());
        let retry = first.retry_of("   \n ");
        assert!(!retry.carries_feedback());
        assert_eq!(retry.attempt, 2);
    }
}
