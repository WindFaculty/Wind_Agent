//! Tool registry and the M1 tool contract (API-G3-010).
//!
//! Every manifest carries the model-facing English description and a JSON
//! Schema generated from a `deny_unknown_fields` params struct. Execution is
//! async; policy is evaluated by the agent loop before a tool runs.

pub mod browser;
mod edit_tools;
mod exec_tool;
mod file_tools;
mod spawn_agent;
mod todo;
mod web_fetch;
mod web_search;

pub(crate) use spawn_agent::external_agent_name;
pub use web_fetch::{HostResolver, WebFetch};
pub use web_search::WebSearch;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use windagent_gateway::ToolSpec;
use windagent_policy::{Action, CanonicalPath, PathFacts, is_protected_path, is_secret_path};
use windagent_protocol::v3::{
    ContentRef, PermissionCategory, SearchCitation, ToolCallId, ToolKind, TurnId, VersionToken,
};
use windagent_workspace::error::WorkspaceError;
use windagent_workspace::paths::{OutsideApproval, PathError, ResolvedPath};
use windagent_workspace::registry::Workspace;

use crate::session::Session;

/// Static default policy of a tool before per-argument facts are considered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultPolicy {
    Auto,
    Ask(PermissionCategory),
}

#[derive(Debug, Clone)]
pub struct ToolManifest {
    pub name: String,
    /// English, written for the model.
    pub description: String,
    /// JSON Schema of the args struct (deny_unknown_fields).
    pub parameters: Value,
    pub kind: ToolKind,
    pub default_policy: DefaultPolicy,
}

/// Result of executing one tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutcome {
    pub text: String,
    pub is_error: bool,
    pub cancelled: bool,
    pub content_ref: Option<ContentRef>,
    /// Untrusted block source (`web`, `agent:codex`, ...); defaults to the tool
    /// name when absent.
    pub untrusted_source: Option<String>,
    /// URL attribute for `<untrusted source="web" url="...">`.
    pub untrusted_url: Option<String>,
    /// Structured citations returned by search tools.
    pub citations: Option<Vec<SearchCitation>>,
    /// Per-outcome inline byte cap override (defaults to `INLINE_TOOL_LIMIT`).
    pub inline_limit: Option<usize>,
}

impl ToolOutcome {
    #[must_use]
    pub fn ok(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: false,
            cancelled: false,
            content_ref: None,
            untrusted_source: None,
            untrusted_url: None,
            citations: None,
            inline_limit: None,
        }
    }

    #[must_use]
    pub fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: true,
            cancelled: false,
            content_ref: None,
            untrusted_source: None,
            untrusted_url: None,
            citations: None,
            inline_limit: None,
        }
    }

    #[must_use]
    pub fn cancelled() -> Self {
        Self {
            text: "Đã hủy.".to_string(),
            is_error: false,
            cancelled: true,
            content_ref: None,
            untrusted_source: None,
            untrusted_url: None,
            citations: None,
            inline_limit: None,
        }
    }

    #[must_use]
    pub fn with_content_ref(mut self, content_ref: Option<ContentRef>) -> Self {
        self.content_ref = content_ref;
        self
    }

    #[must_use]
    pub fn with_untrusted(mut self, source: impl Into<String>) -> Self {
        self.untrusted_source = Some(source.into());
        self
    }

    #[must_use]
    pub fn with_untrusted_url(mut self, url: impl Into<String>) -> Self {
        self.untrusted_url = Some(url.into());
        self
    }

    #[must_use]
    pub fn with_citations(mut self, citations: Vec<SearchCitation>) -> Self {
        self.citations = Some(citations);
        self
    }

    #[must_use]
    pub fn with_inline_limit(mut self, limit: usize) -> Self {
        self.inline_limit = Some(limit);
        self
    }
}

/// Everything a tool may touch. Cancellation is the turn's child token.
pub struct ToolContext {
    pub session: Arc<Session>,
    pub workspace: Arc<Workspace>,
    pub turn_id: TurnId,
    pub tool_call_id: ToolCallId,
    pub cancel: CancellationToken,
    /// Canonical path the user approved for this call, if any.
    pub outside_approved: Option<String>,
    pub secret_approved: bool,
    /// The user approved a private/loopback address for this exact fetch.
    pub network_approved: bool,
}

impl ToolContext {
    /// Resolves a tool path through the workspace engine, using the one-time
    /// outside approval only for the exact path the policy approved.
    pub fn resolve(&self, input: &str) -> Result<ResolvedPath, WorkspaceError> {
        let approval = match &self.outside_approved {
            Some(_) => {
                let candidate = Path::new(input);
                let candidate = if candidate.is_absolute() {
                    candidate.to_path_buf()
                } else {
                    self.workspace.root().join(candidate)
                };
                Some(OutsideApproval::new(&candidate)?)
            }
            None => None,
        };
        windagent_workspace::paths::resolve(&self.workspace, input, approval.as_ref())
            .map_err(WorkspaceError::from)
    }

    pub fn remember_version(&self, display: &str, version: &VersionToken) {
        self.session.remember_version(display, version);
    }

    #[must_use]
    pub fn version(&self, display: &str) -> Option<VersionToken> {
        self.session.version(display)
    }

    pub fn emit(&self, update: windagent_protocol::v3::SessionUpdate) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let _ = self
                .session
                .emit_internal(update, Some(&self.turn_id))
                .await;
        })
    }

    /// Records the committed ChangeSet in the session log and emits
    /// `changeset_applied` plus a workspace update.
    pub fn record_changeset<'a>(
        &'a self,
        changeset: &'a windagent_workspace::ChangeSet,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let _ = self.session.record_changeset(changeset).await;
        })
    }

    #[must_use]
    pub fn secret_dirs(&self) -> Vec<CanonicalPath> {
        windagent_workspace::SECRET_DIRS
            .iter()
            .map(|name| CanonicalPath::new(&self.workspace.root().join(name).to_string_lossy()))
            .collect()
    }
}

/// One tool implementation.
pub trait Tool: Send + Sync {
    fn manifest(&self) -> &ToolManifest;

    /// Policy actions for this call. The default is `Other` (auto-allow).
    fn actions(&self, _args: &Value, _ctx: &ToolContext) -> Result<Vec<Action>, String> {
        Ok(vec![Action::Other])
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome>;
}

/// Name to implementation. F7 adds `web_fetch` and `spawn_agent` with
/// [`ToolRegistry::register`]; the agent loop does not change.
#[derive(Default, Clone)]
pub struct ToolRegistry {
    tools: BTreeMap<String, Arc<dyn Tool>>,
}

impl ToolRegistry {
    #[must_use]
    pub fn m1() -> Self {
        let mut registry = Self::default();
        registry.register(Arc::new(file_tools::ReadFile));
        registry.register(Arc::new(file_tools::ReadMany));
        registry.register(Arc::new(file_tools::ListDir));
        registry.register(Arc::new(file_tools::GlobTool));
        registry.register(Arc::new(file_tools::GrepTool));
        registry.register(Arc::new(edit_tools::ApplyPatch));
        registry.register(Arc::new(edit_tools::EditTool));
        registry.register(Arc::new(edit_tools::WriteFile));
        registry.register(Arc::new(exec_tool::RunCommand));
        registry.register(Arc::new(web_fetch::WebFetch::new()));
        registry.register(Arc::new(web_search::WebSearch::new()));
        registry.register(Arc::new(spawn_agent::SpawnAgent));
        registry.register(Arc::new(todo::TodoWrite));
        registry
    }

    /// Returns a copy without one tool (child sessions at the depth limit).
    #[must_use]
    pub fn without(&self, name: &str) -> Self {
        let mut registry = self.clone();
        registry.tools.remove(name);
        registry
    }

    pub fn register(&mut self, tool: Arc<dyn Tool>) {
        self.tools.insert(tool.manifest().name.clone(), tool);
    }

    pub fn register_browser_tools(&mut self) {
        browser::register_all(self);
    }

    pub fn unregister_browser_tools(&mut self) {
        for name in browser::BROWSER_TOOL_NAMES {
            self.tools.remove(name);
        }
        self.tools.remove(browser::BROWSER_TASK_TOOL_NAME);
    }

    #[must_use]
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.get(name).cloned()
    }

    #[must_use]
    pub fn specs(&self) -> Vec<ToolSpec> {
        self.tools
            .values()
            .map(|tool| {
                let manifest = tool.manifest();
                ToolSpec {
                    name: manifest.name.clone(),
                    description: manifest.description.clone(),
                    parameters: manifest.parameters.clone(),
                    kind: windagent_gateway::ToolKindIr::Function,
                }
            })
            .collect()
    }

    #[must_use]
    pub fn manifests(&self) -> Vec<&ToolManifest> {
        self.tools.values().map(|tool| tool.manifest()).collect()
    }
}

/// Generates a JSON Schema for a `deny_unknown_fields` params struct.
#[must_use]
pub fn params_schema<T: JsonSchema>() -> Value {
    serde_json::to_value(schemars::schema_for!(T)).unwrap_or(Value::Null)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileActionKind {
    Read,
    Write,
    Delete,
}

/// Builds a file policy action from workspace facts.
pub fn file_action(
    workspace: &Workspace,
    path: &str,
    kind: FileActionKind,
) -> Result<Action, String> {
    let profile_root = workspace.profile().root().to_string_lossy().into_owned();
    let workspace_root = workspace.display_root().to_string_lossy().into_owned();
    let secret_dirs: Vec<CanonicalPath> = windagent_workspace::SECRET_DIRS
        .iter()
        .map(|name| CanonicalPath::new(&workspace.root().join(name).to_string_lossy()))
        .collect();
    let (canonical, inside, secret) =
        match windagent_workspace::paths::resolve(workspace, path, None) {
            Ok(resolved) => {
                let canonical = resolved.absolute.to_string_lossy().into_owned();
                let secret = resolved.secret || is_secret_path(&canonical, &secret_dirs);
                (canonical, true, secret)
            }
            Err(PathError::OutsideWorkspace { path }) => {
                let secret = is_secret_path(&path, &secret_dirs);
                (path, false, secret)
            }
            Err(error) => return Err(error.to_string()),
        };
    let facts = PathFacts {
        inside_workspace: inside,
        is_secret: secret,
        is_protected: is_protected_path(&canonical, &profile_root, &workspace_root),
    };
    let path = CanonicalPath::new(&canonical);
    Ok(match kind {
        FileActionKind::Read => Action::ReadFile { path, facts },
        FileActionKind::Write => Action::WriteFile { path, facts },
        FileActionKind::Delete => Action::DeleteFile { path, facts },
    })
}

/// Extracts the file targets a Codex patch touches, for policy evaluation.
#[must_use]
pub fn patch_targets(patch: &str) -> Vec<(String, FileActionKind)> {
    let mut targets = Vec::new();
    for line in patch.replace("\r\n", "\n").split('\n') {
        if let Some(rest) = line.strip_prefix("*** Add File: ") {
            targets.push((rest.trim().to_string(), FileActionKind::Write));
        } else if let Some(rest) = line.strip_prefix("*** Update File: ") {
            targets.push((rest.trim().to_string(), FileActionKind::Write));
        } else if let Some(rest) = line.strip_prefix("*** Delete File: ") {
            targets.push((rest.trim().to_string(), FileActionKind::Delete));
        }
    }
    targets
}

/// Truncates a tool result to `limit` bytes on a UTF-8 boundary.
#[must_use]
pub fn truncate_bytes(text: &str, limit: usize) -> (String, bool) {
    if text.len() <= limit {
        return (text.to_string(), false);
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_string(), true)
}

/// Head and tail of a large result, keeping at most `limit` bytes.
#[must_use]
pub fn head_tail(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let half = limit / 2;
    let mut head_end = half;
    while head_end > 0 && !text.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = text.len().saturating_sub(half);
    while tail_start < text.len() && !text.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    format!(
        "{}\n\n[... đã lược bớt {} byte ...]\n\n{}",
        &text[..head_end],
        text.len() - head_end - (text.len() - tail_start),
        &text[tail_start..]
    )
}

/// Path displayed in untrusted blocks.
#[must_use]
pub fn display_path(workspace: &Workspace, path: &str) -> String {
    match windagent_workspace::paths::resolve(workspace, path, None) {
        Ok(resolved) => resolved.display,
        Err(_) => path.to_string(),
    }
}
