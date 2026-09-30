//! The verdict envelope, its fail-closed parse, and the three-way outcome
//! (mechanisms 4 and 5).
//!
//! Magentic-One wraps every ledger field in a `{reason, answer}` envelope, and
//! that is what makes an orchestration decision auditable: the answer alone
//! says *what* happened, the reason says *why*, and only the pair can be
//! replayed against a different graph and compared. WindAgent's existing
//! verification vocabulary already has the answer axis —
//! [`VerificationState`](crate::domain::state::VerificationState) — so the
//! envelope reuses it rather than inventing a second one.
//!
//! The envelope is also where the fail-closed rule lives. A verdict this module
//! cannot parse **escalates**. It is never coerced to a pass, because a
//! coerced pass completes a task on the strength of a message nobody understood,
//! and it is never coerced to a fail either, because a fail destroys work and
//! claims the model said something it did not. Both coercions are lies; the
//! honest answer is that a human has to look.
//!
//! [`VerifyOutcome::Reject`] is three-way for the same reason the envelope is:
//! OpenAI's tool guardrail distinguishes allow / reject-content /
//! raise-exception, and a two-valued verdict cannot tell "try again, here is
//! what was wrong" from "stop, this approach is wrong". The `feedback` is not
//! a receipt — it is carried into the rejected child's next prompt by
//! [`super::requeue::ChildPrompt`].

use crate::domain::state::VerificationState;
use crate::tasks::contract::RecoveryAction;
use std::fmt;

/// A parsed verdict: the reason and the answer, never a bare boolean.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub reason: String,
    pub answer: VerificationState,
}

/// Why a verdict could not be read. Every variant escalates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerdictParseError {
    /// Nothing but whitespace.
    Empty,
    /// No `answer=` key.
    NoAnswer,
    /// An `answer=` key this vocabulary does not have. Carries the text, so the
    /// escalation message shows the operator what was actually written.
    UnknownAnswer(String),
    /// `answer=` present and known, but no usable `reason=`.
    NoReason,
}

impl fmt::Display for VerdictParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VerdictParseError::Empty => write!(f, "the verdict was empty"),
            VerdictParseError::NoAnswer => {
                write!(
                    f,
                    "the verdict carried no answer=<PASSED|FAILED|INCONCLUSIVE> field"
                )
            }
            VerdictParseError::UnknownAnswer(value) => {
                write!(
                    f,
                    "the verdict answered {value:?}, which is not a verification state"
                )
            }
            VerdictParseError::NoReason => write!(
                f,
                "the verdict carried no reason= field, so the decision could not be audited"
            ),
        }
    }
}

impl std::error::Error for VerdictParseError {}

/// Parse `answer=<state>; reason=<text>` in either key order.
///
/// The separator is `;` or a newline; a reason may itself contain either as
/// long as it does not contain `reason=` again. Total: every input either
/// parses or names the reason it did not.
pub fn parse_verdict(raw: &str) -> Result<Verdict, VerdictParseError> {
    let mut answer: Option<String> = None;
    let mut reason: Option<String> = None;
    for field in raw.split([';', '\n']) {
        let field = field.trim();
        if let Some(value) = field.strip_prefix("answer=") {
            answer = Some(value.trim().to_string());
        } else if let Some(value) = field.strip_prefix("reason=") {
            reason = Some(value.trim().to_string());
        }
    }
    let answer = answer.ok_or(VerdictParseError::NoAnswer)?;
    if answer.is_empty() {
        return Err(VerdictParseError::NoAnswer);
    }
    let parsed = VerificationState::parse(&answer.to_ascii_uppercase())
        .ok_or(VerdictParseError::UnknownAnswer(answer))?;
    let reason = reason.ok_or(VerdictParseError::NoReason)?;
    if reason.is_empty() {
        return Err(VerdictParseError::NoReason);
    }
    Ok(Verdict {
        reason,
        answer: parsed,
    })
}

/// The parent's three-way response to a verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyOutcome {
    /// Every required check passed. The only route to `Completed`, and it is
    /// still routed through the scheduler's `verify`.
    Accept,
    /// The work is wrong and retryable. `feedback` is the verifier's own words
    /// and travels with the re-queued child.
    Reject { feedback: String },
    /// The approach is wrong, or the check never produced a usable answer.
    /// Retrying it would spend the budget again for the same result.
    Fatal,
}

impl VerifyOutcome {
    /// Map a parsed verdict onto the three outcomes.
    ///
    /// `Running` and `Inconclusive` are `Fatal`, not `Accept`: an answer nobody
    /// finished computing is not a pass, and the existing runner already
    /// refuses to call an unexecuted required check a pass
    /// ([`VerificationResult::is_pass`](crate::domain::verification::VerificationResult::is_pass)).
    pub fn from_verdict(verdict: &Verdict) -> Self {
        match verdict.answer {
            VerificationState::Passed => VerifyOutcome::Accept,
            VerificationState::Failed => VerifyOutcome::Reject {
                feedback: verdict.reason.clone(),
            },
            VerificationState::Running
            | VerificationState::Inconclusive
            | VerificationState::NotStarted => VerifyOutcome::Fatal,
        }
    }

    /// The recovery action the parent's task state machine uses for this.
    pub const fn recovery_action(&self) -> RecoveryAction {
        match self {
            VerifyOutcome::Accept => RecoveryAction::AcceptPartial,
            VerifyOutcome::Reject { .. } => RecoveryAction::Retry,
            VerifyOutcome::Fatal => RecoveryAction::FailParent,
        }
    }

    /// Whether the rejected children may be re-queued.
    pub const fn retries(&self) -> bool {
        matches!(self, VerifyOutcome::Reject { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_envelope_in_either_key_order() {
        let first = parse_verdict("answer=PASSED; reason=every required check exited 0").unwrap();
        let second = parse_verdict("reason=every required check exited 0\nanswer=PASSED").unwrap();
        assert_eq!(first, second);
        assert_eq!(first.answer, VerificationState::Passed);
        assert!(VerifyOutcome::from_verdict(&first) == VerifyOutcome::Accept);
    }

    #[test]
    fn a_failed_verdict_carries_its_reason_as_feedback() {
        let verdict =
            parse_verdict("answer=FAILED; reason=child 2 never wrote the migration").unwrap();
        let VerifyOutcome::Reject { feedback } = VerifyOutcome::from_verdict(&verdict) else {
            panic!("a failed verdict must reject, not pass or go fatal");
        };
        assert_eq!(feedback, "child 2 never wrote the migration");
    }

    #[test]
    fn an_unparseable_verdict_names_itself() {
        assert_eq!(parse_verdict("   "), Err(VerdictParseError::NoAnswer));
        assert_eq!(
            parse_verdict("reason=all good"),
            Err(VerdictParseError::NoAnswer)
        );
        assert_eq!(
            parse_verdict("answer=PROBABLY; reason=unsure"),
            Err(VerdictParseError::UnknownAnswer("PROBABLY".to_string()))
        );
        assert_eq!(
            parse_verdict("answer=PASSED"),
            Err(VerdictParseError::NoReason)
        );
        assert_eq!(
            parse_verdict("answer=PASSED; reason=  "),
            Err(VerdictParseError::NoReason)
        );
    }

    #[test]
    fn an_unexecuted_answer_is_fatal_not_a_pass() {
        for state in ["RUNNING", "INCONCLUSIVE", "NOT_STARTED"] {
            let verdict =
                parse_verdict(&format!("answer={state}; reason=check never ran")).unwrap();
            assert_eq!(VerifyOutcome::from_verdict(&verdict), VerifyOutcome::Fatal);
        }
    }
}
