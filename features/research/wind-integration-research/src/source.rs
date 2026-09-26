//! Source records with provenance (WA07.P4.T1).
//!
//! A source records URL/provider, retrieval time, an optional publication time
//! (never fabricated when the source does not state one), a SHA-256 snapshot,
//! the extraction text and access/license metadata.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::ResearchError;

/// Deterministic SHA-256 hex digest of a snapshot.
pub fn sha256_hex(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    let digest = hasher.finalize();
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// One ingested source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceRecord {
    pub source_id: String,
    pub url: String,
    pub provider: String,
    /// When the connector retrieved the snapshot (epoch ms).
    pub retrieved_at_ms: u64,
    /// Publication time only when the source states it; `None` means unknown
    /// and is never filled in with a guess.
    #[serde(default)]
    pub publication_time_ms: Option<u64>,
    pub snapshot_sha256: String,
    pub extraction: String,
    #[serde(default)]
    pub license: Option<String>,
}

impl SourceRecord {
    /// Capture a snapshot, computing the content hash from the extraction.
    #[allow(clippy::too_many_arguments)]
    pub fn capture(
        source_id: impl Into<String>,
        url: impl Into<String>,
        provider: impl Into<String>,
        retrieved_at_ms: u64,
        publication_time_ms: Option<u64>,
        extraction: impl Into<String>,
        license: Option<String>,
    ) -> Result<Self, ResearchError> {
        let source_id = source_id.into();
        let url = url.into();
        let provider = provider.into();
        let extraction = extraction.into();
        if source_id.trim().is_empty() {
            return Err(ResearchError::Invalid("source_id is empty".to_string()));
        }
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err(ResearchError::Invalid(format!(
                "url {url:?} is not http(s)"
            )));
        }
        if provider.trim().is_empty() {
            return Err(ResearchError::Invalid("provider is empty".to_string()));
        }
        let snapshot_sha256 = sha256_hex(&extraction);
        Ok(Self {
            source_id,
            url,
            provider,
            retrieved_at_ms,
            publication_time_ms,
            snapshot_sha256,
            extraction,
            license,
        })
    }

    /// Whether the source states its publication time.
    pub fn publication_known(&self) -> bool {
        self.publication_time_ms.is_some()
    }

    /// A precise observation earns `Fact`; a source of unknown age can only be
    /// `Estimate` or weaker.
    pub fn supports_fact(&self) -> bool {
        self.publication_known()
    }

    /// Verify the stored snapshot against a re-read extraction.
    pub fn matches_snapshot(&self, extraction: &str) -> bool {
        sha256_hex(extraction) == self.snapshot_sha256
    }
}

/// A deterministic source corpus.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SourceLedger {
    sources: BTreeMap<String, SourceRecord>,
}

impl SourceLedger {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, source: SourceRecord) {
        self.sources.insert(source.source_id.clone(), source);
    }

    pub fn contains(&self, source_id: &str) -> bool {
        self.sources.contains_key(source_id)
    }

    pub fn get(&self, source_id: &str) -> Option<&SourceRecord> {
        self.sources.get(source_id)
    }

    pub fn len(&self) -> usize {
        self.sources.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &SourceRecord> {
        self.sources.values()
    }
}

impl FromIterator<SourceRecord> for SourceLedger {
    fn from_iter<T: IntoIterator<Item = SourceRecord>>(sources: T) -> Self {
        let mut ledger = Self::new();
        for source in sources {
            ledger.add(source);
        }
        ledger
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_captured_source_hashes_its_snapshot() {
        let source = SourceRecord::capture(
            "src_1",
            "https://example.test/report",
            "example",
            1_000,
            Some(500),
            "revenue: 1,200",
            Some("CC-BY".to_string()),
        )
        .unwrap();
        assert!(source.publication_known());
        assert!(source.matches_snapshot("revenue: 1,200"));
        assert!(!source.matches_snapshot("revenue: 9,999"));
        assert_eq!(source.snapshot_sha256.len(), 64);
    }

    #[test]
    fn a_missing_publication_time_is_unknown_not_invented() {
        let source = SourceRecord::capture(
            "src_2",
            "https://example.test/page",
            "example",
            1_000,
            None,
            "some text",
            None,
        )
        .unwrap();
        assert!(!source.publication_known());
        assert!(!source.supports_fact());
    }

    #[test]
    fn an_invalid_url_is_rejected() {
        assert!(SourceRecord::capture("s", "ftp://x", "p", 0, None, "t", None).is_err());
    }
}
