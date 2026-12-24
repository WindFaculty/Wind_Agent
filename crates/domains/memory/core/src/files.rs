//! Memory folders for a session that runs with or without the host.

use windagent_memory_api::{
    Memories, MemoryAction, MemoryDirs, MemoryEntry, MemoryScope, MemorySource,
};
use windagent_types::ErrorCode;

use crate::{
    add_entry, build_prompt_memory_segment_from_dirs,
    build_prompt_memory_segment_relevant_from_dirs, delete_entry, find_entry_scope, list_memories,
    list_scope_entries, update_entry,
};

pub struct MemoryFiles;

impl Memories for MemoryFiles {
    fn list(
        &self,
        dirs: &MemoryDirs,
        scope: Option<MemoryScope>,
    ) -> Result<Vec<MemoryEntry>, String> {
        match scope {
            Some(scope) => list_scope_entries(dirs.of(scope)),
            None => list_memories(&dirs.user, Some(&dirs.workspace), false),
        }
    }

    fn scope_of(&self, dirs: &MemoryDirs, id: &str) -> Option<MemoryScope> {
        find_entry_scope(&dirs.workspace, &dirs.user, id)
    }

    fn add(
        &self,
        dirs: &MemoryDirs,
        scope: MemoryScope,
        text: &str,
        evidence: Option<&str>,
    ) -> Result<(MemoryEntry, MemoryAction), ErrorCode> {
        add_entry(
            dirs.of(scope),
            scope,
            text,
            evidence,
            MemorySource::Tool,
            true,
        )
    }

    fn update(
        &self,
        dirs: &MemoryDirs,
        scope: MemoryScope,
        id: &str,
        text: &str,
    ) -> Result<MemoryEntry, ErrorCode> {
        update_entry(dirs.of(scope), scope, id, text, MemorySource::Tool, false)
    }

    fn remove(&self, dirs: &MemoryDirs, scope: MemoryScope, id: &str) -> Result<(), ErrorCode> {
        delete_entry(dirs.of(scope), scope, id)
    }

    fn prompt(&self, dirs: &MemoryDirs, about: Option<&str>) -> Option<String> {
        match about {
            Some(about) => {
                build_prompt_memory_segment_relevant_from_dirs(&dirs.user, &dirs.workspace, about)
            }
            None => build_prompt_memory_segment_from_dirs(&dirs.user, &dirs.workspace),
        }
    }
}
