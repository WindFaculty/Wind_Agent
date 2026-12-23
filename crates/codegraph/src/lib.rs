//! Read-only code graph: syntax facts, call resolution and queries.
//!
//! The crate never touches the file system or the UI. A caller hands it file
//! texts, keeps the resulting [`facts::FileFacts`] and builds an immutable
//! [`graph::Graph`] from them. A full scan of WindAgent (506k lines) parses in
//! about 0.3 s, so a change re-extracts the changed files and resolves the
//! whole graph again instead of patching edges in place.

pub mod entry_points;
pub mod extract;
pub mod facts;
pub mod graph;
pub mod project;
pub mod query;
pub mod resolve;
pub mod semantic;
