//! L2 generic relation records across engine and research domains.

use serde::{Deserialize, Serialize};

use super::facts::{Confidence, Provenance};
use super::EvidenceError;

wind_kernel::string_enum!(
    /// Relation kinds across engine and research domains.
    GenericRelationKind {
        Reference => "REFERENCE",
        Hierarchy => "HIERARCHY",
        Dependency => "DEPENDENCY",
        Citation => "CITATION",
        TimeSeries => "TIME_SERIES",
    }
);

/// One directed relation between two generic facts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GenericRelation {
    pub relation_id: String,
    pub from_fact: String,
    pub to_fact: String,
    pub kind: GenericRelationKind,
    pub provenance: Provenance,
    #[serde(default)]
    pub confidence: Confidence,
}

impl GenericRelation {
    pub fn new(
        relation_id: impl Into<String>,
        from_fact: impl Into<String>,
        to_fact: impl Into<String>,
        kind: GenericRelationKind,
        provenance: Provenance,
    ) -> Self {
        Self {
            relation_id: relation_id.into(),
            from_fact: from_fact.into(),
            to_fact: to_fact.into(),
            kind,
            provenance,
            confidence: Confidence::certain(),
        }
    }

    pub fn with_confidence(mut self, confidence: Confidence) -> Self {
        self.confidence = confidence;
        self
    }

    pub fn validate(&self) -> Result<(), EvidenceError> {
        if self.from_fact.trim().is_empty()
            || self.to_fact.trim().is_empty()
            || self.from_fact == self.to_fact
        {
            return Err(EvidenceError::InvalidRelation(self.relation_id.clone()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::generic::ProvenanceOrigin;

    #[test]
    fn a_relation_needs_two_distinct_endpoints() {
        let provenance = Provenance::new(ProvenanceOrigin::Editor, "rev-1");
        let relation = GenericRelation::new(
            "r1",
            "fact_a",
            "fact_a",
            GenericRelationKind::Reference,
            provenance,
        );
        assert!(matches!(
            relation.validate(),
            Err(EvidenceError::InvalidRelation(_))
        ));
    }
}
