//! L1/L3 generic fact records with provenance and confidence.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::EvidenceError;

/// Evidence level. L3 inferred structure must always carry provenance and
/// confidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EvidenceLevel {
    L1,
    L2,
    L3,
}

wind_kernel::string_enum!(
    /// What a generic fact describes.
    FactKind {
        Scene => "SCENE",
        Object => "OBJECT",
        Component => "COMPONENT",
        Asset => "ASSET",
        Document => "DOCUMENT",
        Page => "PAGE",
        Table => "TABLE",
        Source => "SOURCE",
    }
);

wind_kernel::string_enum!(
    /// Where a fact came from.
    ProvenanceOrigin {
        Engine => "ENGINE",
        Editor => "EDITOR",
        Source => "SOURCE",
        Tool => "TOOL",
        Derived => "DERIVED",
    }
);

/// Confidence in parts per million (0..=1_000_000).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Confidence(u32);

impl Confidence {
    pub const MAX: u32 = 1_000_000;

    pub fn new(ppm: u32) -> Result<Self, EvidenceError> {
        if ppm > Self::MAX {
            return Err(EvidenceError::ConfidenceOutOfRange(ppm));
        }
        Ok(Self(ppm))
    }

    pub fn certain() -> Self {
        Self(Self::MAX)
    }

    pub fn ppm(self) -> u32 {
        self.0
    }

    pub const fn is_zero(self) -> bool {
        self.0 == 0
    }
}

impl Default for Confidence {
    fn default() -> Self {
        Self::certain()
    }
}

/// Provenance of a fact or relation: which system observed it, at which
/// revision, and optionally the engine/source digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provenance {
    pub origin: ProvenanceOrigin,
    pub revision: String,
    #[serde(default)]
    pub engine: Option<String>,
    #[serde(default)]
    pub source_hash: Option<String>,
    #[serde(default)]
    pub detail: String,
}

impl Provenance {
    pub fn new(origin: ProvenanceOrigin, revision: impl Into<String>) -> Self {
        Self {
            origin,
            revision: revision.into(),
            engine: None,
            source_hash: None,
            detail: String::new(),
        }
    }

    pub fn with_engine(mut self, engine: impl Into<String>) -> Self {
        self.engine = Some(engine.into());
        self
    }

    pub fn with_source_hash(mut self, hash: impl Into<String>) -> Self {
        self.source_hash = Some(hash.into());
        self
    }

    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = detail.into();
        self
    }
}

/// One generic fact across an engine or research domain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GenericFact {
    pub fact_id: String,
    pub kind: FactKind,
    /// Canonical subject (scene/object/asset/document/source identity).
    pub subject: String,
    pub level: EvidenceLevel,
    #[serde(default)]
    pub attributes: BTreeMap<String, String>,
    pub provenance: Provenance,
    #[serde(default)]
    pub confidence: Confidence,
}

impl GenericFact {
    pub fn new(
        fact_id: impl Into<String>,
        kind: FactKind,
        subject: impl Into<String>,
        level: EvidenceLevel,
        provenance: Provenance,
    ) -> Result<Self, EvidenceError> {
        let subject = subject.into();
        if subject.trim().is_empty() {
            return Err(EvidenceError::EmptySubject(fact_id.into()));
        }
        Ok(Self {
            fact_id: fact_id.into(),
            kind,
            subject,
            level,
            attributes: BTreeMap::new(),
            provenance,
            confidence: Confidence::certain(),
        })
    }

    pub fn with_attribute(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.attributes.insert(key.into(), value.into());
        self
    }

    pub fn with_confidence(mut self, confidence: Confidence) -> Self {
        self.confidence = confidence;
        self
    }

    /// Validate the level's provenance/confidence contract.
    pub fn validate(&self) -> Result<(), EvidenceError> {
        if self.subject.trim().is_empty() {
            return Err(EvidenceError::EmptySubject(self.fact_id.clone()));
        }
        if self.level == EvidenceLevel::L3
            && (self.provenance.revision.trim().is_empty() || self.confidence.is_zero())
        {
            return Err(EvidenceError::MissingProvenance(self.fact_id.clone()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provenance() -> Provenance {
        Provenance::new(ProvenanceOrigin::Engine, "rev-1").with_engine("2021.3.42f1")
    }

    #[test]
    fn an_l3_inference_needs_provenance_and_confidence() {
        let mut fact = GenericFact::new(
            "f1",
            FactKind::Object,
            "Main/Player",
            EvidenceLevel::L3,
            provenance(),
        )
        .unwrap();
        fact.confidence = Confidence::new(0).unwrap();
        assert!(matches!(
            fact.validate(),
            Err(EvidenceError::MissingProvenance(_))
        ));
        fact.confidence = Confidence::new(700_000).unwrap();
        assert!(fact.validate().is_ok());
    }

    #[test]
    fn confidence_is_bounded() {
        assert!(Confidence::new(1_000_000).is_ok());
        assert_eq!(
            Confidence::new(1_000_001),
            Err(EvidenceError::ConfidenceOutOfRange(1_000_001))
        );
    }
}
