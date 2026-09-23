//! Claim evidence model (WA07.P4.T3).
//!
//! A claim declares whether it is a fact, an estimate, an inference or an
//! explicit unknown, links to a source section/row and a revision, and carries
//! confidence for anything weaker than a fact. Contradictory sources are kept
//! side by side with an explanation instead of silently choosing one.

use serde::{Deserialize, Serialize};

use crate::error::ResearchError;
use crate::normalize::Quantity;

wind_kernel::string_enum!(
    /// Epistemic status of a claim.
    ClaimKind {
        Fact => "FACT",
        Estimate => "ESTIMATE",
        Inference => "INFERENCE",
        Unknown => "UNKNOWN",
    }
);

/// A precise citation into one source snapshot.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceRef {
    pub source_id: String,
    /// Section, row or anchor inside the snapshot.
    pub section: String,
    pub revision: u64,
}

impl SourceRef {
    pub fn new(source_id: impl Into<String>, section: impl Into<String>, revision: u64) -> Self {
        Self {
            source_id: source_id.into(),
            section: section.into(),
            revision,
        }
    }
}

/// One claim in a report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Claim {
    pub claim_id: String,
    pub kind: ClaimKind,
    /// Grouping key for contradiction detection (e.g. `revenue-2025`).
    pub topic: String,
    pub statement: String,
    #[serde(default)]
    pub value: Option<Quantity>,
    #[serde(default)]
    pub sources: Vec<SourceRef>,
    #[serde(default)]
    pub calculation_id: Option<String>,
    /// Confidence in parts per million; required for estimate/inference.
    #[serde(default)]
    pub confidence_ppm: u32,
    #[serde(default)]
    pub observed_at_ms: Option<u64>,
}

impl Claim {
    pub fn new(
        claim_id: impl Into<String>,
        kind: ClaimKind,
        topic: impl Into<String>,
        statement: impl Into<String>,
    ) -> Self {
        Self {
            claim_id: claim_id.into(),
            kind,
            topic: topic.into(),
            statement: statement.into(),
            value: None,
            sources: Vec::new(),
            calculation_id: None,
            confidence_ppm: 0,
            observed_at_ms: None,
        }
    }

    pub fn with_value(mut self, value: Quantity) -> Self {
        self.value = Some(value);
        self
    }

    pub fn with_source(mut self, source: SourceRef) -> Self {
        self.sources.push(source);
        self
    }

    pub fn with_confidence_ppm(mut self, confidence_ppm: u32) -> Self {
        self.confidence_ppm = confidence_ppm;
        self
    }

    pub fn with_calculation(mut self, calculation_id: impl Into<String>) -> Self {
        self.calculation_id = Some(calculation_id.into());
        self
    }

    pub fn with_observed_at_ms(mut self, observed_at_ms: u64) -> Self {
        self.observed_at_ms = Some(observed_at_ms);
        self
    }

    /// Structural validation: the evidence required by the claim kind.
    pub fn validate(&self) -> Result<(), ResearchError> {
        if self.claim_id.trim().is_empty() || self.statement.trim().is_empty() {
            return Err(ResearchError::Invalid(
                "claim needs an id and a statement".to_string(),
            ));
        }
        match self.kind {
            ClaimKind::Fact => {
                if self.sources.is_empty() {
                    return Err(ResearchError::UnsupportedFact {
                        claim: self.claim_id.clone(),
                    });
                }
            }
            ClaimKind::Estimate | ClaimKind::Inference => {
                if self.confidence_ppm == 0 {
                    return Err(ResearchError::MissingConfidence {
                        claim: self.claim_id.clone(),
                    });
                }
                if self.sources.is_empty() && self.calculation_id.is_none() {
                    return Err(ResearchError::UnsupportedFact {
                        claim: self.claim_id.clone(),
                    });
                }
            }
            ClaimKind::Unknown => {
                if self.confidence_ppm != 0 {
                    return Err(ResearchError::Invalid(
                        "unknown must not carry confidence".to_string(),
                    ));
                }
                if self.value.is_some() {
                    return Err(ResearchError::Invalid(
                        "unknown must not carry a value".to_string(),
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Two or more sources disagree; both claims are kept.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contradiction {
    pub topic: String,
    pub claim_ids: Vec<String>,
    pub explanation: String,
}

/// Find claims on the same topic whose normalized values disagree.
pub fn find_contradictions(claims: &[Claim]) -> Vec<Contradiction> {
    let mut topics: Vec<&str> = claims.iter().map(|claim| claim.topic.as_str()).collect();
    topics.sort_unstable();
    topics.dedup();

    let mut contradictions = Vec::new();
    for topic in topics {
        let on_topic: Vec<&Claim> = claims
            .iter()
            .filter(|claim| claim.topic == topic && claim.value.is_some())
            .collect();
        for (index, left) in on_topic.iter().enumerate() {
            for right in on_topic.iter().skip(index + 1) {
                let left_value = left.value.as_ref().expect("filtered on value");
                let right_value = right.value.as_ref().expect("filtered on value");
                let disagree = match left_value.approx_eq(right_value, 1e-6) {
                    Ok(equal) => !equal,
                    // Incomparable units are themselves a conflict to review.
                    Err(_) => true,
                };
                if disagree {
                    contradictions.push(Contradiction {
                        topic: topic.to_string(),
                        claim_ids: vec![left.claim_id.clone(), right.claim_id.clone()],
                        explanation: format!(
                            "{} and {} disagree on {topic}; both sources are kept for review",
                            left.claim_id, right.claim_id
                        ),
                    });
                }
            }
        }
    }
    contradictions
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::normalize::Unit;

    #[test]
    fn a_fact_without_a_source_is_rejected() {
        let claim = Claim::new("c1", ClaimKind::Fact, "t", "the sky is blue");
        assert!(matches!(
            claim.validate(),
            Err(ResearchError::UnsupportedFact { .. })
        ));
    }

    #[test]
    fn an_estimate_needs_confidence() {
        let claim = Claim::new("c2", ClaimKind::Estimate, "t", "roughly 10%");
        assert!(matches!(
            claim.validate(),
            Err(ResearchError::MissingConfidence { .. })
        ));
        assert!(claim.with_confidence_ppm(700_000).validate().is_err());
    }

    #[test]
    fn contradictory_values_are_kept_side_by_side() {
        let left = Claim::new("c_left", ClaimKind::Fact, "price", "10 C")
            .with_source(SourceRef::new("src_a", "row 1", 1))
            .with_value(Quantity::new(10.0, Unit::celsius()));
        let right = Claim::new("c_right", ClaimKind::Fact, "price", "80 F")
            .with_source(SourceRef::new("src_b", "row 2", 1))
            .with_value(Quantity::new(80.0, Unit::fahrenheit()));
        let contradictions = find_contradictions(&[left, right]);
        assert_eq!(contradictions.len(), 1);
        assert_eq!(contradictions[0].claim_ids.len(), 2);
    }
}
