//! The parent's own synthesis of what its children returned.
//!
//! [`Aggregation`] is the *lead agent's report*: which contracts are
//! satisfied, which claims it is making, what it spent, which optional inputs it
//! never got. It is a legitimate object and the parent genuinely needs one —
//! but on its own it is not evidence, and the single most important property of
//! this type is that nothing can mistake it for evidence.
//!
//! Every field here is derived *from* the children's raw records, and the
//! aggregation is a strictly lossy view of them. That is why the verifier does
//! not read this: see [`super::verifier`].
//!
//! A child's `SUCCEEDED` is a claim, and the claim is checked here before it
//! is allowed to become a pass candidate. A child that reports success without
//! producing a required output has not succeeded, and the gap is recorded as a
//! [`MissingContract`] with the reason, so the parent fails loudly instead of
//! aggregating a hole.

use super::record::ChildRecord;
use crate::tasks::contract::{WorkerOutput, WorkerStatus};
use wind_kernel::TaskId;

/// One assertion the parent makes in its synthesis.
///
/// `anchored_on` is what the claim is *about* — an artifact name, an evidence
/// reference, a check name — and it is the key the verifier looks for in the
/// raw child output. `asserted_by` names the child the parent credits, or is
/// `None` when the parent asserted it on its own authority. A claim with no
/// matching raw artifact anywhere is exactly the hallucination that a
/// verifier-reading-only-the-synthesis cannot catch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    pub text: String,
    pub anchored_on: String,
    pub asserted_by: Option<TaskId>,
}

impl Claim {
    pub fn from_child(
        text: impl Into<String>,
        anchored_on: impl Into<String>,
        child: TaskId,
    ) -> Self {
        Self {
            text: text.into(),
            anchored_on: anchored_on.into(),
            asserted_by: Some(child),
        }
    }

    /// A claim the parent invented. Legal to write, and the verifier will call
    /// it out unless the raw output backs it.
    pub fn invented(text: impl Into<String>, anchored_on: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            anchored_on: anchored_on.into(),
            asserted_by: None,
        }
    }
}

/// Why a required output never arrived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingReason {
    /// The child reported success but did not produce this output. A broken
    /// claim: the child's report and its artifacts disagree.
    ClaimUnsupported,
    /// The child is required and it went silent (`Unknown`). Never a pass.
    RequiredProducerUnknown,
    /// The child is required, it failed, and no attempts remain.
    RequiredProducerFailed,
    /// The child is required, it was cancelled, and no attempts remain.
    RequiredProducerCancelled,
    /// The child itself asked to escalate.
    Escalated,
}

impl MissingReason {
    pub fn as_str(self) -> &'static str {
        match self {
            MissingReason::ClaimUnsupported => "claim unsupported by the child's output",
            MissingReason::RequiredProducerUnknown => "required producer is UNKNOWN",
            MissingReason::RequiredProducerFailed => {
                "required producer failed and is out of attempts"
            }
            MissingReason::RequiredProducerCancelled => "required producer was cancelled",
            MissingReason::Escalated => "required producer escalated",
        }
    }
}

/// A required output the parent does not have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingContract {
    pub task_id: TaskId,
    /// Stable roster position, so the report is reproducible.
    pub index: usize,
    pub contract: String,
    pub status: WorkerStatus,
    pub reason: String,
}

/// What the parent has, and what it is claiming.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Aggregation {
    parent: TaskId,
    claims: Vec<Claim>,
    missing: Vec<MissingContract>,
    absent: Vec<TaskId>,
    voided: Vec<TaskId>,
    artifacts: usize,
    bytes: u64,
}

impl Aggregation {
    /// Fold the children's raw records into the parent's view of them.
    ///
    /// The roster is `(task, required, declared_absent, contracts)`.
    /// `declared_absent` is the parent's own statement that this producer does
    /// not exist in this run; without it, an optional child that is merely
    /// still running would be indistinguishable from one that was never
    /// scheduled, and the difference is the whole point of listing it.
    ///
    /// Only records that *contributed* count: a child killed on a timeout is
    /// still listed (the verifier reads it) but it satisfies no contract and
    /// adds no artifact. That is the whole point of voiding — a half-finished
    /// child must be invisible to the parent, not merely labelled.
    pub fn fold(
        parent: TaskId,
        roster: &[(TaskId, bool, bool, Vec<String>)],
        records: &[ChildRecord],
    ) -> Self {
        let mut missing = Vec::new();
        let mut absent = Vec::new();
        let mut voided = Vec::new();
        let mut artifacts = 0;
        let mut bytes = 0;

        for (index, (task_id, required, _, contracts)) in roster.iter().enumerate() {
            let Some(record) = records.iter().find(|record| record.task_id() == task_id) else {
                // No record yet: the child is still running, which is not a gap.
                continue;
            };
            if !record.contributed() {
                voided.push(task_id.clone());
                if *required {
                    missing.push(gap(
                        task_id.clone(),
                        index,
                        "*",
                        WorkerStatus::Unknown,
                        format!(
                            "{} contributed nothing: {}",
                            record.task_id(),
                            record.note()
                        ),
                    ));
                }
                continue;
            }
            artifacts += record.artifacts().len();
            bytes += record
                .artifacts()
                .iter()
                .map(|output| output.bytes)
                .sum::<u64>();

            if !record.settled() {
                // A child still streaming has made no claim. Its bytes are
                // visible, its contract is not yet due, and nothing about it may
                // be held against it — a child halfway through writing a file
                // has not lied about it.
                continue;
            }
            let satisfied: Vec<&WorkerOutput> = record.artifacts().iter().collect();
            for contract in contracts {
                if satisfied.iter().any(|output| output.name == *contract) {
                    continue;
                }
                if !*required {
                    continue;
                }
                let reason = match record.status() {
                    WorkerStatus::Succeeded | WorkerStatus::Partial => {
                        MissingReason::ClaimUnsupported
                    }
                    WorkerStatus::Unknown => MissingReason::RequiredProducerUnknown,
                    WorkerStatus::Failed => MissingReason::RequiredProducerFailed,
                    WorkerStatus::Cancelled => MissingReason::RequiredProducerCancelled,
                };
                missing.push(gap(
                    task_id.clone(),
                    index,
                    contract,
                    record.status(),
                    format!(
                        "{} did not produce {contract}: {}",
                        record.task_id(),
                        reason.as_str()
                    ),
                ));
            }
            if matches!(
                record.action(),
                crate::tasks::contract::RecoveryAction::Escalate
            ) && *required
            {
                missing.push(gap(
                    task_id.clone(),
                    index,
                    "*",
                    record.status(),
                    format!("{} escalated", record.task_id()),
                ));
            }
        }

        // Optional inputs the parent asked for and never received. Tolerated by
        // construction: they are listed so the operator can see what the run
        // did *not* have, and they never block.
        for (task_id, _, declared_absent, _) in roster {
            if !*declared_absent {
                continue;
            }
            if records.iter().any(|record| record.task_id() == task_id) {
                continue;
            }
            absent.push(task_id.clone());
        }

        Aggregation {
            parent,
            claims: Vec::new(),
            missing,
            absent,
            voided,
            artifacts,
            bytes,
        }
    }

    /// Attach the parent's own claims. Separate from the fold because the
    /// claims are the parent's *narrative* and the rest is arithmetic.
    pub fn with_claims(mut self, claims: Vec<Claim>) -> Self {
        self.claims = claims;
        self
    }

    pub fn parent(&self) -> &TaskId {
        &self.parent
    }

    pub fn claims(&self) -> &[Claim] {
        &self.claims
    }

    /// Required outputs the parent does not have. Non-empty means the parent
    /// may not be verified as a pass.
    pub fn missing_required(&self) -> &[MissingContract] {
        &self.missing
    }

    /// Optional producers that never appeared. Tolerated, recorded.
    pub fn absent_optional(&self) -> &[TaskId] {
        &self.absent
    }

    /// Children whose output was voided by a timeout.
    pub fn voided(&self) -> &[TaskId] {
        &self.voided
    }

    /// How many artifacts the *contributing* children produced.
    pub fn artifact_count(&self) -> usize {
        self.artifacts
    }

    /// Artifact bytes rolled up across contributing children.
    pub fn artifact_bytes(&self) -> u64 {
        self.bytes
    }
}

fn gap(
    task_id: TaskId,
    index: usize,
    contract: &str,
    status: WorkerStatus,
    reason: String,
) -> MissingContract {
    MissingContract {
        task_id,
        index,
        contract: contract.to_string(),
        status,
        reason,
    }
}
