//! The verifier's input: raw child output **and** the parent's synthesis, in
//! one value that cannot be built from the synthesis alone (mechanism 1).
//!
//! Anthropic's `CitationAgent` "reads the raw documents AND the final report, so
//! it checks claims against ground truth instead of the lead agent's
//! recollection of it." That sentence is the whole requirement, and it has a
//! failure mode: a verifier handed only the synthesis can check that the report
//! is *internally consistent*, which is not the same thing at all. A child that
//! hallucinated and a parent that faithfully copied it produce a perfectly
//! self-consistent report. Nothing in that document contradicts anything.
//!
//! So the ordering of the ground truth and the report is the design, not a
//! convention:
//!
//! * [`ChildRecord`] is only constructible from a worker's own
//!   [`WorkerResult`](crate::tasks::contract::WorkerResult) or from a kill this
//!   join issued. Its artifacts and evidence are private and copied verbatim.
//! * [`VerifierInput`] has exactly one constructor, and it takes
//!   `&[ChildRecord]` — the raw side. There is no `VerifierInput::from_aggregation`,
//!   because there is no way to get from an [`Aggregation`] to a
//!   [`ChildRecord`].
//! * A claim in the aggregation that no raw artifact or evidence mentions is
//!   *reported* by [`VerifierInput::ungrounded_claims`], not merely absent. The
//!   type has a word for the failure and a caller can be made to read it.
//!
//! A voided child is still here. The verifier needs to see what was discarded as
//! much as what was kept — but a voided child's artifacts ground nothing, or
//! voiding would be a no-op the moment a discarded child was cited.

use super::aggregate::{Aggregation, Claim};
use super::record::ChildRecord;
use wind_kernel::TaskId;

/// What the raw child output says about one claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimGrounding {
    /// At least one live child artifact or evidence entry mentions the claim's
    /// anchor.
    Raw {
        /// Names and kinds of the artifacts that mention it.
        artifacts: Vec<String>,
        /// References of the evidence entries that mention it.
        evidence: Vec<String>,
    },
    /// Nothing the parent produced mentions it. This is the hallucination
    /// shape: a claim with no ground truth behind it.
    Ungrounded,
}

impl ClaimGrounding {
    pub fn is_grounded(&self) -> bool {
        matches!(self, ClaimGrounding::Raw { .. })
    }
}

/// Everything a verifier is allowed to read, and nothing else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifierInput {
    parent: TaskId,
    raw: Vec<ChildRecord>,
    aggregation: Aggregation,
}

impl VerifierInput {
    /// The only constructor. `raw` is the children's own output; it cannot be
    /// synthesised from `aggregation`, and passing the aggregation in place of
    /// it does not typecheck.
    pub fn build(parent: TaskId, raw: &[ChildRecord], aggregation: &Aggregation) -> Self {
        Self {
            parent,
            raw: raw.to_vec(),
            aggregation: aggregation.clone(),
        }
    }

    pub fn parent(&self) -> &TaskId {
        &self.parent
    }

    /// The children's own records, in stable roster order. Includes voided and
    /// failed children: a verifier that cannot see the failure is verifying a
    /// fiction.
    pub fn raw_children(&self) -> &[ChildRecord] {
        &self.raw
    }

    /// The parent's synthesis, for consistency checking. Never the only thing
    /// read.
    pub fn aggregation(&self) -> &Aggregation {
        &self.aggregation
    }

    /// What the raw child output says about one claim.
    ///
    /// Only records that *contributed* are searched. A killed child's artifacts
    /// are readable through [`VerifierInput::raw_children`] but support nothing,
    /// because a claim resting on output the join threw away is not grounded.
    pub fn grounding(&self, claim: &Claim) -> ClaimGrounding {
        let mut artifacts = Vec::new();
        let mut evidence = Vec::new();
        for record in self.raw.iter().filter(|record| record.contributed()) {
            for output in record.artifacts() {
                let mentioned = output.name == claim.anchored_on
                    || output.kind == claim.anchored_on
                    || output.content_hash == claim.anchored_on
                    || output.artifact_id.as_str() == claim.anchored_on;
                if mentioned {
                    artifacts.push(format!("{}:{}", output.name, output.artifact_id));
                }
            }
            for item in record.evidence() {
                if item.kind == claim.anchored_on || item.reference == claim.anchored_on {
                    evidence.push(format!("{}:{}", item.kind, item.reference));
                }
            }
        }
        if artifacts.is_empty() && evidence.is_empty() {
            return ClaimGrounding::Ungrounded;
        }
        ClaimGrounding::Raw {
            artifacts,
            evidence,
        }
    }

    /// Every claim in the parent's synthesis that the children's raw output
    /// does not support.
    ///
    /// A verifier that never calls this has not checked the one thing the
    /// synthesis cannot be trusted for.
    pub fn ungrounded_claims(&self) -> Vec<&Claim> {
        self.aggregation
            .claims()
            .iter()
            .filter(|claim| !self.grounding(claim).is_grounded())
            .collect()
    }
}
