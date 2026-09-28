//! The parent side of a delegation fan-out (milestone M5).
//!
//! A parent that spawns children has three jobs, and this module is all three:
//! wait for them, aggregate what they return, and only then ask to be
//! completed. Completion is not the parent's to grant. It goes through
//! [`crate::scheduler::Scheduler::verify`], which is the only path to
//! `Completed` in the whole state machine, so a child that says `SUCCEEDED` and
//! a parent that says "my children are fine" both end up in `VERIFYING` and
//! nowhere else.
//!
//! ```text
//! spec        what was declared: roster, width, two clocks
//! clock       the two clocks and what they say has stopped
//! record      one child's raw report; the only source of "what the child said"
//! aggregate   the parent's synthesis of those reports
//! verifier    what the verifier reads: raw reports AND the synthesis
//! verdict     the {reason, answer} envelope, parsed fail-closed
//! requeue     the verifier's rejection, carried into the next prompt
//! arbitration ranked, reproducible failure attribution
//! stall       turns without progress, with decay
//! step        the output vocabulary: what one call did, and where it was
//! error       why a call was refused
//! parent      the state machine that ties them together
//! ```
//!
//! # The three properties worth reading the source for
//!
//! 1. **The verifier cannot be handed the synthesis alone.** See
//!    [`verifier`] — Anthropic's `CitationAgent` point, made structural.
//! 2. **A timeout clears what the child had done.** See [`record`] — LangGraph's
//!    `task.writes.clear()`, because a half-finished child must not be able to
//!    pollute the aggregation.
//! 3. **A verdict nobody can read escalates.** See [`verdict`] — Magentic-One's
//!    fail-closed rule, because both coercions are lies.

pub mod aggregate;
pub mod arbitration;
pub mod clock;
pub mod error;
pub mod parent;
pub mod record;
pub mod requeue;
pub mod spec;
pub mod stall;
pub mod step;
pub mod verdict;
pub mod verifier;

#[cfg(test)]
mod harness;
#[cfg(test)]
mod arbitration_tests;
#[cfg(test)]
mod verifier_tests;

pub use aggregate::{Aggregation, Claim, MissingContract, MissingReason};
pub use arbitration::{arbitrate, Arbitration, FailureClass, FailureRecord};
pub use clock::{InFlight, JoinClock};
pub use error::JoinError;
pub use parent::ParentJoin;
pub use record::{ChildRecord, KillReason};
pub use requeue::{ChildPrompt, FEEDBACK_HEADER};
pub use spec::{ChildSlot, JoinSpec, JoinTimeouts, SpecError};
pub use stall::{StallCounter, StallSignal, StallTurn, DEFAULT_STALL_LIMIT};
pub use step::{JoinPhase, JoinStep};
pub use verdict::{parse_verdict, Verdict, VerdictParseError, VerifyOutcome};
pub use verifier::{ClaimGrounding, VerifierInput};
