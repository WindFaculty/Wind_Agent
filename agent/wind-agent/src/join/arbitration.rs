//! Deterministic failure arbitration (mechanism 3).
//!
//! When several children fail in the same tick, "which one do I report?" must
//! have the same answer every run. OpenAI's `_select_function_tool_failure`
//! answers it by ranking concurrent failures by class and breaking ties on
//! tool-call order, so one graph failure always yields the same evidence. Two
//! properties of that scheme are load-bearing here:
//!
//! * a child cancelled *because a sibling failed* must never be reported as the
//!   cause. It is a consequence, and reporting it sends the operator to a child
//!   that was working fine;
//! * ties break on a **stable** key — the child's index in the parent's roster,
//!   fixed by declaration order — never on which child happened to finish
//!   first, which is a property of the machine's load and not of the graph.
//!
//! [`FailureClass`] is deliberately orthogonal to [`WorkerStatus`]: the status
//! says what the worker reported, the class says how much of the fan-out that
//! report invalidates. A child answering "I need a human" (`ESCALATE`) and a
//! child answering "here is my partial result" (`ACCEPT_PARTIAL`) both report
//! *something*; neither is a reason to tear down its siblings. That is the
//! LangGraph `GraphBubbleUp` pattern: some failures propagate, most do not.

use super::aggregate::Aggregation;
use super::record::ChildRecord;
use crate::tasks::contract::{RecoveryAction, WorkerStatus};
use std::fmt;
use wind_kernel::TaskId;

wind_kernel::string_enum!(
    /// How much of a fan-out one child's outcome invalidates.
    ///
    /// `Fatal`   -- the child's work cannot be used and its siblings' work is
    ///             suspect: the parent must stop depending on this branch.
    /// `Signal`  -- the child needs a decision from outside the run. It does not
    ///             invalidate its siblings, and it is never the root cause: the
    ///             honest answer when the only thing wrong is "a human is needed".
    /// `Handled` -- the outcome is understood and absorbed: a partial result, a
    ///             skipped optional input, a success claim the parent will verify.
    /// `Collateral` -- a consequence of somebody else's failure, or a child that
    ///             stopped answering. Ranks last, never the root cause.
    ///
    /// The order below is the priority order, highest first, and
    /// [`FailureClass::rank`] restates it so a reorder of the variants cannot
    /// silently reorder the policy.
    FailureClass {
        Fatal => "FATAL",
        Signal => "SIGNAL",
        Handled => "HANDLED",
        Collateral => "COLLATERAL",
    }
);

impl FailureClass {
    /// Rank, highest priority first. Declaration order in the macro above
    /// matches, and [`Ord`] is derived from that, but the ranking is spelled
    /// out here so a reorder of the enum cannot silently reorder the policy.
    pub const fn rank(self) -> u8 {
        match self {
            FailureClass::Fatal => 0,
            FailureClass::Signal => 1,
            FailureClass::Handled => 2,
            FailureClass::Collateral => 3,
        }
    }

    /// Whether this class cancels the parent's other children.
    ///
    /// Only `Fatal` does. A `Signal` asks a human, a `Handled` result is used as
    /// far as it goes, and a `Collateral` is somebody else's dust — none of them
    /// is a reason to kill work that is still going.
    pub const fn cancels_siblings(self) -> bool {
        matches!(self, FailureClass::Fatal)
    }

    /// Whether a child in this class may be named the root cause.
    ///
    /// `Fatal` only. This is the rule that keeps a sibling cancelled by a
    /// cascade out of the report, and it is also what makes an unexplained
    /// failure escalate instead of being attributed to whoever lost the race.
    pub const fn is_root_cause(self) -> bool {
        matches!(self, FailureClass::Fatal)
    }

    /// Classify a reported status together with the recovery action the
    /// scheduler's lifecycle table already chose for it.
    ///
    /// The action is an input rather than a conclusion: `Retry` and `Replace`
    /// are recoveries the child can survive on its own, so they are `Signal`
    /// (escalate-worthy, but not fan-out-ending), while `FailParent` is the
    /// child's own statement that the branch is dead.
    pub const fn classify(status: WorkerStatus, action: RecoveryAction) -> Self {
        match status {
            // A success is a claim the parent will verify. Nothing about it
            // invalidates a sibling, so it is `Handled` by construction.
            WorkerStatus::Succeeded | WorkerStatus::Partial => FailureClass::Handled,
            // Silence and cancellation are consequences, never causes.
            WorkerStatus::Unknown | WorkerStatus::Cancelled => FailureClass::Collateral,
            WorkerStatus::Failed => match action {
                RecoveryAction::FailParent => FailureClass::Fatal,
                RecoveryAction::Escalate | RecoveryAction::Retry | RecoveryAction::Replace => {
                    FailureClass::Signal
                }
                RecoveryAction::AcceptPartial | RecoveryAction::SkipOptional => {
                    FailureClass::Handled
                }
            },
        }
    }
}

/// One child's classified outcome, with the stable key arbitration orders on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailureRecord {
    pub task_id: TaskId,
    /// Stable tie-break key: position in the parent's child roster.
    pub index: usize,
    pub class: FailureClass,
    pub status: WorkerStatus,
    pub action: RecoveryAction,
    pub note: String,
}

impl fmt::Display for FailureRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "[{}] {} ({}): {}",
            self.index,
            self.task_id,
            self.class.as_str(),
            self.note
        )
    }
}

/// The ranked, reproducible account of a fan-out's failures.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Arbitration {
    ordered: Vec<FailureRecord>,
}

impl Arbitration {
    /// Every classified outcome, most important first, ties broken on the
    /// stable key. Two runs that saw the same failures in different orders
    /// produce identical output.
    pub fn ordered(&self) -> &[FailureRecord] {
        &self.ordered
    }

    /// The reported root cause: the highest-priority `Fatal`.
    ///
    /// `None` when nothing was fatal. That is **not** a licence to complete —
    /// see [`Arbitration::requires_escalation`].
    pub fn root_cause(&self) -> Option<&FailureRecord> {
        self.ordered
            .iter()
            .find(|record| record.class.is_root_cause())
    }

    /// True when something went wrong but no `Fatal` explains it.
    ///
    /// The fail-closed half of [`Arbitration::root_cause`]: a child that went
    /// `Unknown`, or that reported `ESCALATE`, must not be quietly dropped just
    /// because nobody else failed loudly. The parent escalates instead of
    /// guessing a cause.
    pub fn requires_escalation(&self) -> bool {
        self.root_cause().is_none()
            && self
                .ordered
                .iter()
                .any(|record| record.class != FailureClass::Handled)
    }

    /// Every sibling that a `Fatal` means must stop, in stable order.
    pub fn siblings_to_cancel<'a>(&'a self, records: &'a [ChildRecord]) -> Vec<TaskId> {
        if self.root_cause().is_none() {
            return Vec::new();
        }
        let mut siblings: Vec<&ChildRecord> = records.iter().collect();
        siblings.sort_by_key(|record| (record.index(), record.task_id().clone()));
        siblings
            .into_iter()
            .map(|record| record.task_id().clone())
            .collect()
    }

    /// The audit line, ordered and stable.
    pub fn report(&self) -> String {
        self.ordered
            .iter()
            .map(|record| record.to_string())
            .collect::<Vec<_>>()
            .join("; ")
    }
}

/// Rank every child outcome, plus the contract gaps the aggregation found.
///
/// `aggregation` contributes the failures that live in the *contract* rather
/// than in a report: a child that said `SUCCEEDED` and then did not produce a
/// required output has broken its claim, and that is a `Fatal` even though its
/// [`WorkerStatus`] is not.
pub fn arbitrate(records: &[ChildRecord], aggregation: &Aggregation) -> Arbitration {
    let mut ordered: Vec<FailureRecord> = records
        .iter()
        .map(|record| FailureRecord {
            task_id: record.task_id().clone(),
            index: record.index(),
            class: record.class(),
            status: record.status(),
            action: record.action(),
            note: record.note().to_string(),
        })
        .collect();

    let reported: Vec<TaskId> = ordered
        .iter()
        .filter(|record| record.class != FailureClass::Handled)
        .map(|record| record.task_id.clone())
        .collect();
    for gap in aggregation.missing_required() {
        // A gap on a child that already failed is that child's failure, not a
        // second one. A gap on a child whose only record is `Handled` is a new
        // failure: it reported success and then did not produce the output it
        // said it had, and a status-only classifier would never see it.
        if reported.contains(&gap.task_id) {
            continue;
        }
        ordered.push(FailureRecord {
            task_id: gap.task_id.clone(),
            index: gap.index,
            class: FailureClass::Fatal,
            status: gap.status,
            action: RecoveryAction::FailParent,
            note: gap.reason.clone(),
        });
    }

    // `min_by_key` is stable, and the key is total: no two children share an
    // index, so the order never depends on the sort's internal behaviour or on
    // the order the results happened to arrive in.
    ordered.sort_by_key(|record| (record.class.rank(), record.index, record.task_id.clone()));
    Arbitration { ordered }
}
