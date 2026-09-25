//! P19 Context Pack: the gathered representation the model actually sees.
//!
//! The pack never dumps levels. It renders one deterministic document with a
//! fixed section order — task, architecture, flow, primary implementation,
//! symbols, dependencies, changed state, failed verification, invariants, open
//! questions, hypotheses and the evidence index:
//!
//! ```text
//! candidate evidence ──► selector (P19.2) ──► compaction (P19.5) ──► pack
//! ```
//!
//! Invariants:
//! * only authoritative evidence (fresh hash, complete provenance, conflict
//!   winner) can enter; stale evidence never reaches the model (P16.2/P19);
//! * a section budget can never be eaten by another section; history is not
//!   part of the pack and can never displace source evidence (P19.2);
//! * the same facts produce the same pack, independent of insertion order;
//! * failing verification, current changes and open questions are preserved
//!   through selection (P19.5).

mod budget;
mod build;
mod candidate;
mod compact;
mod render;

pub use budget::PackBudget;
pub use build::{build_pack, PackRequest};
pub use candidate::{
    rank_candidates, score_candidate, CandidateSubject, PackCandidate, PackScoreInput,
};
pub use compact::{compact_candidates, compact_units};
pub use render::render_pack;

use crate::budget::estimate_tokens;
use crate::evidence::{Authority, EvidenceSource};

/// The fixed section vocabulary and order of a context pack (P19.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PackSectionKind {
    Task,
    Architecture,
    Flow,
    Primary,
    Symbols,
    Dependencies,
    ChangedState,
    FailedVerification,
    Invariants,
    OpenQuestions,
    Hypotheses,
    Evidence,
}

impl PackSectionKind {
    /// Every section, in canonical render order.
    pub const ALL: [Self; 12] = [
        Self::Task,
        Self::Architecture,
        Self::Flow,
        Self::Primary,
        Self::Symbols,
        Self::Dependencies,
        Self::ChangedState,
        Self::FailedVerification,
        Self::Invariants,
        Self::OpenQuestions,
        Self::Hypotheses,
        Self::Evidence,
    ];

    /// The deterministic position of this section (ties break by it).
    pub const fn order(self) -> usize {
        match self {
            Self::Task => 0,
            Self::Architecture => 1,
            Self::Flow => 2,
            Self::Primary => 3,
            Self::Symbols => 4,
            Self::Dependencies => 5,
            Self::ChangedState => 6,
            Self::FailedVerification => 7,
            Self::Invariants => 8,
            Self::OpenQuestions => 9,
            Self::Hypotheses => 10,
            Self::Evidence => 11,
        }
    }

    /// Human-facing section title.
    pub const fn title(self) -> &'static str {
        match self {
            Self::Task => "Task",
            Self::Architecture => "Relevant architecture",
            Self::Flow => "Relevant flow",
            Self::Primary => "Primary implementation",
            Self::Symbols => "Important symbols",
            Self::Dependencies => "Affected dependencies",
            Self::ChangedState => "Changed state",
            Self::FailedVerification => "Failed verification",
            Self::Invariants => "Invariants",
            Self::OpenQuestions => "Open questions",
            Self::Hypotheses => "Hypotheses",
            Self::Evidence => "Evidence",
        }
    }
}

/// Compact provenance of one packed entry (P19.1).
#[derive(Debug, Clone, PartialEq)]
pub struct PackRef {
    pub authority: Authority,
    pub source: EvidenceSource,
    pub path: Option<String>,
    pub symbol: Option<String>,
    pub content_hash: Option<String>,
    pub confidence: f64,
    pub reason: Option<String>,
}

impl PackRef {
    /// One deterministic provenance tag for rendering.
    pub fn tag(&self) -> String {
        let mut tag = format!("[{} {}]", self.authority, self.source);
        if let Some(path) = &self.path {
            tag.push(' ');
            tag.push_str(path);
        }
        if let Some(symbol) = &self.symbol {
            tag.push('#');
            tag.push_str(symbol);
        }
        if let Some(hash) = &self.content_hash {
            tag.push_str(&format!(" hash={hash}"));
        }
        tag.push_str(&format!(" confidence={:.2}", self.confidence));
        if let Some(reason) = &self.reason {
            tag.push_str(&format!(" reason={reason}"));
        }
        tag
    }
}

/// One line of packed context.
#[derive(Debug, Clone, PartialEq)]
pub struct PackEntry {
    pub text: String,
    pub reference: Option<PackRef>,
    tokens: u64,
}

impl PackEntry {
    /// Build an entry and account its deterministic token cost.
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let tokens = estimate_tokens(&text);
        Self {
            text,
            reference: None,
            tokens,
        }
    }

    pub fn with_reference(mut self, reference: PackRef) -> Self {
        self.tokens = self
            .tokens
            .saturating_add(estimate_tokens(&reference.tag()));
        self.reference = Some(reference);
        self
    }

    pub fn tokens(&self) -> u64 {
        self.tokens
    }
}

/// One non-empty section of a pack.
#[derive(Debug, Clone, PartialEq)]
pub struct PackSection {
    pub kind: PackSectionKind,
    pub entries: Vec<PackEntry>,
}

impl PackSection {
    pub fn token_estimate(&self) -> u64 {
        self.entries.iter().map(PackEntry::tokens).sum()
    }
}

/// The gathered context the model sees for one step (P19.1).
///
/// Only non-empty sections are stored; all lists are in canonical order, so
/// two packs built from the same facts are equal.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextPack {
    sections: Vec<PackSection>,
    budget: PackBudget,
    dropped_entries: u32,
}

impl ContextPack {
    pub(crate) fn new(
        sections: Vec<PackSection>,
        budget: PackBudget,
        dropped_entries: u32,
    ) -> Self {
        Self {
            sections,
            budget,
            dropped_entries,
        }
    }

    pub fn sections(&self) -> &[PackSection] {
        &self.sections
    }

    pub fn section(&self, kind: PackSectionKind) -> Option<&PackSection> {
        self.sections.iter().find(|section| section.kind == kind)
    }

    pub fn is_empty(&self) -> bool {
        self.sections.is_empty()
    }

    pub fn budget(&self) -> &PackBudget {
        &self.budget
    }

    /// Entries dropped by the selector because a section budget was full.
    pub fn dropped_entries(&self) -> u32 {
        self.dropped_entries
    }

    pub fn entry_count(&self) -> usize {
        self.sections
            .iter()
            .map(|section| section.entries.len())
            .sum()
    }

    /// Deterministic token estimate of the rendered pack.
    pub fn token_estimate(&self) -> u64 {
        estimate_tokens(&render_pack(self))
    }
}
