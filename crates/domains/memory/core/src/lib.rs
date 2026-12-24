//! What the agent remembers between sessions.
//!
//! An entry belongs to the user (every workspace) or to one workspace. Entries
//! come from the owner, from the agent's `memory` tool, or from reading a
//! finished session; a nightly upkeep retires and merges the ones the owner did
//! not write. [`Memory`] is the whole of it for the program around it, which
//! answers through [`MemoryHost`]. The free functions work on a memory folder
//! alone, for an agent that runs without the host.

mod changes;
mod extract;
mod files;
mod host;
mod prompt;
mod reports;
mod service;
mod store;
mod text;
mod transcript;
mod upkeep;

pub use changes::{
    MemoryUpkeepApplied, MemoryUpkeepOp, MemoryUpkeepOpKind, apply_memory_upkeep, upkeep_entry_refs,
};
pub use extract::{
    Extraction, ExtractionOutcome, ExtractionRunReport, ScopeExtractionLocks, has_new_user_messages,
};
pub use files::MemoryFiles;
pub use host::{FinishedSession, MemoryConfig, MemoryHost, ModelCall};
pub use prompt::{
    MAX_INJECTED_MEMORY_TOKENS, USER_INJECT_BASE_TOKENS, WORKSPACE_INJECT_BASE_TOKENS,
    build_prompt_memory_segment_from_dirs, build_prompt_memory_segment_relevant_from_dirs,
};
pub use reports::UpkeepReportPage;
pub use service::Memory;
pub use store::{
    UndoOutcome, add_entry, delete_entry, find_entry_scope, list_memories, list_scope_entries,
    undo_batch, update_entry,
};
pub use text::{
    MAX_EVIDENCE_CHARS, MAX_MEMORY_FILE_TOKENS, filter_memory_evidence, filter_memory_markdown,
    filter_memory_text, render_memory_markdown, truncate_to_tokens,
};

pub use transcript::{Said, TranscriptLine};

use windagent_memory_api::{MemoryAction, MemoryScope};

/// One entry changed; the sessions that see it are told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryChange {
    pub memory_id: String,
    pub scope: MemoryScope,
    pub action: MemoryAction,
    pub is_new: bool,
    /// The batch it came in, when it can be undone as a whole.
    pub batch_id: Option<String>,
}
