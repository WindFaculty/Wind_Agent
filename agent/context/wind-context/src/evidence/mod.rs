//! P16 evidence foundation: provenance, authority and conflict invariants.
//!
//! The roadmap's fixed doctrine lives here:
//!
//! ```text
//! Runtime / verification
//!         > Compiler / LSP
//!         > Source / AST
//!         > Static relation
//!         > Architecture inference
//!         > LLM inference
//!
//! intelligence only:  L1 > L2 > L3
//! ```
//!
//! Every code evidence unit carries provenance (`workspace`, `path`,
//! `content_hash`); without it the unit can exist but can never become
//! authoritative context (P16.2). Conflict resolution never silently merges:
//! the strongest authority on a subject wins and lower evidence is reported
//! as overridden (P18.6).
//!
//! Semantic compaction and retrieval stay out of scope here; the evidence
//! vocabulary is the foundation those phases build on.

mod authority;
// The P16.1 vocabulary file is `evidence/evidence.rs`; the inner module name
// intentionally matches its parent.
#[allow(clippy::module_inception)]
mod evidence;
mod provenance;
mod source;

pub use authority::Authority;
pub use evidence::{
    Evidence, EvidenceKind, EvidenceOutcome, EvidenceResolution, EvidenceSet, EvidenceSubject,
};
pub use provenance::{CodeRange, ContentHash, Freshness, Provenance, ProvenanceError};
pub use source::EvidenceSource;
