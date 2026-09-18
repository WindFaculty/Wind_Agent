//! Generic cross-domain facts, relations and evidence retrieval (WA07.P5.T1).
//!
//! Code Intelligence already owns L1/L2 records for source code. WA07 extends
//! the same contracts to engine/research domains: scenes, objects, components,
//! assets, documents, pages, tables and sources. The levels are explicit:
//!
//! ```text
//! L1  observed facts        (scene, object, component, asset, document, ...)
//! L2  observed relations    (reference, hierarchy, dependency, citation,
//!                            time_series)
//! L3  inferred structure    (always carries provenance and confidence)
//! ```
//!
//! `retrieval` invalidates evidence when an engine/editor/source changes and
//! revalidates it before a mutation, so a stale observation is never acted on.

mod facts;
mod relations;
mod retrieval;

pub use facts::{
    Confidence, EvidenceLevel, FactKind, GenericFact, Provenance, ProvenanceOrigin,
};
pub use relations::{GenericRelation, GenericRelationKind};
pub use retrieval::{
    EvidenceChange, EvidenceInvalidator, InvalidatedEvidence, RevalidationOutcome,
};

use thiserror::Error;

/// Errors raised by the generic evidence contracts.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum EvidenceError {
    #[error("confidence {0} exceeds 1000000 ppm")]
    ConfidenceOutOfRange(u32),
    #[error("fact {0} has an empty subject")]
    EmptySubject(String),
    #[error("L3 inference {0} must carry provenance and confidence")]
    MissingProvenance(String),
    #[error("relation {0} needs two distinct endpoints")]
    InvalidRelation(String),
}
