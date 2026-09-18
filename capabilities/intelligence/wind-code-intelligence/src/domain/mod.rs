//! Code Intelligence domain: L1 fact records, L2 relations and the fixed
//! authority order (source > config > documentation).

pub mod generic;
mod records;
mod relation;

pub use generic::{
    Confidence, EvidenceChange, EvidenceError, EvidenceInvalidator, EvidenceLevel, FactKind,
    GenericFact, GenericRelation, GenericRelationKind, InvalidatedEvidence, Provenance,
    ProvenanceOrigin, RevalidationOutcome,
};

pub use records::{
    ByteRange, ConfigKind, ConfigRecord, ContentHash, DocumentationKind, DocumentationRecord,
    FactOrigin, FileRecord, ImportRecord, LineRange, PackageRecord, ParseStatus, RecordError,
    RoutingRowRecord, SymbolId, SymbolKind, SymbolRecord, TestKind, TestRecord, Visibility,
};
pub use relation::{Edge, NodeRef, RelationKind};

use thiserror::Error;

/// Errors raised across the intelligence boundary. Parsing and storage
/// failures are classified, never panicked.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum IntelligenceError {
    #[error("code intelligence index is unavailable: {reason}")]
    Unavailable { reason: String },
    #[error("unsupported source file: {path}")]
    Unsupported { path: String },
    #[error("code intelligence storage failure: {message}")]
    Storage { message: String },
    #[error("code intelligence input/output failure: {message}")]
    Io { message: String },
}
