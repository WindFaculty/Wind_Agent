//! The memory a session reads and writes.

use std::path::{Path, PathBuf};

use windagent_types::ErrorCode;

use crate::{MemoryAction, MemoryEntry, MemoryScope};

/// The two folders a session remembers in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryDirs {
    pub user: PathBuf,
    pub workspace: PathBuf,
}

impl MemoryDirs {
    #[must_use]
    pub fn of(&self, scope: MemoryScope) -> &Path {
        match scope {
            MemoryScope::User => &self.user,
            MemoryScope::Workspace => &self.workspace,
        }
    }
}

/// Reads and writes entries as the agent. Secrets are taken out of what is
/// written; text that is nothing else is refused as
/// [`ErrorCode::InvalidParams`].
pub trait Memories: Send + Sync {
    /// Both scopes when `scope` is `None`. The error is a sentence for people.
    fn list(
        &self,
        dirs: &MemoryDirs,
        scope: Option<MemoryScope>,
    ) -> Result<Vec<MemoryEntry>, String>;

    /// Where the entry is; the workspace is asked first.
    fn scope_of(&self, dirs: &MemoryDirs, id: &str) -> Option<MemoryScope>;

    /// `evidence` is what the person said that led to it.
    fn add(
        &self,
        dirs: &MemoryDirs,
        scope: MemoryScope,
        text: &str,
        evidence: Option<&str>,
    ) -> Result<(MemoryEntry, MemoryAction), ErrorCode>;

    fn update(
        &self,
        dirs: &MemoryDirs,
        scope: MemoryScope,
        id: &str,
        text: &str,
    ) -> Result<MemoryEntry, ErrorCode>;

    fn remove(&self, dirs: &MemoryDirs, scope: MemoryScope, id: &str) -> Result<(), ErrorCode>;

    /// The part of the system prompt with what is remembered. With `about`,
    /// only what matters to that text.
    fn prompt(&self, dirs: &MemoryDirs, about: Option<&str>) -> Option<String>;
}
