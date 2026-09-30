//! What one child actually returned, kept raw.
//!
//! A [`ChildRecord`] is the join's copy of a single worker's
//! [`WorkerResult`]. Its artifacts and evidence are copied **verbatim** from
//! that result and every field is private, so the only way to build a record is
//! [`ChildRecord::from_result`] (from a worker's own report) or
//! [`ChildRecord::timed_out`] (from a kill this join issued). Nothing can
//! synthesise a record, and in particular nothing can build one out of the
//! parent's own aggregation — which is what makes
//! [`super::verifier::VerifierInput`] structurally unable to be fed the lead
//! agent's recollection of a child instead of the child's output.
//!
//! The other job here is voiding. A child killed on a timeout has produced work
//! that is *not* usable, so [`ChildRecord::kill`] drops its contributions. A
//! half-finished child must not be able to pollute the parent's aggregation,
//! and "drop" has to mean drop for everything downstream, not just the status.

use super::arbitration::FailureClass;
use crate::tasks::contract::{
    EvidenceRef, RecoveryAction, WorkerOutput, WorkerResult, WorkerStatus,
};
use wind_kernel::TaskId;

/// Why a child was killed, and which clock fired.
///
/// The two are kept apart because they answer different questions. `RunTimeout`
/// means the child had its whole budget. `IdleTimeout` means the child was
/// *inside* its budget and had stopped producing anything at all — the case a
/// single total clock never catches, because a child that keeps emitting
/// heartbeat noise while stuck never trips it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KillReason {
    RunTimeout { limit_ms: u64 },
    IdleTimeout { limit_ms: u64 },
}

impl KillReason {
    pub fn as_str(self) -> &'static str {
        match self {
            KillReason::RunTimeout { .. } => "RUN_TIMEOUT",
            KillReason::IdleTimeout { .. } => "IDLE_TIMEOUT",
        }
    }
}

/// One child's raw report, plus the join's own bookkeeping about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildRecord {
    task_id: TaskId,
    /// Position in the parent's child roster. This is the **stable** tie-break
    /// key: it is fixed by declaration order and never by completion order, so
    /// arbitration is reproducible across runs.
    index: usize,
    status: WorkerStatus,
    artifacts: Vec<WorkerOutput>,
    evidence: Vec<EvidenceRef>,
    class: FailureClass,
    action: RecoveryAction,
    /// False once this child's work was voided by a timeout. A voided child
    /// keeps its record — the verifier still reads it, because "this was
    /// discarded and here is what it had" is evidence — but it grounds no
    /// claim and counts toward no contract.
    contributed: bool,
    killed: Option<KillReason>,
    /// False while the child is still streaming. A record that is not settled
    /// has made no claim yet, so it may not be held to a contract and may not
    /// become anyone's root cause — a child halfway through writing a file has
    /// not lied about it.
    settled: bool,
    note: String,
    observed_at_ms: u64,
}

impl ChildRecord {
    /// Copy a worker's own report. The recovery action is the one the
    /// scheduler's lifecycle table reached for it, not something the parent
    /// chose: classification follows from what was already decided, which is
    /// what keeps arbitration independent of the parent's opinion.
    pub fn from_result(
        index: usize,
        result: &WorkerResult,
        action: RecoveryAction,
        note: impl Into<String>,
        observed_at_ms: u64,
    ) -> Self {
        Self {
            task_id: result.task_id.clone(),
            index,
            status: result.status,
            artifacts: result.artifacts.clone(),
            evidence: result.evidence.clone(),
            class: FailureClass::classify(result.status, action),
            action,
            // A killed child cannot have contributed; a reported result has.
            contributed: true,
            killed: None,
            settled: true,
            note: note.into(),
            observed_at_ms,
        }
    }

    /// Work a child produced while it is still running. This is LangGraph's
    /// `task.writes` before the clear: the parent sees the bytes, the contract
    /// gate ignores them, and [`ChildRecord::kill`] throws them away.
    ///
    /// The result's own status is ignored in favour of `Partial`, because a
    /// stream frame is by definition not a report.
    pub fn partial(index: usize, result: &WorkerResult, observed_at_ms: u64) -> Self {
        Self {
            task_id: result.task_id.clone(),
            index,
            status: WorkerStatus::Partial,
            artifacts: result.artifacts.clone(),
            evidence: result.evidence.clone(),
            class: FailureClass::Handled,
            action: RecoveryAction::AcceptPartial,
            contributed: true,
            killed: None,
            settled: false,
            note: "in-flight work; no claim has been made yet".to_string(),
            observed_at_ms,
        }
    }

    /// A child this join killed. The status is [`WorkerStatus::Unknown`], never
    /// `Failed`: the child did not report a failure, it stopped answering, and
    /// the join has no evidence about *why*. Manufacturing a `Failed` here is
    /// what turns a timeout into a lie the operator later reads as a bug report.
    pub fn timed_out(
        index: usize,
        task_id: TaskId,
        reason: KillReason,
        limit_ms: u64,
        observed_at_ms: u64,
    ) -> Self {
        Self {
            task_id,
            index,
            status: WorkerStatus::Unknown,
            artifacts: Vec::new(),
            evidence: Vec::new(),
            class: FailureClass::Collateral,
            action: RecoveryAction::Replace,
            contributed: false,
            killed: Some(reason),
            settled: true,
            note: format!(
                "child killed on {} after {limit_ms} ms; its contributions are voided",
                reason.as_str()
            ),
            observed_at_ms,
        }
    }

    /// Void this child's contributions. Idempotent, and the reason is only
    /// recorded on the first call so a repeated kill cannot overwrite the clock
    /// that actually fired.
    ///
    /// The note is rewritten because the arbitration report is built from it,
    /// and "in-flight work" is not a statement an operator can act on. The kill
    /// has to say which clock fired: a run timeout and an idle timeout are
    /// different faults with different fixes.
    pub fn kill(&mut self, reason: KillReason) {
        let first = self.killed.is_none();
        self.contributed = false;
        self.status = WorkerStatus::Unknown;
        self.class = FailureClass::Collateral;
        self.settled = true;
        if first {
            self.killed = Some(reason);
            self.note = format!(
                "killed on {} after {} ms; its partial contributions are voided and it \
                 never reported a result",
                reason.as_str(),
                match reason {
                    KillReason::RunTimeout { limit_ms } | KillReason::IdleTimeout { limit_ms } => {
                        limit_ms
                    }
                }
            );
        }
    }

    pub fn task_id(&self) -> &TaskId {
        &self.task_id
    }

    pub fn index(&self) -> usize {
        self.index
    }

    pub fn status(&self) -> WorkerStatus {
        self.status
    }

    /// The child's own artifacts, exactly as reported. Read-only by
    /// construction: there is no `&mut` path from outside this module.
    pub fn artifacts(&self) -> &[WorkerOutput] {
        &self.artifacts
    }

    /// The child's own evidence, exactly as reported.
    pub fn evidence(&self) -> &[EvidenceRef] {
        &self.evidence
    }

    pub fn class(&self) -> FailureClass {
        self.class
    }

    pub fn action(&self) -> RecoveryAction {
        self.action
    }

    /// Whether this child's output may count toward the parent's aggregation
    /// and ground a claim. False for a timed-out child, whose work was voided.
    pub fn contributed(&self) -> bool {
        self.contributed
    }

    /// Whether the child has finished — reported, or killed. A streaming child
    /// is not settled, so it owes no contract yet and accuses no one.
    pub fn settled(&self) -> bool {
        self.settled
    }

    pub fn killed(&self) -> Option<KillReason> {
        self.killed
    }

    pub fn note(&self) -> &str {
        &self.note
    }

    pub fn observed_at_ms(&self) -> u64 {
        self.observed_at_ms
    }
}
