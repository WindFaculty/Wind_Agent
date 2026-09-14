//! P18.5/P18.6: LLM interpretation gate and architecture conflict resolution.
//!
//! The LLM may only interpret **deterministic evidence**:
//!
//! ```text
//! L1/L2 facts -> bounded evidence -> LLM interpretation
//!             -> L3 hypothesis -> provenance + confidence
//! ```
//!
//! An inference without supporting evidence is rejected, never stored as
//! architecture truth. When an L3 interpretation contradicts L1/L2 facts, the
//! higher authority wins and the interpretation is reported as
//! `Conflicted`/`Stale` — conflicts are never silently merged (P18.6).

use crate::evidence::{Evidence, EvidenceSet};

/// One LLM architecture hypothesis (P18.5). It carries the ids of the
/// deterministic evidence units that support it.
#[derive(Debug, Clone, PartialEq)]
pub struct ArchitectureInference {
    pub statement: String,
    pub confidence: f64,
    /// Evidence ids the interpretation is derived from.
    pub evidence: Vec<String>,
}

/// An accepted hypothesis, still L3 and still weaker than any L1/L2 fact.
#[derive(Debug, Clone, PartialEq)]
pub struct AcceptedInference {
    pub statement: String,
    pub confidence: f64,
    pub evidence: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InferenceRejection {
    /// `evidence` is empty: an unsupported architecture claim.
    NoEvidence,
    /// The inference cites evidence the runtime never produced.
    UnknownEvidence { id: String },
    /// Every cited unit is stale or has incomplete provenance.
    NoAuthoritativeEvidence,
}

impl InferenceRejection {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::NoEvidence => "no_evidence",
            Self::UnknownEvidence { .. } => "unknown_evidence",
            Self::NoAuthoritativeEvidence => "no_authoritative_evidence",
        }
    }
}

/// P18.5: accept an LLM interpretation only when it is grounded in evidence
/// the runtime actually holds.
pub fn validate_inference(
    inference: &ArchitectureInference,
    evidence: &EvidenceSet,
) -> Result<AcceptedInference, InferenceRejection> {
    if inference.evidence.is_empty() {
        return Err(InferenceRejection::NoEvidence);
    }
    let mut supportive: Vec<&Evidence> = Vec::new();
    for id in &inference.evidence {
        let Some(unit) = evidence.items().iter().find(|unit| unit.id() == id) else {
            return Err(InferenceRejection::UnknownEvidence { id: id.clone() });
        };
        if unit.is_authoritative() {
            supportive.push(unit);
        }
    }
    if supportive.is_empty() {
        return Err(InferenceRejection::NoAuthoritativeEvidence);
    }
    let confidence = if inference.confidence.is_finite() {
        inference.confidence.clamp(0.0, 1.0)
    } else {
        0.0
    };
    Ok(AcceptedInference {
        statement: inference.statement.clone(),
        confidence,
        evidence: inference.evidence.clone(),
    })
}

/// The status of one architecture claim after reconciliation (P18.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClaimStatus {
    /// The claim's own unit wins its subject and is fresh.
    Consistent,
    /// Stronger L1/L2 evidence on the same subject wins: the L3 claim is
    /// outdated.
    Conflicted,
    /// The claim's unit wins, but its content hash no longer matches: stale
    /// architecture knowledge.
    Stale,
}

impl ClaimStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Consistent => "consistent",
            Self::Conflicted => "conflicted",
            Self::Stale => "stale",
        }
    }
}

/// P18.6: the outcome of reconciling one claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimResolution {
    pub status: ClaimStatus,
    /// Evidence id that currently holds the subject.
    pub winner: String,
    /// Ids the winner overrides, deterministic order.
    pub overridden: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimError {
    /// The claim cites a unit the set does not contain.
    UnknownEvidence { id: String },
    /// The claim has no code subject (unknown provenance): nothing to
    /// reconcile.
    UnscopedSubject,
}

/// P18.6: reconcile one architecture claim against all evidence on its
/// subject. L1/L2 always beats L3; the loser is reported, never merged.
pub fn reconcile_claim(
    evidence: &EvidenceSet,
    claim_evidence_id: &str,
) -> Result<ClaimResolution, ClaimError> {
    let claim = evidence
        .items()
        .iter()
        .find(|unit| unit.id() == claim_evidence_id)
        .ok_or_else(|| ClaimError::UnknownEvidence {
            id: claim_evidence_id.to_string(),
        })?;
    let Some(subject) = claim.subject() else {
        return Err(ClaimError::UnscopedSubject);
    };
    let winner = evidence
        .winner_for(&subject)
        .ok_or(ClaimError::UnscopedSubject)?;
    let mut overridden: Vec<String> = evidence
        .items()
        .iter()
        .filter(|unit| unit.subject().as_ref() == Some(&subject) && unit.id() != winner.id())
        .map(|unit| unit.id().to_string())
        .collect();
    overridden.sort();
    overridden.dedup();
    let status = if winner.id() == claim_evidence_id {
        if winner.is_authoritative() {
            ClaimStatus::Consistent
        } else {
            ClaimStatus::Stale
        }
    } else {
        ClaimStatus::Conflicted
    };
    Ok(ClaimResolution {
        status,
        winner: winner.id().to_string(),
        overridden,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::{ContentHash, EvidenceKind, EvidenceSource, Provenance};

    fn hash(value: &str) -> ContentHash {
        ContentHash::new(value).unwrap()
    }

    fn unit(id: &str, source: EvidenceSource, payload: &str) -> Evidence {
        Evidence::new(
            id,
            EvidenceKind::Architecture,
            source,
            Provenance::complete("ws", "core/agent", hash("h1")),
            payload,
        )
    }

    fn inference(statement: &str, evidence: Vec<&str>, confidence: f64) -> ArchitectureInference {
        ArchitectureInference {
            statement: statement.to_string(),
            confidence,
            evidence: evidence.into_iter().map(str::to_string).collect(),
        }
    }

    #[test]
    fn inference_without_evidence_is_rejected() {
        let set = EvidenceSet::new();
        assert_eq!(
            validate_inference(&inference("agent owns the loop", vec![], 0.9), &set),
            Err(InferenceRejection::NoEvidence)
        );
    }

    #[test]
    fn inference_with_unknown_evidence_is_rejected() {
        let mut set = EvidenceSet::new();
        set.insert(unit("ev_l1", EvidenceSource::SourceAst, "fact"));
        assert_eq!(
            validate_inference(&inference("claim", vec!["ev_missing"], 0.8), &set),
            Err(InferenceRejection::UnknownEvidence {
                id: "ev_missing".to_string()
            })
        );
    }

    #[test]
    fn inference_on_stale_evidence_is_rejected() {
        let mut set = EvidenceSet::new();
        let stale = unit("ev_l1", EvidenceSource::SourceAst, "fact").revalidate(&hash("changed"));
        set.insert(stale);
        assert_eq!(
            validate_inference(&inference("claim", vec!["ev_l1"], 0.8), &set),
            Err(InferenceRejection::NoAuthoritativeEvidence)
        );
    }

    #[test]
    fn grounded_inference_is_accepted_with_bounded_confidence() {
        let mut set = EvidenceSet::new();
        set.insert(unit("ev_l1", EvidenceSource::SourceAst, "fact"));
        let accepted = validate_inference(&inference("claim", vec!["ev_l1"], 1.7), &set)
            .expect("grounded inference");
        assert_eq!(accepted.confidence, 1.0);
    }

    #[test]
    fn l1_fact_beats_the_l3_interpretation() {
        let mut set = EvidenceSet::new();
        set.insert(unit(
            "ev_l3",
            EvidenceSource::ArchitectureInference,
            "belongs to subsystem X",
        ));
        set.insert(unit("ev_l1", EvidenceSource::SourceAst, "belongs to Y"));
        let resolution = reconcile_claim(&set, "ev_l3").unwrap();
        assert_eq!(resolution.status, ClaimStatus::Conflicted);
        assert_eq!(resolution.winner, "ev_l1");
        assert_eq!(resolution.overridden, vec!["ev_l3"]);
    }

    #[test]
    fn fresh_l3_claim_is_consistent_and_stale_l3_is_reported() {
        let mut set = EvidenceSet::new();
        set.insert(unit(
            "ev_l3",
            EvidenceSource::ArchitectureInference,
            "belongs to X",
        ));
        assert_eq!(
            reconcile_claim(&set, "ev_l3").unwrap().status,
            ClaimStatus::Consistent
        );

        let mut stale = EvidenceSet::new();
        stale.insert(
            unit(
                "ev_l3",
                EvidenceSource::ArchitectureInference,
                "belongs to X",
            )
            .revalidate(&hash("changed")),
        );
        let resolution = reconcile_claim(&stale, "ev_l3").unwrap();
        assert_eq!(resolution.status, ClaimStatus::Stale);
        assert_eq!(resolution.winner, "ev_l3");
    }
}
