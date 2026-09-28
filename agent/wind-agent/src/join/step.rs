//! What one call to the join did, and where in the join it was when it did it.
//!
//! Split out of [`super::parent`] because these are the join's *output*
//! vocabulary, and the state machine that produces them is long enough without
//! them. Read together they are the whole contract a caller programs against:
//! the join hands back a [`JoinStep`], and only one of them completes anything.

use super::arbitration::FailureRecord;
use super::requeue::ChildPrompt;
use super::verifier::VerifierInput;
use crate::domain::state::TaskState;
use crate::tasks::contract::Assignment;
use wind_kernel::TaskId;

/// Where the parent is in its own join.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinPhase {
    /// Taking children up to the width cap.
    Spawning,
    /// Every child is dispatched; only results and clocks move now.
    WaitingChildren,
    /// Every child is terminal and every required contract is satisfied. The
    /// parent is asking to be verified.
    Verifying,
    /// The join is over. The terminal state is the scheduler's, not this enum's.
    Finished,
}

impl JoinPhase {
    /// The task state this phase corresponds to.
    ///
    /// Present so the join's own progression can be checked against
    /// [`crate::tasks::can_transition`] — the real table — rather than against a
    /// second copy of the rules that could drift from it.
    pub const fn task_state(self) -> TaskState {
        match self {
            JoinPhase::Spawning => TaskState::Running,
            JoinPhase::WaitingChildren => TaskState::WaitingChildren,
            JoinPhase::Verifying => TaskState::Verifying,
            JoinPhase::Finished => TaskState::Completed,
        }
    }

    /// Whether the table permits the move from here to `to`.
    ///
    /// Deliberately not the guard. The table is permissive on purpose —
    /// `Running -> Completed` exists so a leaf task can finish from its own
    /// verification — and the real gate is
    /// [`crate::scheduler::Scheduler::verify`], which refuses any state other
    /// than `Verifying`.
    pub fn may_advance_to(self, to: JoinPhase) -> bool {
        crate::tasks::can_transition(self.task_state(), to.task_state())
    }
}

/// What one call to the join did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JoinStep {
    /// Start these children. Empty when the width cap is full or the worker pool
    /// has no slot. The assignments are the executor's handle on the child: they
    /// carry the generation a result must quote, or the scheduler fences it.
    Spawn(Vec<Assignment>),
    /// Nothing more may start; the parent is waiting.
    Waiting,
    /// Every child is terminal and every required contract is satisfied. Hand
    /// this to the verifier — it carries the raw child output, so there is no
    /// way to verify without it.
    AwaitVerification(Box<VerifierInput>),
    /// A required producer died. `root` is the reported cause.
    Failed {
        root: Option<FailureRecord>,
        cancelled: Vec<TaskId>,
        reason: String,
    },
    /// Verification rejected the work. Re-queue these children; every prompt
    /// carries the verifier's feedback, and a child whose own retry budget is
    /// spent is not in the list because it is not coming back.
    Requeue { children: Vec<ChildPrompt> },
    /// A human decides. Either the verdict was unparseable or nothing fatal
    /// explained the failure; both refuse to guess.
    Escalate { reason: String },
    /// The only producer of this variant: the scheduler's `verify` said so.
    Completed,
}
