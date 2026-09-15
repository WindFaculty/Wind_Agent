//! P17.2 persistence: the local `.wind/intelligence/` index. Raw per-file
//! facts are stored; cross-file relations are resolved in memory when the
//! snapshot loads, so an incremental refresh never re-resolves what it cannot
//! see. The index is never committed (`.git/info/exclude`).

mod store;

pub use store::{read_index_metadata, IndexMetadata, IndexStore};

/// Schema version of `index.db`; a mismatch means deterministic rebuild.
/// v2 adds routing rows and invariants to documentation facts (P18.4).
pub const INDEX_SCHEMA_VERSION: u32 = 2;

/// The metadata file name inside `.wind/intelligence/`.
pub const METADATA_FILE: &str = "metadata.json";

/// The schema-version marker file name inside `.wind/intelligence/`.
pub const SCHEMA_VERSION_FILE: &str = "schema-version";
