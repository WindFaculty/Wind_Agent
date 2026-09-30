//! P19 Context Pack: the gathered representation the model actually sees.
//!
//! The pack never dumps levels. It renders one deterministic document with a
//! fixed section order — task, architecture, flow, primary implementation,
//! symbols, dependencies, invariants, then the five working-set sections
//! (changed state, files in play, failed verification, open questions,
//! hypotheses):
//!
//! ```text
//! candidate evidence ──► selector (P19.2) ──► compaction (P19.5) ──► pack
//! ```
//!
//! The order is a cache contract, not decoration. A provider caches the
//! *longest byte prefix* of the request, so every section that changes from
//! step to step must sit behind every section that does not. The five
//! working-set sections are the only ones rebuilt from live runtime state, so
//! they render last; the task, routing, source and invariant lines render
//! first and form a byte-stable prefix. Measured on two consecutive steps of
//! the same turn (rig in `pack::prefix`): the stable prefix of the rendered
//! system message went from 54.50% to 90.30%, and dropping the duplicated
//! evidence index cut its total size from 3725 to 2248 bytes (-39.6%).
//!
//! Invariants:
//! * only authoritative evidence (fresh hash, complete provenance, conflict
//!   winner) can enter; stale evidence never reaches the model (P16.2/P19);
//! * each authoritative evidence unit renders exactly once, in the section its
//!   kind belongs to — that entry already carries the full provenance tag, so
//!   a second copy under an index section was a pure repeat of the same bytes;
//! * no section draws on a share the pack did not reserve for it, and history
//!   is not part of the pack and can never displace source evidence (P19.2).
//!   Kinds that share a ceiling — `Primary`/`Symbols`, `Architecture`/`Flow`/
//!   `Invariants`, the five working-set kinds — do draw on the same share, so
//!   `PackBudget::pack_cap` reports the real total rather than the sum of the
//!   shares alone;
//! * the same facts produce the same pack, independent of insertion order;
//! * failing verification, current changes and open questions are preserved
//!   through selection (P19.5).

mod budget;
mod build;
mod candidate;
mod compact;
#[cfg(test)]
mod prefix;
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
    /// P3.3: the files the run has touched without changing them.
    ///
    /// [`ActiveFiles`](Self::ActiveFiles) is the read half of the working set
    /// and [`ChangedState`](Self::ChangedState) the write half, split on the
    /// `mutating` flag because one line that said "changed" for a file nobody
    /// changed would be a lie the model acts on.
    ///
    /// What this adds is not the first trace of a read — `add_working_set`
    /// used to read only the write half, but the L1 planner has its own,
    /// narrower path to the same files. That path forwards the *path* under
    /// the reason "observed file"
    /// (`wind-adapters/src/agent/planner.rs:371-374`) and then drops any file
    /// the code index does not carry (`:380-382`), so what survives is a fact
    /// about the index, never the runtime observation. A file this run read,
    /// and what that read returned, reached no pack section.
    ActiveFiles,
    ChangedState,
    FailedVerification,
    Invariants,
    OpenQuestions,
    Hypotheses,
    /// The former evidence index.
    ///
    /// Kept as a variant so existing `match` arms and callers keep compiling,
    /// but no pack renders it: an authoritative unit already renders once in
    /// the section its kind belongs to, carrying the same [`PackRef`] tag, so
    /// a second copy under an index repeated the identical bytes and cost
    /// tokens for nothing. It is deliberately left out of [`Self::ALL`].
    Evidence,
}

impl PackSectionKind {
    /// Every section a pack can actually carry, in canonical render order.
    ///
    /// The order is split by volatility: everything that is derived from the
    /// task, the routing, the code and the architecture model comes first, and
    /// the five working-set sections — the only ones rebuilt from live state
    /// between steps — come last. A provider caches the longest byte prefix of
    /// the request, so this is what keeps the cacheable prefix from collapsing
    /// to a few bytes on every step.
    ///
    /// `ActiveFiles` sits *after* `ChangedState` for the same reason, and the
    /// first attempt got it wrong in a way the prefix test caught: placed
    /// ahead, the section is absent from a step that has only mutated so far
    /// and present in the next one, so the two messages diverge at the
    /// `## Changed state` header instead of one section later — 85.77% of the
    /// shared prefix against 90.30% before. A section that only ever appears
    /// late in a turn belongs as late as it can.
    pub const ALL: [Self; 12] = [
        Self::Task,
        Self::Architecture,
        Self::Flow,
        Self::Primary,
        Self::Symbols,
        Self::Dependencies,
        Self::Invariants,
        Self::ChangedState,
        Self::ActiveFiles,
        Self::FailedVerification,
        Self::OpenQuestions,
        Self::Hypotheses,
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
            Self::Invariants => 6,
            Self::ChangedState => 7,
            Self::ActiveFiles => 8,
            Self::FailedVerification => 9,
            Self::OpenQuestions => 10,
            Self::Hypotheses => 11,
            Self::Evidence => 12,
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
            Self::ActiveFiles => "Files in play",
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

    /// Entries the selector left out because a section budget — or, for a
    /// mandatory line past the first, its mandatory quota — was full.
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
