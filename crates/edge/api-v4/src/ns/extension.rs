//! Extensions: skills, MCP servers, hooks and external agents.

use std::collections::BTreeMap;

use windagent_api_macros::dto;

use crate::value::{
    Empty, EmployeeId, JobAccepted, SafeU64, Watermark, WorkspaceId,
};

crate::methods! {
    group C;
    /// Lists the skills visible in a workspace, in precedence order.
    query "skill.list" SkillList(SkillListParams) -> SkillListResult, v3 ["skills/list"];
    /// Downloads a skill into staging for review; `Job.result` is the `SkillInstallPreview`.
    job "skill.install.start" SkillInstallStart(SkillInstallStartParams) -> JobAccepted => SkillInstallPreview, v3 ["skills/install"];
    /// Installs the staged skill after review.
    command "skill.install.confirm" SkillInstallConfirm(SkillInstallConfirmParams) -> Skill, v3 ["skills/confirm_install"];
    /// Creates or replaces an authored skill and returns its new version.
    command "skill.upsert" SkillUpsert(SkillUpsertParams) -> SkillVersion, v3 ["skills/upsert"];
    /// Deletes an authored or installed skill.
    command "skill.remove" SkillRemove(SkillRemoveParams) -> Empty, v3 ["skills/remove"];
    /// Turns a skill on or off for one workspace, or for the whole profile.
    command "skill.enabled.set" SkillEnabledSet(SkillEnabledSetParams) -> Skill, v3 ["skills/set_enabled"];
    /// Lists the saved versions of a skill, newest first.
    query "skill.version.list" SkillVersionList(SkillVersionListParams) -> SkillVersionListResult, v3 ["skills/versions"];
    /// Restores an older version when the current head still matches `expected_version`.
    command "skill.version.restore" SkillVersionRestore(SkillVersionRestoreParams) -> SkillVersion, v3 ["skills/restore"];
    /// Binds a skill version to a company employee.
    command "skill.binding.set" SkillBindingSet(SkillBindingSetParams) -> SkillBinding, v3 ["skills/set_binding"];
    /// Lists the configured MCP servers with their state.
    query "mcp.list" McpList(Empty) -> McpListResult, v3 ["mcp/list"];
    /// Adds or replaces an MCP server; `secrets` holds values, never returned.
    command "mcp.upsert" McpUpsert(McpUpsertParams) -> McpServer, v3 ["mcp/upsert"];
    /// Removes an MCP server and its stored credentials.
    command "mcp.remove" McpRemove(McpServerParams) -> Empty, v3 ["mcp/remove"];
    /// Imports MCP servers from a JSON configuration.
    command "mcp.import" McpImport(McpImportParams) -> McpImportResult, v3 ["mcp/import"];
    /// Starts the login flow of a server that needs authentication.
    command "mcp.login" McpLogin(McpServerParams) -> McpServer, v3 ["mcp/login"];
    /// Removes the stored login of a server.
    command "mcp.logout" McpLogout(McpServerParams) -> McpServer, v3 ["mcp/logout"];
    /// Restarts an MCP server process.
    command "mcp.restart" McpRestart(McpServerParams) -> McpServer, v3 ["mcp/restart"];
    /// Lists the hooks of a workspace and the profile.
    query "hook.list" HookList(HookListParams) -> HookListResult, v3 ["hooks/list"];
    /// Approves the current contents of one hook.
    command "hook.approve" HookApprove(HookApproveParams) -> Hook, v3 ["hooks/approve"];
    /// Turns a hook on or off.
    command "hook.enabled.set" HookEnabledSet(HookEnabledSetParams) -> Hook, v3 ["hooks/set_enabled"];
    /// Lists the external command-line agents found on the host.
    query "agent.list" AgentList(Empty) -> AgentListResult, v3 ["agents/list"];
    /// Lists the agents of the ACP registry.
    query "agent.registry.list" AgentRegistryList(AgentRegistryListParams) -> AgentRegistryListResult, v3 ["acp/registry"];
    /// Lists the external ACP agents that can run as workers.
    query "agent.external.list" AgentExternalList(Empty) -> AgentExternalListResult, v3 ["acp/agents/list"];
    /// Probes one external agent to see whether it answers.
    command "agent.external.probe" AgentExternalProbe(AgentExternalProbeParams) -> AgentExternalProbeResult, v3 ["acp/agents/probe"];
}

crate::topics! {
    /// Skills, MCP servers, hooks and external agents.
    single "extension" ExtensionTopic => ExtensionEvent;
}

#[dto]
pub enum SkillSource {
    WorkspaceAgents,
    WorkspaceClaude,
    Profile,
    Bundled,
}

#[dto]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub source: SkillSource,
    /// File or folder of the skill on disk.
    pub path: String,
    pub enabled: bool,
    /// Another source with the same name takes precedence.
    pub shadowed: bool,
}

#[dto]
pub struct SkillListParams {
    pub workspace_id: WorkspaceId,
}

#[dto]
pub struct SkillListResult {
    pub items: Vec<Skill>,
    /// Position in topic `extension`.
    pub watermark: Watermark,
}

#[dto]
pub struct SkillInstallStartParams {
    pub source_url: String,
}

#[dto]
pub struct SkillPreviewFile {
    pub path: String,
    /// Size in bytes.
    pub size: SafeU64,
    pub binary: bool,
    /// The file runs commands when the skill is used.
    pub script: bool,
    /// File text; absent for binary or oversized files.
    pub content: Option<String>,
}

#[dto]
pub struct SkillInstallPreview {
    /// Pass to `skill.install.confirm` to install the staged files.
    pub staging_id: String,
    pub name: String,
    pub description: String,
    /// A skill with the same name exists and would be replaced.
    pub existing: bool,
    pub files: Vec<SkillPreviewFile>,
}

#[dto]
pub struct SkillInstallConfirmParams {
    pub staging_id: String,
    /// Replace a skill that already has the same name.
    pub replace: bool,
}

#[dto]
pub struct SkillUpsertParams {
    pub name: String,
    pub description: String,
    /// Markdown body below the front matter.
    pub body: String,
}

#[dto]
pub struct SkillRemoveParams {
    pub name: String,
}

#[dto]
pub struct SkillEnabledSetParams {
    pub name: String,
    pub source: SkillSource,
    /// Absent changes the profile-wide setting.
    pub workspace_id: Option<WorkspaceId>,
    pub enabled: bool,
}

/// One saved snapshot of a skill's `SKILL.md`.
#[dto]
pub struct SkillVersion {
    pub name: String,
    /// Lowercase hex SHA-256 of the stored content.
    pub version: String,
    pub created_ms: SafeU64,
    /// What created the version, such as `upsert` or `install`.
    pub note: Option<String>,
}

#[dto]
pub struct SkillVersionListParams {
    pub name: String,
}

#[dto]
pub struct SkillVersionListResult {
    /// Newest first.
    pub items: Vec<SkillVersion>,
}

#[dto]
pub struct SkillVersionRestoreParams {
    pub name: String,
    /// Version to restore, from `skill.version.list`.
    pub version: String,
    /// Current head version the caller saw; the restore fails with `conflict` when it changed.
    pub expected_version: String,
}

#[dto]
pub struct SkillBinding {
    pub employee_id: EmployeeId,
    pub skill: String,
    pub version: String,
    /// Why the version is bound without a passing eval run; absent when the eval gate passed.
    pub override_reason: Option<String>,
}

#[dto]
pub struct SkillBindingSetParams {
    pub employee_id: EmployeeId,
    pub skill: String,
    pub version: String,
    /// Required when no eval run passed for the version.
    pub override_reason: Option<String>,
}

#[dto]
pub enum McpTransport {
    Stdio {
        command: String,
        args: Vec<String>,
        env: Vec<McpVar>,
    },
    Http {
        url: String,
        headers: Vec<McpVar>,
    },
}

/// One environment variable or header; the value itself is never returned.
#[dto]
pub struct McpVar {
    pub name: String,
    /// A value is stored in the credential store for this variable.
    pub has_value: bool,
}

#[dto]
pub enum McpTransportInput {
    Stdio {
        command: String,
        args: Vec<String>,
        /// Environment variable names; their values come from `secrets`.
        env: Vec<String>,
    },
    Http {
        url: String,
        /// Header names; their values come from `secrets`.
        headers: Vec<String>,
    },
}

#[dto]
#[derive(Default)]
pub struct McpTimeouts {
    pub start_ms: Option<SafeU64>,
    pub catalog_ms: Option<SafeU64>,
    pub tool_ms: Option<SafeU64>,
}

#[dto]
pub enum McpServerState {
    Stopped,
    Starting,
    Ready,
    Failed,
    NeedsAuth,
    Disabled,
}

#[dto]
pub struct McpServer {
    pub server_id: String,
    pub transport: McpTransport,
    pub enabled: bool,
    pub timeouts: Option<McpTimeouts>,
    pub state: McpServerState,
    pub protocol_version: Option<String>,
    pub tool_count: u32,
    pub read_only_tools: u32,
    pub ask_tools: u32,
    /// Why the server is not ready, in Vietnamese.
    pub error: Option<String>,
    pub revision: SafeU64,
}

#[dto]
pub struct McpListResult {
    pub items: Vec<McpServer>,
    /// Position in topic `extension`.
    pub watermark: Watermark,
}

#[dto]
pub struct McpServerInput {
    pub server_id: String,
    pub transport: McpTransportInput,
    pub enabled: bool,
    pub timeouts: Option<McpTimeouts>,
}

#[dto]
pub struct McpUpsertParams {
    pub server: McpServerInput,
    /// Values for the environment variables or headers, by name; write-only.
    pub secrets: Option<BTreeMap<String, String>>,
    /// Required when the server already exists.
    pub expected_revision: Option<SafeU64>,
}

#[dto]
pub struct McpServerParams {
    pub server_id: String,
}

#[dto]
pub struct McpImportParams {
    pub config_json: String,
}

#[dto]
pub struct McpImportResult {
    pub servers: Vec<McpServer>,
}

#[dto]
pub enum HookSource {
    Workspace,
    Profile,
}

#[dto]
pub enum HookOnFailure {
    Ignore,
    Block,
}

#[dto]
pub struct HookScript {
    pub path: String,
    pub sha256: String,
    /// Full script text, shown in the approval dialog.
    pub content: String,
}

#[dto]
pub struct Hook {
    pub hook_id: String,
    /// Event that fires the hook, such as `PreToolUse`.
    pub event: String,
    pub matcher: Option<String>,
    pub command: String,
    pub source: HookSource,
    /// The owner approved the current contents.
    pub approved: bool,
    /// Contents hash the owner approved; differs from `hash` after an edit.
    pub approved_hash: Option<String>,
    /// Hash of the current command and scripts.
    pub hash: String,
    pub enabled: bool,
    pub on_failure: HookOnFailure,
    /// Workspace script files the command runs.
    pub scripts: Vec<HookScript>,
    /// Problems with this hook, in Vietnamese.
    pub warnings: Vec<String>,
}

#[dto]
pub struct HookListParams {
    pub workspace_id: WorkspaceId,
}

#[dto]
pub struct HookListResult {
    pub items: Vec<Hook>,
    /// Problems with the hook files that belong to no single hook, in Vietnamese.
    pub warnings: Vec<String>,
    /// Position in topic `extension`.
    pub watermark: Watermark,
}

#[dto]
pub struct HookApproveParams {
    pub workspace_id: Option<WorkspaceId>,
    pub hook_id: String,
    /// Hash of the contents the owner saw.
    pub approved_hash: String,
}

#[dto]
pub struct HookEnabledSetParams {
    pub workspace_id: Option<WorkspaceId>,
    pub hook_id: String,
    pub enabled: bool,
}

#[dto]
pub struct Agent {
    /// `codex` or `claude_code`.
    pub name: String,
    /// Executable found on the host.
    pub command: String,
    pub version: Option<String>,
    pub enabled: bool,
}

#[dto]
pub struct AgentListResult {
    pub items: Vec<Agent>,
    /// Position in topic `extension`.
    pub watermark: Watermark,
}

#[dto]
pub enum AgentInstallMethod {
    Binary,
    Npx,
    Uvx,
}

#[dto]
pub struct AgentRegistryEntry {
    pub agent_id: String,
    pub name: String,
    pub install_method: AgentInstallMethod,
    pub command: String,
    pub args: Vec<String>,
    pub description: Option<String>,
}

#[dto]
pub struct AgentRegistryListParams {
    /// Fetch a fresh registry instead of using the cache.
    pub force_refresh: Option<bool>,
}

#[dto]
pub struct AgentRegistryListResult {
    pub items: Vec<AgentRegistryEntry>,
    pub fetched_at_ms: Option<SafeU64>,
    /// The registry could not be refreshed and the cache is shown.
    pub stale: bool,
}

#[dto]
pub enum AgentSource {
    Preset,
    Registry,
    User,
}

#[dto]
pub struct ExternalAgent {
    pub agent_id: String,
    pub name: String,
    pub source: AgentSource,
    pub command: String,
    /// Command after resolving the install method; absent when it cannot be resolved.
    pub resolved_command: Option<String>,
    pub enabled: bool,
    /// A probe succeeded for the current command.
    pub probed: bool,
}

#[dto]
pub struct AgentExternalListResult {
    pub items: Vec<ExternalAgent>,
    /// Position in topic `extension`.
    pub watermark: Watermark,
}

#[dto]
pub struct AgentExternalProbeParams {
    pub agent_id: String,
}

#[dto]
pub struct AgentExternalProbeResult {
    /// The agent after the probe.
    pub agent: ExternalAgent,
    pub reachable: bool,
    pub protocol_version: Option<u32>,
    pub capabilities: Vec<String>,
    /// Why the probe failed, in Vietnamese.
    pub error: Option<String>,
}

#[dto(tag = "type", content = "data")]
pub enum ExtensionEvent {
    /// One skill as seen in a workspace.
    #[serde(rename = "skill.updated")]
    SkillUpdated { workspace_id: WorkspaceId, skill: Skill },
    #[serde(rename = "skill.removed")]
    SkillRemoved {
        workspace_id: WorkspaceId,
        name: String,
        source: SkillSource,
    },
    #[serde(rename = "mcp.updated")]
    McpUpdated(McpServer),
    #[serde(rename = "mcp.removed")]
    McpRemoved { server_id: String },
    /// Workspace whose hooks changed; absent when only the profile hooks changed.
    #[serde(rename = "hook.updated")]
    HookUpdated {
        workspace_id: Option<WorkspaceId>,
        hook: Hook,
    },
    #[serde(rename = "hook.removed")]
    HookRemoved {
        workspace_id: Option<WorkspaceId>,
        hook_id: String,
    },
    #[serde(rename = "agent.updated")]
    AgentUpdated(Agent),
    #[serde(rename = "agent.external.updated")]
    AgentExternalUpdated(ExternalAgent),
}
