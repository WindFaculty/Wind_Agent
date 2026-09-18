//! Code Intelligence capability (P17, Core V2).
//!
//! Owns the language-agnostic domain for repository facts and relations:
//!
//! ```text
//! L1  facts:    workspace, package, module, file, symbol, import, test,
//!               config, documentation
//! L2  relations: defines, contains, imports, implements, references, calls,
//!               tested_by, depends_on
//! ```
//!
//! Queries (`definition`, `references`, `callers`, `callees`, `imports`,
//! `dependents`, `tests_for`, `dependency_path`, `neighbors`) run over an
//! immutable [`query::CodeIndex`] snapshot. Ranking is deterministic: the same
//! facts always produce the same order.
//!
//! This crate is domain only. Parsing (Tree-sitter), workspace scanning and
//! persistence (`.wind/intelligence/`) live in the adapter layer; no
//! filesystem, database or OS type crosses this boundary. Architecture
//! documentation facts are indexed with lower authority than source facts
//! (P17.7) — see [`domain::FactOrigin`].

pub mod domain;
pub mod graph;
pub mod language;
pub mod query;
pub mod ranking;
pub mod snapshot;

pub use domain::{
    ByteRange, ConfigKind, ConfigRecord, ContentHash, DocumentationKind, DocumentationRecord,
    FactOrigin, FileRecord, ImportRecord, IntelligenceError, LineRange, PackageRecord, ParseStatus,
    RecordError, RoutingRowRecord, SymbolId, SymbolKind, SymbolRecord, TestKind, TestRecord,
    Visibility,
};
pub use domain::{Edge, NodeRef, RelationKind};
pub use domain::generic::{
    Confidence, EvidenceChange, EvidenceError, EvidenceInvalidator, EvidenceLevel, FactKind,
    GenericFact, GenericRelation, GenericRelationKind, InvalidatedEvidence, Provenance,
    ProvenanceOrigin, RevalidationOutcome,
};
pub use graph::{Neighbor, RelationGraph};
pub use language::{Language, LanguagePack};
pub use query::{CodeIndex, CodeIntelligencePort, IndexReport};
pub use snapshot::{diff as snapshot_diff, IndexSnapshot, SnapshotDiff, SnapshotParts};
