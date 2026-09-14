//! P16.1/P16.2 evidence units, conflict resolution and deterministic ordering.

use super::{Authority, ContentHash, EvidenceSource, Freshness, Provenance};
use std::cmp::Ordering;
use std::collections::BTreeMap;

/// What one evidence unit asserts. The vocabulary follows the P17 fact and
/// relation model so L1/L2/L3 can share one unit type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EvidenceKind {
    File,
    Symbol,
    Import,
    Test,
    Config,
    Documentation,
    Relation,
    Architecture,
    Runtime,
    Verification,
}

impl EvidenceKind {
    pub const ALL: [Self; 10] = [
        Self::File,
        Self::Symbol,
        Self::Import,
        Self::Test,
        Self::Config,
        Self::Documentation,
        Self::Relation,
        Self::Architecture,
        Self::Runtime,
        Self::Verification,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Symbol => "symbol",
            Self::Import => "import",
            Self::Test => "test",
            Self::Config => "config",
            Self::Documentation => "documentation",
            Self::Relation => "relation",
            Self::Architecture => "architecture",
            Self::Runtime => "runtime",
            Self::Verification => "verification",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|kind| kind.as_str() == value)
    }
}

/// The subject a piece of evidence is about: kind plus normalized location.
/// Two units with the same subject compete; units with different subjects
/// never conflict.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EvidenceSubject {
    pub kind: EvidenceKind,
    pub path: String,
    pub symbol: Option<String>,
}

/// One curated unit of context evidence (P16.1).
///
/// ```text
/// id         stable identity for this unit
/// kind       what is asserted
/// source     where it came from (fixed precedence)
/// authority  L1 > L2 > L3, derived from `source`
/// confidence 0.0 ..= 1.0
/// freshness  fresh / stale / unknown against a content hash
/// provenance workspace + path + content hash (+ optional symbol/range/reason)
/// payload    the claim itself
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct Evidence {
    id: String,
    kind: EvidenceKind,
    source: EvidenceSource,
    confidence: f64,
    freshness: Freshness,
    provenance: Provenance,
    payload: String,
}

impl Evidence {
    /// Build evidence from the source and provenance the runtime observed.
    /// Confidence starts at `1.0`; freshness follows the provenance hash.
    pub fn new(
        id: impl Into<String>,
        kind: EvidenceKind,
        source: EvidenceSource,
        provenance: Provenance,
        payload: impl Into<String>,
    ) -> Self {
        let freshness = Freshness::for_provenance(&provenance);
        Self {
            id: id.into(),
            kind,
            source,
            confidence: 1.0,
            freshness,
            provenance,
            payload: payload.into(),
        }
    }

    /// Set the confidence, clamped to `0.0 ..= 1.0` (non-finite values become
    /// `0.0`).
    pub fn with_confidence(mut self, confidence: f64) -> Self {
        self.confidence = if confidence.is_finite() {
            confidence.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn kind(&self) -> EvidenceKind {
        self.kind
    }

    pub fn source(&self) -> EvidenceSource {
        self.source
    }

    /// The fixed intelligence level derived from the source (P16.1).
    pub fn authority(&self) -> Authority {
        self.source.authority()
    }

    pub fn confidence(&self) -> f64 {
        self.confidence
    }

    pub fn freshness(&self) -> &Freshness {
        &self.freshness
    }

    pub fn provenance(&self) -> &Provenance {
        &self.provenance
    }

    pub fn payload(&self) -> &str {
        &self.payload
    }

    /// The subject this unit competes on, when it has a code location.
    pub fn subject(&self) -> Option<EvidenceSubject> {
        let path = self.provenance.normalized_path()?;
        Some(EvidenceSubject {
            kind: self.kind,
            path,
            symbol: self.provenance.normalized_symbol(),
        })
    }

    /// P16.2: only evidence with complete provenance and a fresh hash can
    /// become authoritative context. Unknown provenance never qualifies.
    pub fn is_authoritative(&self) -> bool {
        self.provenance.is_complete() && self.freshness.is_fresh()
    }

    /// Re-check the captured hash against the current workspace revision.
    /// A different hash marks the evidence stale (P16.2).
    pub fn revalidate(&self, current: &ContentHash) -> Self {
        let freshness = match self.provenance.content_hash.as_ref() {
            Some(captured) if captured == current => Freshness::Fresh {
                hash: current.clone(),
            },
            Some(captured) => Freshness::Stale {
                captured: captured.clone(),
                current: current.clone(),
            },
            None => Freshness::Unknown,
        };
        let mut revalidated = self.clone();
        revalidated.freshness = freshness;
        revalidated
    }

    /// Strength order used by conflict resolution (P16.1/P18.6): authority,
    /// then source precedence, then confidence, then a deterministic id
    /// tie-break (the lexicographically smaller id wins).
    pub fn is_stronger_than(&self, other: &Self) -> bool {
        self.strength_cmp(other) == Ordering::Greater
    }

    fn strength_cmp(&self, other: &Self) -> Ordering {
        self.authority()
            .rank()
            .cmp(&other.authority().rank())
            .then_with(|| self.source.rank().cmp(&other.source.rank()))
            .then_with(|| self.confidence.total_cmp(&other.confidence))
            .then_with(|| other.id.cmp(&self.id))
    }

    fn deterministic_cmp(&self, other: &Self) -> Ordering {
        self.strength_cmp(other)
            .then_with(|| self.id.cmp(&other.id))
            .then_with(|| self.payload.cmp(&other.payload))
    }
}

/// The resolved winner of one subject plus the conflicting units it overrides.
#[derive(Debug, Clone, PartialEq)]
pub struct EvidenceResolution<'a> {
    pub subject: EvidenceSubject,
    pub winner: &'a Evidence,
    /// Conflicting evidence the winner overrides, strongest first.
    pub overridden: Vec<&'a Evidence>,
}

/// What happened to one inserted unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceOutcome {
    /// Stored and currently wins its subject.
    Kept,
    /// Stored, but stronger evidence on the same subject already won.
    Overridden,
    /// Stored without a code subject; it can never win a conflict.
    Unscoped,
}

/// A deterministic collection of evidence units (P16.2). Insertion order
/// never matters: resolution and rendering are always the canonical order.
#[derive(Debug, Clone, Default)]
pub struct EvidenceSet {
    items: Vec<Evidence>,
}

impl EvidenceSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn items(&self) -> &[Evidence] {
        &self.items
    }

    /// Store one unit and report whether it currently wins its subject.
    pub fn insert(&mut self, evidence: Evidence) -> EvidenceOutcome {
        let outcome = match evidence.subject() {
            None => EvidenceOutcome::Unscoped,
            Some(subject) => {
                let dominated = self.items.iter().any(|existing| {
                    existing.subject().as_ref() == Some(&subject)
                        && existing.strength_cmp(&evidence) == Ordering::Greater
                });
                if dominated {
                    EvidenceOutcome::Overridden
                } else {
                    EvidenceOutcome::Kept
                }
            }
        };
        self.items.push(evidence);
        outcome
    }

    /// All units in deterministic order: strongest first.
    pub fn ordered(&self) -> Vec<&Evidence> {
        let mut items: Vec<&Evidence> = self.items.iter().collect();
        items.sort_by(|a, b| b.deterministic_cmp(a));
        items
    }

    /// One resolution per subject, subjects in canonical order. A subject
    /// whose strongest unit is stale or has incomplete provenance is still
    /// reported here; [`Self::authoritative`] filters it out.
    pub fn resolutions(&self) -> Vec<EvidenceResolution<'_>> {
        let mut grouped: BTreeMap<EvidenceSubject, Vec<&Evidence>> = BTreeMap::new();
        for item in &self.items {
            if let Some(subject) = item.subject() {
                grouped.entry(subject).or_default().push(item);
            }
        }
        let mut resolutions: Vec<EvidenceResolution<'_>> = grouped
            .into_iter()
            .map(|(subject, mut members)| {
                members.sort_by(|a, b| b.deterministic_cmp(a));
                let winner = members[0];
                let overridden = members[1..].to_vec();
                EvidenceResolution {
                    subject,
                    winner,
                    overridden,
                }
            })
            .collect();
        resolutions.sort_by(|a, b| a.subject.cmp(&b.subject));
        resolutions
    }

    /// The winner of one subject, if any.
    pub fn winner_for(&self, subject: &EvidenceSubject) -> Option<&Evidence> {
        self.items
            .iter()
            .filter(|item| item.subject().as_ref() == Some(subject))
            .max_by(|a, b| a.strength_cmp(b))
    }

    /// The evidence that may enter a context pack: conflict winners that are
    /// fresh and carry complete provenance (P16.2), strongest first. Stale,
    /// conflicted or unknown-provenance units are never returned.
    pub fn authoritative(&self) -> Vec<&Evidence> {
        let mut winners: Vec<&Evidence> = self
            .resolutions()
            .into_iter()
            .map(|resolution| resolution.winner)
            .filter(|winner| winner.is_authoritative())
            .collect();
        winners.sort_by(|a, b| b.deterministic_cmp(a));
        winners
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::Provenance;

    fn hash(value: &str) -> ContentHash {
        ContentHash::new(value).unwrap()
    }

    fn code_evidence(
        id: &str,
        kind: EvidenceKind,
        source: EvidenceSource,
        path: &str,
        payload: &str,
    ) -> Evidence {
        Evidence::new(
            id,
            kind,
            source,
            Provenance::complete("workspace", path, hash("e7f1")),
            payload,
        )
    }

    #[test]
    fn authority_is_derived_from_the_source() {
        let l1 = code_evidence(
            "a",
            EvidenceKind::File,
            EvidenceSource::SourceAst,
            "a.rs",
            "x",
        );
        assert_eq!(l1.authority(), Authority::L1);
        assert!(l1.is_authoritative());

        let l3 = code_evidence(
            "b",
            EvidenceKind::File,
            EvidenceSource::ArchitectureInference,
            "a.rs",
            "x",
        );
        assert_eq!(l3.authority(), Authority::L3);
    }

    #[test]
    fn incomplete_provenance_is_never_authoritative() {
        let evidence = Evidence::new(
            "inference",
            EvidenceKind::Architecture,
            EvidenceSource::LlmInference,
            Provenance::unknown(),
            "the agent owns the loop",
        );
        assert!(!evidence.is_authoritative());
        assert_eq!(evidence.subject(), None);
    }

    #[test]
    fn stale_hash_is_not_authoritative() {
        let evidence = code_evidence(
            "a",
            EvidenceKind::File,
            EvidenceSource::SourceAst,
            "src/lib.rs",
            "fn main()",
        )
        .revalidate(&hash("changed"));
        assert!(evidence.freshness().is_stale());
        assert!(!evidence.is_authoritative());
    }

    #[test]
    fn conflict_winner_is_independent_of_insertion_order() {
        let subject = EvidenceSubject {
            kind: EvidenceKind::Architecture,
            path: "core/agent".to_string(),
            symbol: None,
        };
        let l1 = Evidence::new(
            "l1",
            EvidenceKind::Architecture,
            EvidenceSource::SourceAst,
            Provenance::complete("ws", "core/agent", hash("h1")),
            "belongs to Y",
        );
        let l3 = Evidence::new(
            "l3",
            EvidenceKind::Architecture,
            EvidenceSource::ArchitectureInference,
            Provenance::complete("ws", "core/agent", hash("h2")),
            "belongs to X",
        );
        for (first, second) in [(&l3, &l1), (&l1, &l3)] {
            let mut set = EvidenceSet::new();
            set.insert(first.clone());
            set.insert(second.clone());
            assert_eq!(
                set.winner_for(&subject).map(Evidence::id),
                Some("l1"),
                "L1 evidence must win over conflicting L3 evidence"
            );
        }
    }

    #[test]
    fn deterministic_ordering_ignores_insertion_order() {
        let l1 = code_evidence(
            "a",
            EvidenceKind::File,
            EvidenceSource::SourceAst,
            "a.rs",
            "A",
        );
        let l2 = code_evidence(
            "c",
            EvidenceKind::Relation,
            EvidenceSource::StaticRelation,
            "b.rs",
            "B",
        );
        let l3 = code_evidence(
            "b",
            EvidenceKind::Architecture,
            EvidenceSource::ArchitectureInference,
            "c.rs",
            "C",
        );

        let mut first = EvidenceSet::new();
        first.insert(l1.clone());
        first.insert(l2.clone());
        first.insert(l3.clone());
        let mut second = EvidenceSet::new();
        second.insert(l3);
        second.insert(l1);
        second.insert(l2);

        let ids = |set: &EvidenceSet| -> Vec<String> {
            set.ordered()
                .into_iter()
                .map(|evidence| evidence.id().to_string())
                .collect()
        };
        assert_eq!(ids(&first), ids(&second));
        assert_eq!(ids(&first), vec!["a", "c", "b"], "L1, L2, L3");
    }
}
