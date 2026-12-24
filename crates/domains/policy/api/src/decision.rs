//! The rules of a session, and what they say about an action.

use std::collections::HashSet;

use windagent_desktop_api::BrowserTargetFacts;
use windagent_extension_api::McpApprovalKey;

use crate::{Action, BrowserActionKind, Classification, CommandContext, PermissionCategory, Shell};

/// What an AI Git session may do with Git (TASK-ORCH-019). `None` keeps ordinary sessions unchanged.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GitGuard {
    #[default]
    None,
    /// Hook-fix sessions: no hook bypass, no commit/push, no destructive cleanup.
    HookFix,
    /// Company workers: same rule set as [`GitGuard::HookFix`] (no hook bypass,
    /// no commit/push, no protected hook path writes) with company wording.
    CompanyWorker,
    /// Conflict-resolution sessions: inspect and `git add`/`git rm` only; the
    /// user clicks Continue themselves.
    ConflictResolve,
}

/// User-configurable deny list plus remembered MCP tool approvals.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rules {
    /// Glob patterns (`*`, `?`) over normalised path strings.
    pub deny_path_globs: Vec<String>,
    /// Case-insensitive prefixes matched against each command statement.
    pub deny_command_prefixes: Vec<String>,
    /// MCP server IDs that are currently disabled in settings.
    pub disabled_mcp_servers: HashSet<String>,
    /// Remembered "always allow" MCP approvals keyed by `(server, tool, schema_hash)`.
    pub approved_mcp_tools: HashSet<McpApprovalKey>,
    /// PH19 Git guard for AI Git sessions (default [`GitGuard::None`]).
    pub git_guard: GitGuard,
    /// Normalised/raw paths the Git guard protects from file tools and
    /// obvious shell writes (`.git`, configured `core.hooksPath`, `.husky`).
    pub git_guard_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Ask {
        category: PermissionCategory,
        /// Vietnamese, shown on the permission card.
        reason: String,
        details: Vec<String>,
    },
    Deny {
        reason: String,
    },
}

/// Why an unattended session may not do something, whatever its rules say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoDeny {
    pub category: &'static str,
    pub reason: &'static str,
}

/// Decides from what it is given alone, never from file contents, model output
/// or web pages (SEC-G3-001).
pub trait Policy: Send + Sync {
    fn evaluate(&self, action: &Action, rules: &Rules) -> Decision;

    /// What is refused when nobody is there to ask.
    fn auto_block(&self, action: &Action) -> Option<AutoDeny>;

    fn classify(&self, line: &str, shell: Shell, context: &CommandContext<'_>) -> Classification;

    fn is_read_only(&self, line: &str, shell: Shell, context: &CommandContext<'_>) -> bool;

    /// The words of each statement when the whole line may run without asking.
    /// The caller still checks on disk that it stays inside the project.
    fn plain_reads(
        &self,
        line: &str,
        shell: Shell,
        context: &CommandContext<'_>,
    ) -> Option<Vec<Vec<String>>>;

    /// Whether the step sends a form.
    fn submits(&self, kind: BrowserActionKind, target: &BrowserTargetFacts) -> bool;
}
