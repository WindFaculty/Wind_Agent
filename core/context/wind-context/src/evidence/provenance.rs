//! P16.2 provenance: where a piece of code evidence was captured, and whether
//! it is still fresh.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// A content hash captured when the evidence was read (P16.2). Content hashes
/// — not mtimes or git revisions — decide invalidation, because a dirty
/// workspace must still be understood.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ContentHash(String);

impl ContentHash {
    pub fn new(value: impl Into<String>) -> Result<Self, ProvenanceError> {
        let value = value.into();
        if value.trim().is_empty() {
            return Err(ProvenanceError::EmptyContentHash);
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for ContentHash {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// One byte/line range inside a file (P16.2). Both coordinates are inclusive
/// at the start and exclusive at the end for bytes; lines are inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CodeRange {
    pub byte_start: u64,
    pub byte_end: u64,
    pub line_start: u32,
    pub line_end: u32,
}

impl CodeRange {
    pub fn new(
        byte_start: u64,
        byte_end: u64,
        line_start: u32,
        line_end: u32,
    ) -> Result<Self, ProvenanceError> {
        if byte_end < byte_start || line_end < line_start {
            return Err(ProvenanceError::InvalidRange {
                byte_start,
                byte_end,
                line_start,
                line_end,
            });
        }
        Ok(Self {
            byte_start,
            byte_end,
            line_start,
            line_end,
        })
    }

    pub const fn contains_line(self, line: u32) -> bool {
        line >= self.line_start && line <= self.line_end
    }
}

/// P16.2: provenance of one evidence unit.
///
/// Code evidence must carry at least `workspace`, `path` and `content_hash`;
/// symbol/range/reason are optional. Evidence with incomplete provenance can
/// exist (for example an unverified inference), but it can never become
/// authoritative context.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Provenance {
    pub workspace: Option<String>,
    pub path: Option<String>,
    pub content_hash: Option<ContentHash>,
    pub symbol: Option<String>,
    pub range: Option<CodeRange>,
    pub retrieval_reason: Option<String>,
}

impl Provenance {
    /// The mandatory minimum for code evidence.
    pub fn complete(
        workspace: impl Into<String>,
        path: impl Into<String>,
        content_hash: ContentHash,
    ) -> Self {
        Self {
            workspace: Some(workspace.into()),
            path: Some(path.into()),
            content_hash: Some(content_hash),
            symbol: None,
            range: None,
            retrieval_reason: None,
        }
    }

    /// No location: inference without a source. Never authoritative.
    pub fn unknown() -> Self {
        Self::default()
    }

    /// True when workspace, path and content hash are all present. This is the
    /// gate for authoritative context (P16.2).
    pub fn is_complete(&self) -> bool {
        has_text(&self.workspace) && has_text(&self.path) && self.content_hash.is_some()
    }

    pub fn with_symbol(mut self, symbol: impl Into<String>) -> Self {
        self.symbol = Some(symbol.into());
        self
    }

    pub fn with_range(mut self, range: CodeRange) -> Self {
        self.range = Some(range);
        self
    }

    pub fn with_reason(mut self, reason: impl Into<String>) -> Self {
        self.retrieval_reason = Some(reason.into());
        self
    }

    /// Normalized path (`/` separators), when one exists.
    pub fn normalized_path(&self) -> Option<String> {
        self.path
            .as_deref()
            .map(|path| path.replace('\\', "/"))
            .filter(|path| !path.trim().is_empty())
    }

    /// Normalized symbol, when one exists.
    pub fn normalized_symbol(&self) -> Option<String> {
        self.symbol
            .as_deref()
            .map(str::trim)
            .filter(|symbol| !symbol.is_empty())
            .map(str::to_string)
    }
}

/// Freshness of evidence against the current workspace revision (P16.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Freshness {
    /// Captured at this hash and not invalidated since.
    Fresh { hash: ContentHash },
    /// The workspace content moved on: the captured hash no longer matches.
    Stale {
        captured: ContentHash,
        current: ContentHash,
    },
    /// No hash to compare (non-code evidence or an unknown revision).
    Unknown,
}

impl Freshness {
    /// Derive the initial freshness from the provenance hash.
    pub fn for_provenance(provenance: &Provenance) -> Self {
        match &provenance.content_hash {
            Some(hash) => Self::Fresh { hash: hash.clone() },
            None => Self::Unknown,
        }
    }

    pub const fn is_fresh(&self) -> bool {
        matches!(self, Self::Fresh { .. })
    }

    pub const fn is_stale(&self) -> bool {
        matches!(self, Self::Stale { .. })
    }

    pub fn captured_hash(&self) -> Option<&ContentHash> {
        match self {
            Self::Fresh { hash } => Some(hash),
            Self::Stale { captured, .. } => Some(captured),
            Self::Unknown => None,
        }
    }
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ProvenanceError {
    #[error("content hash must not be empty")]
    EmptyContentHash,
    #[error(
        "invalid code range: bytes [{byte_start}, {byte_end}) lines [{line_start}, {line_end}]"
    )]
    InvalidRange {
        byte_start: u64,
        byte_end: u64,
        line_start: u32,
        line_end: u32,
    },
}

fn has_text(value: &Option<String>) -> bool {
    value.as_deref().is_some_and(|text| !text.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hash(value: &str) -> ContentHash {
        ContentHash::new(value).unwrap()
    }

    #[test]
    fn complete_provenance_requires_workspace_path_and_hash() {
        let provenance = Provenance::complete("ws", "src/lib.rs", hash("e7"));
        assert!(provenance.is_complete());

        let mut missing_hash = provenance.clone();
        missing_hash.content_hash = None;
        assert!(!missing_hash.is_complete());

        let mut blank_path = provenance;
        blank_path.path = Some("  ".to_string());
        assert!(!blank_path.is_complete());
    }

    #[test]
    fn unknown_provenance_is_incomplete() {
        assert!(!Provenance::unknown().is_complete());
    }

    #[test]
    fn empty_hashes_and_inverted_ranges_are_rejected() {
        assert_eq!(
            ContentHash::new("").unwrap_err(),
            ProvenanceError::EmptyContentHash
        );
        assert!(CodeRange::new(4, 2, 1, 1).is_err());
        assert!(CodeRange::new(0, 2, 5, 1).is_err());
        assert!(CodeRange::new(0, 2, 1, 5).is_ok());
    }
}
