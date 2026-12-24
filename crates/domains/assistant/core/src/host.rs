use serde_json::Value;
use windagent_gateway_api::BoxFuture;
use windagent_types::{ModelRef, SessionId, TurnId, WorkspaceId};

/// What the assistant asks of the rest of the app. An error is a sentence for
/// people; the assistant tells it to the person.
pub trait AssistantHost: Send + Sync {
    /// The model the person set for the app; `None` when it is the automatic
    /// one.
    fn default_model(&self) -> Option<ModelRef>;

    /// Takes the desktop for as long as the answer is kept. Refused while a
    /// worker holds it.
    fn claim_desktop(&self) -> Result<Box<dyn Send>, String>;

    fn list_files<'a>(
        &'a self,
        workspace: &'a WorkspaceId,
        path: &'a str,
        depth: u32,
    ) -> BoxFuture<'a, Result<Vec<FileEntry>, String>>;

    fn read_file<'a>(
        &'a self,
        workspace: &'a WorkspaceId,
        path: &'a str,
        start_line: Option<u64>,
        max_lines: u64,
    ) -> BoxFuture<'a, Result<FileText, String>>;

    /// Lines that match a pattern, ignoring case, without secret files.
    fn search<'a>(
        &'a self,
        workspace: &'a WorkspaceId,
        pattern: &'a str,
        glob: Option<&'a str>,
        max_results: usize,
    ) -> BoxFuture<'a, Result<Found, String>>;

    /// The newest first.
    fn recent_changes<'a>(
        &'a self,
        workspace: &'a WorkspaceId,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<Change>, String>>;

    /// The last items of a session, as the interface gets them.
    fn recent_items<'a>(
        &'a self,
        session: &'a SessionId,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<Value>, String>>;

    /// Starts a turn of the coding agent with this prompt.
    fn delegate<'a>(
        &'a self,
        session: &'a SessionId,
        prompt: String,
    ) -> BoxFuture<'a, Result<TurnId, String>>;
}

#[derive(Clone, Debug)]
pub struct FileEntry {
    pub path: String,
    /// `file` or `dir`.
    pub kind: String,
}

#[derive(Clone, Debug)]
pub enum FileText {
    Text {
        text: String,
        total_lines: u64,
        truncated: bool,
    },
    Binary,
}

#[derive(Clone, Debug, Default)]
pub struct Found {
    pub hits: Vec<Hit>,
    pub truncated: bool,
}

#[derive(Clone, Debug)]
pub struct Hit {
    pub path: String,
    pub line: u64,
    pub preview: String,
}

#[derive(Clone, Debug)]
pub struct Change {
    pub id: String,
    /// Who made it, such as `agent`.
    pub source: String,
    pub files: Vec<String>,
}
