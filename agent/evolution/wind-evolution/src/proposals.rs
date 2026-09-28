//! Proposals: structured requests the evolution loop raises instead of editing
//! protected code (WA09.P2.T1, P4).
//!
//! When a capability or integration is missing, the agent files a proposal with
//! evidence rather than fabricating a workaround. A proposal carries no
//! authority by itself; a human or a release process decides.
//!
//! **Nothing in this module has a caller outside its own `#[cfg(test)]` block.**
//! `ProposalBoard` is an in-memory `Vec` with no store behind it, so no agent
//! path currently files one. It is a specified shape, not a running queue.

use serde::{Deserialize, Serialize};
use wind_kernel::string_enum;

use crate::EvolutionError;

string_enum!(
    /// The three proposal shapes the evolution zone can raise.
    ProposalKind {
        IntegrationCandidate => "INTEGRATION_CANDIDATE",
        RuntimeFix => "RUNTIME_FIX",
        CapabilityGap => "CAPABILITY_GAP",
    }
);

string_enum!(
    /// Proposal lifecycle.
    ProposalStatus {
        Proposed => "PROPOSED",
        Accepted => "ACCEPTED",
        Dismissed => "DISMISSED",
    }
);

/// A proposed change with evidence and an owning capability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    pub id: String,
    pub kind: ProposalKind,
    pub title: String,
    pub target_capability: String,
    /// Evidence digests/references that justify the proposal.
    pub evidence: Vec<String>,
    pub status: ProposalStatus,
}

impl Proposal {
    fn validate(&self) -> Result<(), EvolutionError> {
        if self.id.trim().is_empty() || self.title.trim().is_empty() {
            return Err(EvolutionError::InvalidManifest {
                subject: "proposal".to_string(),
                detail: "id and title must not be empty".to_string(),
            });
        }
        if self.target_capability.trim().is_empty() {
            return Err(EvolutionError::InvalidManifest {
                subject: self.id.clone(),
                detail: "target_capability must not be empty".to_string(),
            });
        }
        if self.evidence.is_empty() {
            return Err(EvolutionError::InvalidManifest {
                subject: self.id.clone(),
                detail: "a proposal needs at least one evidence reference".to_string(),
            });
        }
        Ok(())
    }

    /// A capability gap discovered while generating a skill: the missing tool is
    /// the evidence, and the owning capability is named explicitly.
    pub fn capability_gap(
        id: impl Into<String>,
        target_capability: impl Into<String>,
        missing_tool: impl Into<String>,
    ) -> Self {
        let missing_tool = missing_tool.into();
        Self {
            id: id.into(),
            kind: ProposalKind::CapabilityGap,
            title: format!("missing capability for {missing_tool}"),
            target_capability: target_capability.into(),
            evidence: vec![format!("tool:{missing_tool}")],
            status: ProposalStatus::Proposed,
        }
    }

    /// A stable integration candidate raised by a repeatable external need.
    pub fn integration_candidate(
        id: impl Into<String>,
        target_capability: impl Into<String>,
        evidence: Vec<String>,
    ) -> Self {
        Self {
            id: id.into(),
            kind: ProposalKind::IntegrationCandidate,
            title: "candidate integration".to_string(),
            target_capability: target_capability.into(),
            evidence,
            status: ProposalStatus::Proposed,
        }
    }
}

/// An append-only board of proposals. Filing is idempotent by `id`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProposalBoard {
    proposals: Vec<Proposal>,
}

impl ProposalBoard {
    pub fn new() -> Self {
        Self::default()
    }

    /// File a proposal; a duplicate id is refused rather than silently replaced.
    pub fn propose(&mut self, proposal: Proposal) -> Result<(), EvolutionError> {
        proposal.validate()?;
        if self.proposals.iter().any(|entry| entry.id == proposal.id) {
            return Err(EvolutionError::NotEligible {
                subject: proposal.id,
                reason: "a proposal with this id already exists".to_string(),
            });
        }
        self.proposals.push(proposal);
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.proposals.len()
    }

    pub fn is_empty(&self) -> bool {
        self.proposals.is_empty()
    }

    pub fn open(&self) -> Vec<&Proposal> {
        self.proposals
            .iter()
            .filter(|entry| entry.status == ProposalStatus::Proposed)
            .collect()
    }

    pub fn get(&self, id: &str) -> Option<&Proposal> {
        self.proposals.iter().find(|entry| entry.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proposals_need_evidence_and_are_unique() {
        let mut board = ProposalBoard::new();
        board
            .propose(Proposal::capability_gap("p1", "execution", "editor.mutate"))
            .unwrap();
        assert_eq!(board.open().len(), 1);
        assert!(matches!(
            board.propose(Proposal::capability_gap("p1", "execution", "editor.mutate")),
            Err(EvolutionError::NotEligible { .. })
        ));
        let empty = Proposal {
            id: "p2".to_string(),
            kind: ProposalKind::RuntimeFix,
            title: "fix".to_string(),
            target_capability: "runtime".to_string(),
            evidence: vec![],
            status: ProposalStatus::Proposed,
        };
        assert!(board.propose(empty).is_err());
    }
}
