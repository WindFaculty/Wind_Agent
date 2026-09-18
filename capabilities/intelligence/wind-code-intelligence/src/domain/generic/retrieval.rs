//! Evidence retrieval: invalidation on engine/editor/source change and
//! revalidation before a mutation (WA07.P5.T2).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::facts::{GenericFact, ProvenanceOrigin};

/// A change observed in an engine, editor or source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvidenceChange {
    pub change_id: String,
    pub origin: ProvenanceOrigin,
    /// The changed subject (scene/asset/document/source identity).
    pub subject: String,
    /// The new revision.
    pub revision: String,
}

impl EvidenceChange {
    pub fn new(
        change_id: impl Into<String>,
        origin: ProvenanceOrigin,
        subject: impl Into<String>,
        revision: impl Into<String>,
    ) -> Self {
        Self {
            change_id: change_id.into(),
            origin,
            subject: subject.into(),
            revision: revision.into(),
        }
    }
}

/// Evidence touched by one change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InvalidatedEvidence {
    pub change_id: String,
    pub fact_ids: Vec<String>,
}

/// Result of revalidating evidence before a mutation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE", tag = "state")]
pub enum RevalidationOutcome {
    Valid,
    Stale { expected: String, found: String },
}

impl RevalidationOutcome {
    pub const fn is_valid(&self) -> bool {
        matches!(self, RevalidationOutcome::Valid)
    }
}

/// In-memory evidence store with invalidation.
#[derive(Debug, Default, Clone)]
pub struct EvidenceInvalidator {
    facts: BTreeMap<String, GenericFact>,
    stale: BTreeSet<String>,
}

impl EvidenceInvalidator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, fact: GenericFact) {
        self.facts.insert(fact.fact_id.clone(), fact);
    }

    pub fn len(&self) -> usize {
        self.facts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.facts.is_empty()
    }

    pub fn get(&self, fact_id: &str) -> Option<&GenericFact> {
        self.facts.get(fact_id)
    }

    pub fn fact_ids(&self) -> Vec<&str> {
        self.facts.keys().map(String::as_str).collect()
    }

    pub fn is_stale(&self, fact_id: &str) -> bool {
        self.stale.contains(fact_id)
    }

    /// Invalidate every fact whose provenance is the changed origin/subject at
    /// a different revision.
    pub fn invalidate(&mut self, change: &EvidenceChange) -> InvalidatedEvidence {
        let mut fact_ids = Vec::new();
        for fact in self.facts.values() {
            if fact.provenance.origin == change.origin
                && fact.provenance.revision != change.revision
                && fact.subject == change.subject
            {
                self.stale.insert(fact.fact_id.clone());
                fact_ids.push(fact.fact_id.clone());
            }
        }
        fact_ids.sort();
        InvalidatedEvidence {
            change_id: change.change_id.clone(),
            fact_ids,
        }
    }

    /// Revalidate one fact before acting on it. A stale or unknown fact is
    /// never valid.
    pub fn revalidate(&self, fact_id: &str, revision: &str) -> RevalidationOutcome {
        let Some(fact) = self.facts.get(fact_id) else {
            return RevalidationOutcome::Stale {
                expected: revision.to_string(),
                found: String::new(),
            };
        };
        if self.is_stale(fact_id) || fact.provenance.revision != revision {
            return RevalidationOutcome::Stale {
                expected: revision.to_string(),
                found: fact.provenance.revision.clone(),
            };
        }
        RevalidationOutcome::Valid
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::generic::{EvidenceLevel, FactKind, GenericFact, Provenance};

    fn fact(id: &str, subject: &str, revision: &str) -> GenericFact {
        GenericFact::new(
            id,
            FactKind::Asset,
            subject,
            EvidenceLevel::L1,
            Provenance::new(ProvenanceOrigin::Editor, revision),
        )
        .unwrap()
    }

    #[test]
    fn a_change_invalidates_evidence_for_that_subject() {
        let mut store = EvidenceInvalidator::new();
        store.add(fact("f1", "Assets/Hero.fbx", "rev-1"));
        store.add(fact("f2", "Assets/Other.fbx", "rev-1"));
        let invalidated = store.invalidate(&EvidenceChange::new(
            "chg",
            ProvenanceOrigin::Editor,
            "Assets/Hero.fbx",
            "rev-2",
        ));
        assert_eq!(invalidated.fact_ids, vec!["f1".to_string()]);
        assert!(store.is_stale("f1"));
        assert!(!store.is_stale("f2"));
    }

    #[test]
    fn stale_evidence_never_revalidates() {
        let mut store = EvidenceInvalidator::new();
        store.add(fact("f1", "Assets/Hero.fbx", "rev-1"));
        store.invalidate(&EvidenceChange::new(
            "chg",
            ProvenanceOrigin::Editor,
            "Assets/Hero.fbx",
            "rev-2",
        ));
        assert!(!store.revalidate("f1", "rev-2").is_valid());
        assert!(matches!(
            store.revalidate("missing", "rev-1"),
            RevalidationOutcome::Stale { .. }
        ));
    }
}
