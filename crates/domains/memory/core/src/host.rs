use std::path::PathBuf;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use windagent_memory_api::MemorySettings;
use windagent_types::{ErrorCode, ModelRef, SessionId, WorkspaceId};

use crate::MemoryChange;
use crate::transcript::TranscriptLine;

/// The settings memory reads, as they are now.
#[derive(Debug, Clone)]
pub struct MemoryConfig {
    pub memory: MemorySettings,
    /// Reads sessions when memory has no model of its own.
    pub summary_model: Option<ModelRef>,
    /// How long one upkeep prompt may take.
    pub upkeep_timeout: Duration,
}

/// One question to a model, without tools.
#[derive(Debug, Clone)]
pub struct ModelCall {
    pub model: ModelRef,
    pub system: String,
    pub prompt: String,
    pub max_output_tokens: u32,
    /// Counts against the background budget.
    pub background: bool,
}

/// What memory asks of the program around it.
pub trait MemoryHost: Send + Sync + 'static {
    fn config(&self) -> MemoryConfig;

    fn workspace_root(&self, workspace: &WorkspaceId) -> Option<PathBuf>;

    /// Every workspace the host knows, open or not.
    fn workspaces(&self) -> Vec<(WorkspaceId, PathBuf)>;

    /// The model to read sessions with: `auto` becomes a real one.
    fn reading_model(&self, model: ModelRef) -> BoxFuture<'_, Result<ModelRef, String>>;

    /// The whole answer of the model.
    fn complete<'a>(
        &'a self,
        call: ModelCall,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<String, String>>;

    /// The model for upkeep: the chosen one, or one that costs nothing.
    fn upkeep_model<'a>(
        &'a self,
        chosen: Option<&'a ModelRef>,
    ) -> BoxFuture<'a, Result<ModelRef, ErrorCode>>;

    /// Runs one prompt in a session of its own that has no tools.
    fn run_upkeep_prompt(
        &self,
        model: ModelRef,
        prompt: String,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<String, ErrorCode>>;

    /// Tells every session that sees this entry.
    fn changed<'a>(
        &'a self,
        workspace: Option<&'a WorkspaceId>,
        change: MemoryChange,
    ) -> BoxFuture<'a, ()>;

    fn log(&self, event: &str, data: Value);

    fn audit(&self, data: Value);
}

/// A session whose turn just ended.
pub trait FinishedSession: Send + Sync + 'static {
    fn id(&self) -> &SessionId;

    fn workspace_root(&self) -> PathBuf;

    /// Nobody is at the screen; its model calls use the background budget.
    fn is_background(&self) -> bool;

    /// No turn is running.
    fn is_idle(&self) -> bool;

    /// What was said, oldest first; `None` when it cannot be read.
    fn transcript(&self) -> Option<Vec<TranscriptLine>>;

    fn publish(&self, changes: Vec<MemoryChange>) -> BoxFuture<'_, ()>;
}
