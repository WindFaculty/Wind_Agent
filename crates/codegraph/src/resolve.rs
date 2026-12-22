//! Turns facts into edges.

use std::sync::Arc;

use crate::facts::FileFacts;
use crate::graph::Graph;
use crate::semantic::SemanticIndex;

/// An ambiguous call with more candidates than this is only counted.
pub const MAX_CANDIDATES: usize = 5;

/// Builds the graph. `semantic` wins over syntax for every file whose
/// `content_hash` it still matches.
#[must_use]
pub fn build(_files: Vec<Arc<FileFacts>>, _semantic: Option<&SemanticIndex>) -> Graph {
    todo!("CG2")
}
