use std::path::PathBuf;

use futures_util::future::BoxFuture;
use serde_json::Value;
use windagent_extension_api::{HooksSettings, McpServerConfig, SkillSource, SkillsSettings};
use windagent_types::{EmployeeId, ErrorCode, WorkspaceId};

/// The audit stream the host keeps for this domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtensionAudit {
    Skill,
    Hook,
    Process,
}

/// How one skills setting changes.
#[derive(Debug, Clone)]
pub enum SkillSettingChange {
    /// Sets the enabled state of one skill in one source and scope.
    Set {
        name: String,
        source: SkillSource,
        workspace_id: Option<WorkspaceId>,
        enabled: bool,
    },
    /// Drops every profile-source state of one skill.
    RemoveProfile { name: String },
}

/// How the list of MCP servers changes.
#[derive(Debug, Clone)]
pub enum McpServersChange {
    /// Adds these servers, replacing the ones with the same id.
    Put(Vec<McpServerConfig>),
    Remove(String),
}

/// What the extension domain asks of the program around it.
pub trait ExtensionHost: Send + Sync + 'static {
    /// Current `HostSettings.skills`, read fresh each call.
    fn skills_settings(&self) -> Option<SkillsSettings>;

    /// Folder of one workspace, open first then registered.
    fn workspace_root(&self, workspace_id: &WorkspaceId) -> Option<PathBuf>;

    /// Every known workspace folder, open ones first without duplicates.
    fn known_workspace_roots(&self) -> Vec<PathBuf>;

    /// Changes one skills setting under the host's settings lock and syncs
    /// loaded sessions, exactly as a settings save does.
    fn update_skills_settings<'a>(
        &'a self,
        change: SkillSettingChange,
    ) -> BoxFuture<'a, Result<(), ErrorCode>>;

    /// Clears cached skill discovery of every loaded session.
    fn invalidate_skills(&self);

    /// Invalidates sessions and tells them skills changed: for the given
    /// workspaces, or every open one when absent.
    fn skills_changed<'a>(&'a self, workspace_ids: Option<&'a [WorkspaceId]>) -> BoxFuture<'a, ()>;

    /// Tells listeners a workspace's skills changed without clearing caches.
    fn notify_skills_changed<'a>(&'a self, workspace_id: &'a WorkspaceId) -> BoxFuture<'a, ()>;

    /// Folders of the open workspaces.
    fn open_workspace_roots(&self) -> Vec<PathBuf>;

    fn hooks_settings(&self) -> Option<HooksSettings>;

    /// Switches the hook with this key on or off in the settings.
    fn switch_hook(&self, key: String, enabled: bool) -> BoxFuture<'_, Result<(), ErrorCode>>;

    fn mcp_servers(&self) -> Vec<McpServerConfig>;

    /// Checks and saves the settings, then brings the running servers and the
    /// open sessions in line, exactly as a settings save does.
    fn change_mcp_servers(&self, change: McpServersChange) -> BoxFuture<'_, Result<(), ErrorCode>>;

    /// Gives every open session the MCP tools that are there now.
    fn refresh_mcp_sessions(&self) -> BoxFuture<'_, ()>;

    fn audit(&self, kind: ExtensionAudit, data: Value);

    fn employee_exists(&self, employee_id: &EmployeeId) -> Result<bool, ErrorCode>;

    fn has_passing_eval_run(
        &self,
        employee_id: &EmployeeId,
        version: &str,
    ) -> Result<bool, ErrorCode>;
}
