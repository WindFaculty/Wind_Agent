//! The intelligence port consumed by later phases (P18 planner, P20 tools).
//! Tools never parse the repository themselves; they query a [`CodeIndex`].

use super::CodeIndex;
use crate::domain::IntelligenceError;
use std::sync::Arc;

/// Accounting of one incremental refresh (P17.6).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IndexReport {
    /// Files discovered by the workspace scan.
    pub scanned: usize,
    /// Files re-parsed because they were new or their content hash changed.
    pub parsed: usize,
    /// Files whose stored hash matched: no reparse.
    pub reused: usize,
    /// Files deleted from the workspace and dropped from the index.
    pub removed: usize,
    /// Symbols in the resulting snapshot.
    pub symbols: usize,
    /// Edges in the resulting snapshot.
    pub edges: usize,
    /// True when the stored index was missing/corrupt and rebuilt from zero.
    pub full_rebuild: bool,
}

/// Read access to the current index plus incremental refresh. Implemented by
/// the adapter layer; the runtime wires it as a composition-root capability.
pub trait CodeIntelligencePort: Send + Sync {
    /// The current immutable index snapshot.
    fn index(&self) -> Result<Arc<CodeIndex>, IntelligenceError>;

    /// Refresh the index from the workspace, re-parsing only changed files.
    fn refresh(&self) -> Result<IndexReport, IntelligenceError>;

    /// Refresh a known set of changed files; backends may conservatively rescan.
    fn refresh_changed(&self, _paths: &[String]) -> Result<IndexReport, IntelligenceError> {
        self.refresh()
    }
}
