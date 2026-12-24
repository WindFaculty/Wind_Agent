//! WindAgent protocol v3 contract.
//!
//! Rust types in this module are the single source of truth for the JSON Schema
//! (`crates/protocol/schema/protocol.v3.schema.json`) and the generated
//! TypeScript (`apps/desktop/src/generated/protocol.ts`).

pub mod agent_vm;
pub mod assistant;
pub mod attention;
pub mod browser;
pub mod budgets;
pub mod changeset;
pub mod checkpoint;
pub mod codec;
pub mod codegraph;
pub mod common;
pub mod company;
pub mod credentials;
pub mod error;
pub mod fs;
pub mod git;
pub mod guest_runtime;
pub mod hooks;
pub mod host;
pub mod lsp;
pub mod maintenance;
pub mod manager;
pub mod mcp;
pub mod memory;
pub mod models;
pub mod notification;
pub mod orch;
pub mod permission;
pub mod review;
pub mod session;
pub mod settings;
pub mod skills;
pub mod trigger;
pub mod usage;
pub mod vm;
pub mod workspace;
pub mod worktree;

pub use agent_vm::*;
pub use assistant::*;
pub use attention::*;
pub use browser::*;
pub use budgets::*;
pub use changeset::*;
pub use checkpoint::*;
pub use codec::{read_frame, write_frame};
pub use codegraph::*;
pub use common::*;
pub use company::*;
pub use credentials::*;
pub use error::*;
pub use fs::*;
pub use git::*;
pub use hooks::*;
pub use host::*;
pub use lsp::*;
pub use maintenance::*;
pub use manager::*;
pub use mcp::*;
pub use memory::*;
pub use models::*;
pub use notification::*;
pub use orch::*;
pub use permission::*;
pub use review::*;
pub use session::*;
pub use settings::*;
pub use skills::*;
pub use trigger::*;
pub use usage::*;
pub use vm::*;
pub use workspace::*;
pub use worktree::*;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Every method the UI may call on a protocol v3 host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub enum ClientMethod {
    #[serde(rename = "initialize")]
    Initialize,
    #[serde(rename = "shutdown")]
    Shutdown,
    #[serde(rename = "health")]
    Health,
    #[serde(rename = "host/status")]
    HostStatus,
    #[serde(rename = "workspace/open")]
    WorkspaceOpen,
    #[serde(rename = "workspace/close")]
    WorkspaceClose,
    #[serde(rename = "workspace/list")]
    WorkspaceList,
    #[serde(rename = "workspace/set_storage")]
    WorkspaceSetStorage,
    #[serde(rename = "workspace/revoke_write")]
    WorkspaceRevokeWrite,
    #[serde(rename = "workspace/grant_write")]
    WorkspaceGrantWrite,
    #[serde(rename = "fs/tree")]
    FsTree,
    #[serde(rename = "fs/read")]
    FsRead,
    #[serde(rename = "fs/write")]
    FsWrite,
    #[serde(rename = "fs/search")]
    FsSearch,
    #[serde(rename = "session/new")]
    SessionNew,
    #[serde(rename = "session/list")]
    SessionList,
    #[serde(rename = "session/load")]
    SessionLoad,
    #[serde(rename = "session/prompt")]
    SessionPrompt,
    #[serde(rename = "session/cancel")]
    SessionCancel,
    #[serde(rename = "session/steer")]
    SessionSteer,
    #[serde(rename = "session/set_model")]
    SessionSetModel,
    #[serde(rename = "session/resume")]
    SessionResume,
    #[serde(rename = "session/compact")]
    SessionCompact,
    #[serde(rename = "session/delete")]
    SessionDelete,
    #[serde(rename = "session/rename")]
    SessionRename,
    #[serde(rename = "session/set_mode")]
    SessionSetMode,
    #[serde(rename = "plan/execute")]
    PlanExecute,
    #[serde(rename = "spec/get")]
    SpecGet,
    #[serde(rename = "spec/update_task")]
    SpecUpdateTask,
    #[serde(rename = "permission/respond")]
    PermissionRespond,
    #[serde(rename = "changeset/list")]
    ChangesetList,
    #[serde(rename = "changeset/get")]
    ChangesetGet,
    #[serde(rename = "changeset/review")]
    ChangesetReview,
    #[serde(rename = "review/note.add")]
    ReviewNoteAdd,
    #[serde(rename = "review/note.update")]
    ReviewNoteUpdate,
    #[serde(rename = "review/note.resolve")]
    ReviewNoteResolve,
    #[serde(rename = "review/note.delete")]
    ReviewNoteDelete,
    #[serde(rename = "review/note.list")]
    ReviewNoteList,
    #[serde(rename = "git/status")]
    GitStatus,
    #[serde(rename = "git/commit")]
    GitCommit,
    #[serde(rename = "git/push")]
    GitPush,
    #[serde(rename = "git/continue")]
    GitContinue,
    #[serde(rename = "git/generate_commit")]
    GitGenerateCommit,
    #[serde(rename = "git/generate_pr")]
    GitGeneratePr,
    #[serde(rename = "git/fix_commit_failure")]
    GitFixCommitFailure,
    #[serde(rename = "git/resolve_conflicts")]
    GitResolveConflicts,
    #[serde(rename = "git/ci_failures")]
    GitCiFailures,
    #[serde(rename = "git/ci_log")]
    GitCiLog,
    #[serde(rename = "git/ci_fix_task")]
    GitCiFixTask,
    #[serde(rename = "models/list")]
    ModelsList,
    #[serde(rename = "models/refresh")]
    ModelsRefresh,
    #[serde(rename = "providers/list")]
    ProvidersList,
    #[serde(rename = "providers/upsert")]
    ProvidersUpsert,
    #[serde(rename = "providers/remove")]
    ProvidersRemove,
    #[serde(rename = "providers/test")]
    ProvidersTest,
    #[serde(rename = "ollama/status")]
    OllamaStatus,
    #[serde(rename = "ollama/pull")]
    OllamaPull,
    #[serde(rename = "budgets/status")]
    BudgetsStatus,
    #[serde(rename = "browser/status")]
    BrowserStatus,
    #[serde(rename = "browser/open_profile")]
    BrowserOpenProfile,
    #[serde(rename = "browser/takeover")]
    BrowserTakeover,
    #[serde(rename = "browser/resume")]
    BrowserResume,
    #[serde(rename = "browser/stop")]
    BrowserStop,
    #[serde(rename = "credentials/prompt")]
    CredentialsPrompt,
    #[serde(rename = "credentials/delete")]
    CredentialsDelete,
    #[serde(rename = "credentials/status")]
    CredentialsStatus,
    #[serde(rename = "usage/summary")]
    UsageSummary,
    #[serde(rename = "usage/calls")]
    UsageCalls,
    #[serde(rename = "settings/get")]
    SettingsGet,
    #[serde(rename = "settings/update")]
    SettingsUpdate,
    #[serde(rename = "agents/list")]
    AgentsList,
    #[serde(rename = "blob/read")]
    BlobRead,
    #[serde(rename = "skills/list")]
    SkillsList,
    #[serde(rename = "skills/install")]
    SkillsInstall,
    #[serde(rename = "skills/confirm_install")]
    SkillsConfirmInstall,
    #[serde(rename = "skills/upsert")]
    SkillsUpsert,
    #[serde(rename = "skills/remove")]
    SkillsRemove,
    #[serde(rename = "skills/set_enabled")]
    SkillsSetEnabled,
    #[serde(rename = "skills/versions")]
    SkillsVersions,
    #[serde(rename = "skills/restore")]
    SkillsRestore,
    #[serde(rename = "skills/set_binding")]
    SkillsSetBinding,
    #[serde(rename = "mcp/list")]
    McpList,
    #[serde(rename = "mcp/upsert")]
    McpUpsert,
    #[serde(rename = "mcp/remove")]
    McpRemove,
    #[serde(rename = "mcp/import")]
    McpImport,
    #[serde(rename = "mcp/login")]
    McpLogin,
    #[serde(rename = "mcp/logout")]
    McpLogout,
    #[serde(rename = "mcp/restart")]
    McpRestart,
    #[serde(rename = "hooks/list")]
    HooksList,
    #[serde(rename = "hooks/approve")]
    HooksApprove,
    #[serde(rename = "hooks/set_enabled")]
    HooksSetEnabled,
    #[serde(rename = "memory/list")]
    MemoryList,
    #[serde(rename = "memory/update")]
    MemoryUpdate,
    #[serde(rename = "memory/delete")]
    MemoryDelete,
    #[serde(rename = "memory/undo")]
    MemoryUndo,
    #[serde(rename = "checkpoint/list")]
    CheckpointList,
    #[serde(rename = "checkpoint/diff")]
    CheckpointDiff,
    #[serde(rename = "checkpoint/restore")]
    CheckpointRestore,
    #[serde(rename = "lsp/install")]
    LspInstall,
    #[serde(rename = "schedule/list")]
    ScheduleList,
    #[serde(rename = "schedule/upsert")]
    ScheduleUpsert,
    #[serde(rename = "schedule/remove")]
    ScheduleRemove,
    #[serde(rename = "schedule/run_now")]
    ScheduleRunNow,
    #[serde(rename = "schedule/pause")]
    SchedulePause,
    #[serde(rename = "run/list")]
    RunList,
    #[serde(rename = "run/get")]
    RunGet,
    #[serde(rename = "run/cancel")]
    RunCancel,
    #[serde(rename = "run/retry")]
    RunRetry,
    #[serde(rename = "approvals/list")]
    ApprovalsList,
    #[serde(rename = "approvals/decide")]
    ApprovalsDecide,
    #[serde(rename = "background/set_enabled")]
    BackgroundSetEnabled,
    #[serde(rename = "manager/summary")]
    ManagerSummary,
    #[serde(rename = "acp/registry")]
    AcpRegistry,
    #[serde(rename = "acp/agents/list")]
    AcpAgentsList,
    #[serde(rename = "acp/agents/probe")]
    AcpAgentsProbe,
    #[serde(rename = "vm/status")]
    VmStatus,
    #[serde(rename = "vm/stop")]
    VmStop,
    #[serde(rename = "vm/kill")]
    VmKill,
    #[serde(rename = "vm/resize")]
    VmResize,
    #[serde(rename = "vm/resources")]
    VmResources,
    #[serde(rename = "vm/resources_set")]
    VmResourcesSet,
    #[serde(rename = "vm/set_network")]
    VmSetNetwork,
    #[serde(rename = "vm/import")]
    VmImport,
    #[serde(rename = "vm/export")]
    VmExport,
    #[serde(rename = "vm/delete")]
    VmDelete,
    #[serde(rename = "vm/log")]
    VmLog,
    #[serde(rename = "vm/resolve_conflict")]
    VmResolveConflict,
    #[serde(rename = "vm/list")]
    VmList,
    #[serde(rename = "vm/exec_list")]
    VmExecList,
    #[serde(rename = "vm/exec_cancel")]
    VmExecCancel,
    #[serde(rename = "vm/exec_stdin")]
    VmExecStdin,
    #[serde(rename = "vm/processes")]
    VmProcesses,
    #[serde(rename = "vm/console")]
    VmConsole,
    #[serde(rename = "vm/changes")]
    VmChanges,
    #[serde(rename = "vm/diff")]
    VmDiff,
    #[serde(rename = "vm/sync_log")]
    VmSyncLog,
    #[serde(rename = "vm/display_open")]
    VmDisplayOpen,
    #[serde(rename = "vm/display_close")]
    VmDisplayClose,
    #[serde(rename = "vm/display_status")]
    VmDisplayStatus,
    #[serde(rename = "vm/display_ticket")]
    VmDisplayTicket,
    #[serde(rename = "vm/display_lease")]
    VmDisplayLease,
    #[serde(rename = "vm/orphans")]
    VmOrphans,
    #[serde(rename = "vm/gui_template")]
    VmGuiTemplate,
    #[serde(rename = "vm/exec_output")]
    VmExecOutput,
    #[serde(rename = "vm/exec_forget")]
    VmExecForget,
    #[serde(rename = "vm/terminal_open")]
    VmTerminalOpen,
    #[serde(rename = "vm/terminal_read")]
    VmTerminalRead,
    #[serde(rename = "vm/terminal_write")]
    VmTerminalWrite,
    #[serde(rename = "vm/terminal_resize")]
    VmTerminalResize,
    #[serde(rename = "vm/terminal_close")]
    VmTerminalClose,
    #[serde(rename = "agent_vm/status")]
    AgentVmStatus,
    #[serde(rename = "agent_vm/start")]
    AgentVmStart,
    #[serde(rename = "agent_vm/stop")]
    AgentVmStop,
    #[serde(rename = "agent_vm/set_resources")]
    AgentVmSetResources,
    #[serde(rename = "agent_vm/resize_disk")]
    AgentVmResizeDisk,
    #[serde(rename = "agent_vm/build_template")]
    AgentVmBuildTemplate,
    #[serde(rename = "agent_vm/cleanup")]
    AgentVmCleanup,
    #[serde(rename = "company/start")]
    CompanyStart,
    #[serde(rename = "company/org/get")]
    CompanyOrgGet,
    #[serde(rename = "company/task/list")]
    CompanyTaskList,
    #[serde(rename = "company/pause")]
    CompanyPause,
    #[serde(rename = "company/org/upsert")]
    CompanyOrgUpsert,
    #[serde(rename = "company/employee/upsert")]
    CompanyEmployeeUpsert,
    #[serde(rename = "company/employee/set_enabled")]
    CompanyEmployeeSetEnabled,
    #[serde(rename = "company/project/upsert")]
    CompanyProjectUpsert,
    #[serde(rename = "company/project/list")]
    CompanyProjectList,
    #[serde(rename = "company/eval/suite/upsert")]
    CompanyEvalSuiteUpsert,
    #[serde(rename = "company/eval/run")]
    CompanyEvalRun,
    #[serde(rename = "company/eval/get")]
    CompanyEvalGet,
    #[serde(rename = "company/team/list")]
    CompanyTeamList,
    #[serde(rename = "company/team/install")]
    CompanyTeamInstall,
    #[serde(rename = "company/team/uninstall")]
    CompanyTeamUninstall,
    #[serde(rename = "company/connector/upsert")]
    CompanyConnectorUpsert,
    #[serde(rename = "company/connector/list")]
    CompanyConnectorList,
    #[serde(rename = "company/summary")]
    CompanySummary,
    #[serde(rename = "company/orchestration_core.rollback")]
    CompanyOrchestrationCoreRollback,
    #[serde(rename = "assistant/status")]
    AssistantStatus,
    #[serde(rename = "assistant/list_sources")]
    AssistantListSources,
    #[serde(rename = "assistant/start")]
    AssistantStart,
    #[serde(rename = "assistant/stop")]
    AssistantStop,
    #[serde(rename = "assistant/send_audio")]
    AssistantSendAudio,
    #[serde(rename = "assistant/send_text")]
    AssistantSendText,
    #[serde(rename = "assistant/set_capture")]
    AssistantSetCapture,
    #[serde(rename = "assistant/set_context")]
    AssistantSetContext,
    #[serde(rename = "orch/run.list")]
    OrchRunList,
    #[serde(rename = "orch/run.get")]
    OrchRunGet,
    #[serde(rename = "orch/task.list")]
    OrchTaskList,
    #[serde(rename = "orch/worker.stop")]
    OrchWorkerStop,
    #[serde(rename = "orch/worker.retry")]
    OrchWorkerRetry,
    #[serde(rename = "orch/worker.abandon")]
    OrchWorkerAbandon,
    #[serde(rename = "orch/gate.resolve")]
    OrchGateResolve,
    #[serde(rename = "orch/message.reply")]
    OrchMessageReply,
    #[serde(rename = "orch/message.list")]
    OrchMessageList,
    #[serde(rename = "orch/trigger.list")]
    OrchTriggerList,
    #[serde(rename = "orch/trigger.upsert")]
    OrchTriggerUpsert,
    #[serde(rename = "orch/trigger.remove")]
    OrchTriggerRemove,
    #[serde(rename = "orch/trigger.poll")]
    OrchTriggerPoll,
    #[serde(rename = "orch/attention.list")]
    OrchAttentionList,
    #[serde(rename = "orch/attention.dismiss")]
    OrchAttentionDismiss,
    #[serde(rename = "worktree/list")]
    WorktreeList,
    #[serde(rename = "worktree/cleanup_preview")]
    WorktreeCleanupPreview,
    #[serde(rename = "worktree/cleanup_apply")]
    WorktreeCleanupApply,
    #[serde(rename = "look_around/list")]
    LookAroundList,
    #[serde(rename = "look_around/run_now")]
    LookAroundRunNow,
    #[serde(rename = "look_around/dismiss")]
    LookAroundDismiss,
    #[serde(rename = "codegraph/status")]
    CodegraphStatus,
    #[serde(rename = "codegraph/map")]
    CodegraphMap,
    #[serde(rename = "codegraph/search")]
    CodegraphSearch,
    #[serde(rename = "codegraph/inspect")]
    CodegraphInspect,
    #[serde(rename = "codegraph/neighbors")]
    CodegraphNeighbors,
    #[serde(rename = "codegraph/flow")]
    CodegraphFlow,
    #[serde(rename = "codegraph/impact")]
    CodegraphImpact,
    #[serde(rename = "codegraph/semantic_refresh")]
    CodegraphSemanticRefresh,
    #[serde(rename = "codegraph/trace_control")]
    CodegraphTraceControl,
    #[serde(rename = "codegraph/trace_list")]
    CodegraphTraceList,
    #[serde(rename = "codegraph/trace_get")]
    CodegraphTraceGet,
    #[serde(rename = "memory/upkeep/run")]
    MemoryUpkeepRun,
    #[serde(rename = "memory/upkeep/list")]
    MemoryUpkeepList,
    #[serde(rename = "company/employee/doc/get")]
    CompanyEmployeeDocGet,
    #[serde(rename = "company/employee/doc/update")]
    CompanyEmployeeDocUpdate,
    #[serde(rename = "assistant/set_mode")]
    AssistantSetMode,
    #[serde(rename = "assistant/run_task")]
    AssistantRunTask,
    #[serde(rename = "assistant/stop_task")]
    AssistantStopTask,
    #[serde(rename = "assistant/confirm_reply")]
    AssistantConfirmReply,
    #[serde(rename = "assistant/transcribe")]
    AssistantTranscribe,
    #[serde(rename = "assistant/set_config")]
    AssistantSetConfig,
}

impl ClientMethod {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Initialize => INITIALIZE,
            Self::Shutdown => SHUTDOWN,
            Self::Health => HEALTH,
            Self::HostStatus => HOST_STATUS,
            Self::WorkspaceOpen => WORKSPACE_OPEN,
            Self::WorkspaceClose => WORKSPACE_CLOSE,
            Self::WorkspaceList => WORKSPACE_LIST,
            Self::WorkspaceSetStorage => WORKSPACE_SET_STORAGE,
            Self::WorkspaceRevokeWrite => WORKSPACE_REVOKE_WRITE,
            Self::WorkspaceGrantWrite => WORKSPACE_GRANT_WRITE,
            Self::FsTree => FS_TREE,
            Self::FsRead => FS_READ,
            Self::FsWrite => FS_WRITE,
            Self::FsSearch => FS_SEARCH,
            Self::SessionNew => SESSION_NEW,
            Self::SessionList => SESSION_LIST,
            Self::SessionLoad => SESSION_LOAD,
            Self::SessionPrompt => SESSION_PROMPT,
            Self::SessionCancel => SESSION_CANCEL,
            Self::SessionSteer => SESSION_STEER,
            Self::SessionSetModel => SESSION_SET_MODEL,
            Self::SessionResume => SESSION_RESUME,
            Self::SessionCompact => SESSION_COMPACT,
            Self::SessionDelete => SESSION_DELETE,
            Self::SessionRename => SESSION_RENAME,
            Self::SessionSetMode => SESSION_SET_MODE,
            Self::PlanExecute => PLAN_EXECUTE,
            Self::SpecGet => SPEC_GET,
            Self::SpecUpdateTask => SPEC_UPDATE_TASK,
            Self::PermissionRespond => PERMISSION_RESPOND,
            Self::ChangesetList => CHANGESET_LIST,
            Self::ChangesetGet => CHANGESET_GET,
            Self::ChangesetReview => CHANGESET_REVIEW,
            Self::ReviewNoteAdd => REVIEW_NOTE_ADD,
            Self::ReviewNoteUpdate => REVIEW_NOTE_UPDATE,
            Self::ReviewNoteResolve => REVIEW_NOTE_RESOLVE,
            Self::ReviewNoteDelete => REVIEW_NOTE_DELETE,
            Self::ReviewNoteList => REVIEW_NOTE_LIST,
            Self::GitStatus => GIT_STATUS,
            Self::GitCommit => GIT_COMMIT,
            Self::GitPush => GIT_PUSH,
            Self::GitContinue => GIT_CONTINUE,
            Self::GitGenerateCommit => GIT_GENERATE_COMMIT,
            Self::GitGeneratePr => GIT_GENERATE_PR,
            Self::GitFixCommitFailure => GIT_FIX_COMMIT_FAILURE,
            Self::GitResolveConflicts => GIT_RESOLVE_CONFLICTS,
            Self::GitCiFailures => GIT_CI_FAILURES,
            Self::GitCiLog => GIT_CI_LOG,
            Self::GitCiFixTask => GIT_CI_FIX_TASK,
            Self::ModelsList => MODELS_LIST,
            Self::ModelsRefresh => MODELS_REFRESH,
            Self::ProvidersList => PROVIDERS_LIST,
            Self::ProvidersUpsert => PROVIDERS_UPSERT,
            Self::ProvidersRemove => PROVIDERS_REMOVE,
            Self::ProvidersTest => PROVIDERS_TEST,
            Self::OllamaStatus => OLLAMA_STATUS,
            Self::OllamaPull => OLLAMA_PULL,
            Self::BudgetsStatus => BUDGETS_STATUS,
            Self::BrowserStatus => BROWSER_STATUS,
            Self::BrowserOpenProfile => BROWSER_OPEN_PROFILE,
            Self::BrowserTakeover => BROWSER_TAKEOVER,
            Self::BrowserResume => BROWSER_RESUME,
            Self::BrowserStop => BROWSER_STOP,
            Self::CredentialsPrompt => CREDENTIALS_PROMPT,
            Self::CredentialsDelete => CREDENTIALS_DELETE,
            Self::CredentialsStatus => CREDENTIALS_STATUS,
            Self::UsageSummary => USAGE_SUMMARY,
            Self::UsageCalls => USAGE_CALLS,
            Self::SettingsGet => SETTINGS_GET,
            Self::SettingsUpdate => SETTINGS_UPDATE,
            Self::AgentsList => AGENTS_LIST,
            Self::BlobRead => BLOB_READ,
            Self::SkillsList => SKILLS_LIST,
            Self::SkillsInstall => SKILLS_INSTALL,
            Self::SkillsConfirmInstall => SKILLS_CONFIRM_INSTALL,
            Self::SkillsUpsert => SKILLS_UPSERT,
            Self::SkillsRemove => SKILLS_REMOVE,
            Self::SkillsSetEnabled => SKILLS_SET_ENABLED,
            Self::SkillsVersions => SKILLS_VERSIONS,
            Self::SkillsRestore => SKILLS_RESTORE,
            Self::SkillsSetBinding => SKILLS_SET_BINDING,
            Self::McpList => MCP_LIST,
            Self::McpUpsert => MCP_UPSERT,
            Self::McpRemove => MCP_REMOVE,
            Self::McpImport => MCP_IMPORT,
            Self::McpLogin => MCP_LOGIN,
            Self::McpLogout => MCP_LOGOUT,
            Self::McpRestart => MCP_RESTART,
            Self::HooksList => HOOKS_LIST,
            Self::HooksApprove => HOOKS_APPROVE,
            Self::HooksSetEnabled => HOOKS_SET_ENABLED,
            Self::MemoryList => MEMORY_LIST,
            Self::MemoryUpdate => MEMORY_UPDATE,
            Self::MemoryDelete => MEMORY_DELETE,
            Self::MemoryUndo => MEMORY_UNDO,
            Self::CheckpointList => CHECKPOINT_LIST,
            Self::CheckpointDiff => CHECKPOINT_DIFF,
            Self::CheckpointRestore => CHECKPOINT_RESTORE,
            Self::LspInstall => LSP_INSTALL,
            Self::ScheduleList => SCHEDULE_LIST,
            Self::ScheduleUpsert => SCHEDULE_UPSERT,
            Self::ScheduleRemove => SCHEDULE_REMOVE,
            Self::ScheduleRunNow => SCHEDULE_RUN_NOW,
            Self::SchedulePause => SCHEDULE_PAUSE,
            Self::RunList => RUN_LIST,
            Self::RunGet => RUN_GET,
            Self::RunCancel => RUN_CANCEL,
            Self::RunRetry => RUN_RETRY,
            Self::ApprovalsList => APPROVALS_LIST,
            Self::ApprovalsDecide => APPROVALS_DECIDE,
            Self::BackgroundSetEnabled => BACKGROUND_SET_ENABLED,
            Self::ManagerSummary => MANAGER_SUMMARY,
            Self::WorktreeList => WORKTREE_LIST,
            Self::WorktreeCleanupPreview => WORKTREE_CLEANUP_PREVIEW,
            Self::WorktreeCleanupApply => WORKTREE_CLEANUP_APPLY,
            Self::AcpRegistry => ACP_REGISTRY,
            Self::AcpAgentsList => ACP_AGENTS_LIST,
            Self::AcpAgentsProbe => ACP_AGENTS_PROBE,
            Self::VmStatus => VM_STATUS,
            Self::VmStop => VM_STOP,
            Self::VmKill => VM_KILL,
            Self::VmResize => VM_RESIZE,
            Self::VmResources => VM_RESOURCES,
            Self::VmResourcesSet => VM_RESOURCES_SET,
            Self::VmSetNetwork => VM_SET_NETWORK,
            Self::VmImport => VM_IMPORT,
            Self::VmExport => VM_EXPORT,
            Self::VmDelete => VM_DELETE,
            Self::VmLog => VM_LOG,
            Self::VmResolveConflict => VM_RESOLVE_CONFLICT,
            Self::VmList => VM_LIST,
            Self::VmExecList => VM_EXEC_LIST,
            Self::VmExecCancel => VM_EXEC_CANCEL,
            Self::VmExecStdin => VM_EXEC_STDIN,
            Self::VmProcesses => VM_PROCESSES,
            Self::VmConsole => VM_CONSOLE,
            Self::VmChanges => VM_CHANGES,
            Self::VmDiff => VM_DIFF,
            Self::VmSyncLog => VM_SYNC_LOG,
            Self::VmDisplayOpen => VM_DISPLAY_OPEN,
            Self::VmDisplayClose => VM_DISPLAY_CLOSE,
            Self::VmDisplayStatus => VM_DISPLAY_STATUS,
            Self::VmDisplayTicket => VM_DISPLAY_TICKET,
            Self::VmDisplayLease => VM_DISPLAY_LEASE,
            Self::VmOrphans => VM_ORPHANS,
            Self::VmGuiTemplate => VM_GUI_TEMPLATE,
            Self::VmExecOutput => VM_EXEC_OUTPUT,
            Self::VmExecForget => VM_EXEC_FORGET,
            Self::VmTerminalOpen => VM_TERMINAL_OPEN,
            Self::VmTerminalRead => VM_TERMINAL_READ,
            Self::VmTerminalWrite => VM_TERMINAL_WRITE,
            Self::VmTerminalResize => VM_TERMINAL_RESIZE,
            Self::VmTerminalClose => VM_TERMINAL_CLOSE,
            Self::AgentVmStatus => AGENT_VM_STATUS,
            Self::AgentVmStart => AGENT_VM_START,
            Self::AgentVmStop => AGENT_VM_STOP,
            Self::AgentVmSetResources => AGENT_VM_SET_RESOURCES,
            Self::AgentVmResizeDisk => AGENT_VM_RESIZE_DISK,
            Self::AgentVmBuildTemplate => AGENT_VM_BUILD_TEMPLATE,
            Self::AgentVmCleanup => AGENT_VM_CLEANUP,
            Self::CompanyStart => COMPANY_START,
            Self::CompanyOrgGet => COMPANY_ORG_GET,
            Self::CompanyTaskList => COMPANY_TASK_LIST,
            Self::CompanyPause => COMPANY_PAUSE,
            Self::CompanyOrgUpsert => COMPANY_ORG_UPSERT,
            Self::CompanyEmployeeUpsert => COMPANY_EMPLOYEE_UPSERT,
            Self::CompanyEmployeeSetEnabled => COMPANY_EMPLOYEE_SET_ENABLED,
            Self::CompanyProjectUpsert => COMPANY_PROJECT_UPSERT,
            Self::CompanyProjectList => COMPANY_PROJECT_LIST,
            Self::CompanyEvalSuiteUpsert => COMPANY_EVAL_SUITE_UPSERT,
            Self::CompanyEvalRun => COMPANY_EVAL_RUN,
            Self::CompanyEvalGet => COMPANY_EVAL_GET,
            Self::CompanyTeamList => COMPANY_TEAM_LIST,
            Self::CompanyTeamInstall => COMPANY_TEAM_INSTALL,
            Self::CompanyTeamUninstall => COMPANY_TEAM_UNINSTALL,
            Self::CompanyConnectorUpsert => COMPANY_CONNECTOR_UPSERT,
            Self::CompanyConnectorList => COMPANY_CONNECTOR_LIST,
            Self::CompanySummary => COMPANY_SUMMARY,
            Self::CompanyOrchestrationCoreRollback => COMPANY_ORCHESTRATION_CORE_ROLLBACK,
            Self::AssistantStatus => ASSISTANT_STATUS,
            Self::AssistantListSources => ASSISTANT_LIST_SOURCES,
            Self::AssistantStart => ASSISTANT_START,
            Self::AssistantStop => ASSISTANT_STOP,
            Self::AssistantSendAudio => ASSISTANT_SEND_AUDIO,
            Self::AssistantSendText => ASSISTANT_SEND_TEXT,
            Self::AssistantSetCapture => ASSISTANT_SET_CAPTURE,
            Self::AssistantSetContext => ASSISTANT_SET_CONTEXT,
            Self::OrchRunList => ORCH_RUN_LIST,
            Self::OrchRunGet => ORCH_RUN_GET,
            Self::OrchTaskList => ORCH_TASK_LIST,
            Self::OrchWorkerStop => ORCH_WORKER_STOP,
            Self::OrchWorkerRetry => ORCH_WORKER_RETRY,
            Self::OrchWorkerAbandon => ORCH_WORKER_ABANDON,
            Self::OrchGateResolve => ORCH_GATE_RESOLVE,
            Self::OrchMessageReply => ORCH_MESSAGE_REPLY,
            Self::OrchMessageList => ORCH_MESSAGE_LIST,
            Self::OrchTriggerList => ORCH_TRIGGER_LIST,
            Self::OrchTriggerUpsert => ORCH_TRIGGER_UPSERT,
            Self::OrchTriggerRemove => ORCH_TRIGGER_REMOVE,
            Self::OrchTriggerPoll => ORCH_TRIGGER_POLL,
            Self::OrchAttentionList => ORCH_ATTENTION_LIST,
            Self::OrchAttentionDismiss => ORCH_ATTENTION_DISMISS,
            Self::LookAroundList => LOOK_AROUND_LIST,
            Self::LookAroundRunNow => LOOK_AROUND_RUN_NOW,
            Self::LookAroundDismiss => LOOK_AROUND_DISMISS,
            Self::CodegraphStatus => CODEGRAPH_STATUS,
            Self::CodegraphMap => CODEGRAPH_MAP,
            Self::CodegraphSearch => CODEGRAPH_SEARCH,
            Self::CodegraphInspect => CODEGRAPH_INSPECT,
            Self::CodegraphNeighbors => CODEGRAPH_NEIGHBORS,
            Self::CodegraphFlow => CODEGRAPH_FLOW,
            Self::CodegraphImpact => CODEGRAPH_IMPACT,
            Self::CodegraphSemanticRefresh => CODEGRAPH_SEMANTIC_REFRESH,
            Self::CodegraphTraceControl => CODEGRAPH_TRACE_CONTROL,
            Self::CodegraphTraceList => CODEGRAPH_TRACE_LIST,
            Self::CodegraphTraceGet => CODEGRAPH_TRACE_GET,
            Self::MemoryUpkeepRun => MEMORY_UPKEEP_RUN,
            Self::MemoryUpkeepList => MEMORY_UPKEEP_LIST,
            Self::CompanyEmployeeDocGet => COMPANY_EMPLOYEE_DOC_GET,
            Self::CompanyEmployeeDocUpdate => COMPANY_EMPLOYEE_DOC_UPDATE,
            Self::AssistantSetMode => ASSISTANT_SET_MODE,
            Self::AssistantRunTask => ASSISTANT_RUN_TASK,
            Self::AssistantStopTask => ASSISTANT_STOP_TASK,
            Self::AssistantConfirmReply => ASSISTANT_CONFIRM_REPLY,
            Self::AssistantTranscribe => ASSISTANT_TRANSCRIBE,
            Self::AssistantSetConfig => ASSISTANT_SET_CONFIG,
        }
    }

    #[must_use]
    pub const fn capability(&self) -> &'static str {
        capability_for(*self)
    }
}

/// Capability that gates `method`. Host lifecycle methods use the implicit
/// [`IMPLICIT_CAPABILITY`], which is always available and not negotiated.
#[must_use]
pub const fn capability_for(method: ClientMethod) -> &'static str {
    match method {
        ClientMethod::Initialize
        | ClientMethod::Shutdown
        | ClientMethod::Health
        | ClientMethod::HostStatus => IMPLICIT_CAPABILITY,
        ClientMethod::WorkspaceOpen
        | ClientMethod::WorkspaceClose
        | ClientMethod::WorkspaceList
        | ClientMethod::WorkspaceSetStorage
        | ClientMethod::WorkspaceRevokeWrite
        | ClientMethod::WorkspaceGrantWrite => "workspace",
        ClientMethod::FsTree
        | ClientMethod::FsRead
        | ClientMethod::FsWrite
        | ClientMethod::FsSearch => "fs",
        ClientMethod::SessionNew
        | ClientMethod::SessionList
        | ClientMethod::SessionLoad
        | ClientMethod::SessionPrompt
        | ClientMethod::SessionCancel
        | ClientMethod::SessionSteer
        | ClientMethod::SessionSetModel
        | ClientMethod::SessionResume
        | ClientMethod::SessionCompact
        | ClientMethod::SessionDelete
        | ClientMethod::SessionRename
        | ClientMethod::SessionSetMode
        | ClientMethod::PlanExecute
        | ClientMethod::SpecGet
        | ClientMethod::SpecUpdateTask => "session",
        ClientMethod::PermissionRespond => "permission",
        ClientMethod::ChangesetList
        | ClientMethod::ChangesetGet
        | ClientMethod::ChangesetReview
        | ClientMethod::ReviewNoteAdd
        | ClientMethod::ReviewNoteUpdate
        | ClientMethod::ReviewNoteResolve
        | ClientMethod::ReviewNoteDelete
        | ClientMethod::ReviewNoteList => "changeset",
        ClientMethod::GitStatus
        | ClientMethod::GitCommit
        | ClientMethod::GitPush
        | ClientMethod::GitContinue
        | ClientMethod::GitGenerateCommit
        | ClientMethod::GitGeneratePr
        | ClientMethod::GitFixCommitFailure
        | ClientMethod::GitResolveConflicts
        | ClientMethod::GitCiFailures
        | ClientMethod::GitCiLog
        | ClientMethod::GitCiFixTask => "workspace",
        ClientMethod::ModelsList
        | ClientMethod::ModelsRefresh
        | ClientMethod::ProvidersList
        | ClientMethod::ProvidersUpsert
        | ClientMethod::ProvidersRemove
        | ClientMethod::ProvidersTest
        | ClientMethod::OllamaStatus
        | ClientMethod::OllamaPull => "models",
        ClientMethod::BudgetsStatus => "usage",
        ClientMethod::BrowserStatus
        | ClientMethod::BrowserOpenProfile
        | ClientMethod::BrowserTakeover
        | ClientMethod::BrowserResume
        | ClientMethod::BrowserStop => "browser",
        ClientMethod::CredentialsPrompt
        | ClientMethod::CredentialsDelete
        | ClientMethod::CredentialsStatus => "credentials",
        ClientMethod::UsageSummary | ClientMethod::UsageCalls => "usage",
        ClientMethod::SettingsGet | ClientMethod::SettingsUpdate => "settings",
        ClientMethod::AgentsList => "agents",
        ClientMethod::BlobRead => "blob",
        ClientMethod::SkillsList
        | ClientMethod::SkillsInstall
        | ClientMethod::SkillsConfirmInstall
        | ClientMethod::SkillsUpsert
        | ClientMethod::SkillsRemove
        | ClientMethod::SkillsSetEnabled
        | ClientMethod::SkillsVersions
        | ClientMethod::SkillsRestore
        | ClientMethod::SkillsSetBinding => "skills",
        ClientMethod::McpList
        | ClientMethod::McpUpsert
        | ClientMethod::McpRemove
        | ClientMethod::McpImport
        | ClientMethod::McpLogin
        | ClientMethod::McpLogout
        | ClientMethod::McpRestart => "mcp",
        ClientMethod::HooksList | ClientMethod::HooksApprove | ClientMethod::HooksSetEnabled => {
            "hooks"
        }
        ClientMethod::MemoryList
        | ClientMethod::MemoryUpdate
        | ClientMethod::MemoryDelete
        | ClientMethod::MemoryUndo
        | ClientMethod::MemoryUpkeepRun
        | ClientMethod::MemoryUpkeepList => "memory",
        ClientMethod::CheckpointList
        | ClientMethod::CheckpointDiff
        | ClientMethod::CheckpointRestore => "checkpoint",
        ClientMethod::LspInstall => "lsp",
        ClientMethod::ScheduleList
        | ClientMethod::ScheduleUpsert
        | ClientMethod::ScheduleRemove
        | ClientMethod::ScheduleRunNow
        | ClientMethod::SchedulePause => "schedules",
        ClientMethod::RunList
        | ClientMethod::RunGet
        | ClientMethod::RunCancel
        | ClientMethod::RunRetry
        | ClientMethod::ApprovalsList
        | ClientMethod::ApprovalsDecide
        | ClientMethod::BackgroundSetEnabled
        | ClientMethod::ManagerSummary
        | ClientMethod::WorktreeList
        | ClientMethod::WorktreeCleanupPreview
        | ClientMethod::WorktreeCleanupApply
        | ClientMethod::CompanyStart
        | ClientMethod::CompanyOrgGet
        | ClientMethod::CompanyTaskList
        | ClientMethod::CompanyPause
        | ClientMethod::CompanyOrgUpsert
        | ClientMethod::CompanyEmployeeUpsert
        | ClientMethod::CompanyEmployeeSetEnabled
        | ClientMethod::CompanyProjectUpsert
        | ClientMethod::CompanyProjectList
        | ClientMethod::CompanyEvalSuiteUpsert
        | ClientMethod::CompanyEvalRun
        | ClientMethod::CompanyEvalGet
        | ClientMethod::CompanyTeamList
        | ClientMethod::CompanyTeamInstall
        | ClientMethod::CompanyTeamUninstall
        | ClientMethod::CompanyConnectorUpsert
        | ClientMethod::CompanyConnectorList
        | ClientMethod::CompanySummary
        | ClientMethod::CompanyOrchestrationCoreRollback
        | ClientMethod::CompanyEmployeeDocGet
        | ClientMethod::CompanyEmployeeDocUpdate => "runs",
        ClientMethod::OrchRunList
        | ClientMethod::OrchRunGet
        | ClientMethod::OrchTaskList
        | ClientMethod::OrchWorkerStop
        | ClientMethod::OrchWorkerAbandon
        | ClientMethod::OrchWorkerRetry
        | ClientMethod::OrchGateResolve
        | ClientMethod::OrchMessageReply
        | ClientMethod::OrchMessageList
        | ClientMethod::OrchTriggerList
        | ClientMethod::OrchTriggerUpsert
        | ClientMethod::OrchTriggerRemove
        | ClientMethod::OrchTriggerPoll
        | ClientMethod::OrchAttentionList
        | ClientMethod::OrchAttentionDismiss
        | ClientMethod::LookAroundList
        | ClientMethod::LookAroundRunNow
        | ClientMethod::LookAroundDismiss => "orch",
        ClientMethod::CodegraphStatus
        | ClientMethod::CodegraphMap
        | ClientMethod::CodegraphSearch
        | ClientMethod::CodegraphInspect
        | ClientMethod::CodegraphNeighbors
        | ClientMethod::CodegraphFlow
        | ClientMethod::CodegraphImpact
        | ClientMethod::CodegraphSemanticRefresh
        | ClientMethod::CodegraphTraceControl
        | ClientMethod::CodegraphTraceList
        | ClientMethod::CodegraphTraceGet => "codegraph",
        ClientMethod::AcpRegistry | ClientMethod::AcpAgentsList | ClientMethod::AcpAgentsProbe => {
            "acp"
        }
        ClientMethod::VmStatus
        | ClientMethod::VmStop
        | ClientMethod::VmKill
        | ClientMethod::VmResize
        | ClientMethod::VmResources
        | ClientMethod::VmResourcesSet
        | ClientMethod::VmSetNetwork
        | ClientMethod::VmImport
        | ClientMethod::VmExport
        | ClientMethod::VmDelete
        | ClientMethod::VmLog
        | ClientMethod::VmResolveConflict
        | ClientMethod::VmList
        | ClientMethod::VmExecList
        | ClientMethod::VmExecCancel
        | ClientMethod::VmExecStdin
        | ClientMethod::VmProcesses
        | ClientMethod::VmConsole
        | ClientMethod::VmChanges
        | ClientMethod::VmDiff
        | ClientMethod::VmSyncLog
        | ClientMethod::VmDisplayOpen
        | ClientMethod::VmDisplayClose
        | ClientMethod::VmDisplayStatus
        | ClientMethod::VmDisplayTicket
        | ClientMethod::VmDisplayLease
        | ClientMethod::VmOrphans
        | ClientMethod::VmGuiTemplate
        | ClientMethod::VmExecOutput
        | ClientMethod::VmExecForget
        | ClientMethod::VmTerminalOpen
        | ClientMethod::VmTerminalRead
        | ClientMethod::VmTerminalWrite
        | ClientMethod::VmTerminalResize
        | ClientMethod::VmTerminalClose
        | ClientMethod::AgentVmStatus
        | ClientMethod::AgentVmStart
        | ClientMethod::AgentVmStop
        | ClientMethod::AgentVmSetResources
        | ClientMethod::AgentVmResizeDisk
        | ClientMethod::AgentVmBuildTemplate
        | ClientMethod::AgentVmCleanup => "vm",
        ClientMethod::AssistantStatus
        | ClientMethod::AssistantListSources
        | ClientMethod::AssistantStart
        | ClientMethod::AssistantStop
        | ClientMethod::AssistantSendAudio
        | ClientMethod::AssistantSendText
        | ClientMethod::AssistantSetCapture
        | ClientMethod::AssistantSetContext
        | ClientMethod::AssistantSetMode
        | ClientMethod::AssistantRunTask
        | ClientMethod::AssistantStopTask
        | ClientMethod::AssistantConfirmReply
        | ClientMethod::AssistantTranscribe
        | ClientMethod::AssistantSetConfig => "assistant",
    }
}

#[cfg(test)]
mod tests {
    use crate::v3::*;

    #[test]
    fn every_client_method_has_a_unique_name_and_a_known_capability() {
        let methods = [
            ClientMethod::Initialize,
            ClientMethod::Shutdown,
            ClientMethod::Health,
            ClientMethod::HostStatus,
            ClientMethod::WorkspaceOpen,
            ClientMethod::WorkspaceClose,
            ClientMethod::WorkspaceList,
            ClientMethod::WorkspaceSetStorage,
            ClientMethod::WorkspaceRevokeWrite,
            ClientMethod::WorkspaceGrantWrite,
            ClientMethod::FsTree,
            ClientMethod::FsRead,
            ClientMethod::FsWrite,
            ClientMethod::FsSearch,
            ClientMethod::SessionNew,
            ClientMethod::SessionList,
            ClientMethod::SessionLoad,
            ClientMethod::SessionPrompt,
            ClientMethod::SessionCancel,
            ClientMethod::SessionSteer,
            ClientMethod::SessionSetModel,
            ClientMethod::SessionResume,
            ClientMethod::SessionCompact,
            ClientMethod::SessionDelete,
            ClientMethod::SessionRename,
            ClientMethod::SessionSetMode,
            ClientMethod::PlanExecute,
            ClientMethod::SpecGet,
            ClientMethod::SpecUpdateTask,
            ClientMethod::PermissionRespond,
            ClientMethod::ChangesetList,
            ClientMethod::ChangesetGet,
            ClientMethod::ChangesetReview,
            ClientMethod::ReviewNoteAdd,
            ClientMethod::ReviewNoteUpdate,
            ClientMethod::ReviewNoteResolve,
            ClientMethod::ReviewNoteDelete,
            ClientMethod::ReviewNoteList,
            ClientMethod::GitStatus,
            ClientMethod::GitCommit,
            ClientMethod::GitPush,
            ClientMethod::GitContinue,
            ClientMethod::GitGenerateCommit,
            ClientMethod::GitGeneratePr,
            ClientMethod::GitFixCommitFailure,
            ClientMethod::GitResolveConflicts,
            ClientMethod::GitCiFailures,
            ClientMethod::GitCiLog,
            ClientMethod::GitCiFixTask,
            ClientMethod::ModelsList,
            ClientMethod::ModelsRefresh,
            ClientMethod::ProvidersList,
            ClientMethod::ProvidersUpsert,
            ClientMethod::ProvidersRemove,
            ClientMethod::ProvidersTest,
            ClientMethod::OllamaStatus,
            ClientMethod::OllamaPull,
            ClientMethod::BudgetsStatus,
            ClientMethod::BrowserStatus,
            ClientMethod::BrowserOpenProfile,
            ClientMethod::BrowserTakeover,
            ClientMethod::BrowserResume,
            ClientMethod::BrowserStop,
            ClientMethod::CredentialsPrompt,
            ClientMethod::CredentialsDelete,
            ClientMethod::CredentialsStatus,
            ClientMethod::UsageSummary,
            ClientMethod::UsageCalls,
            ClientMethod::SettingsGet,
            ClientMethod::SettingsUpdate,
            ClientMethod::AgentsList,
            ClientMethod::BlobRead,
            ClientMethod::SkillsList,
            ClientMethod::SkillsInstall,
            ClientMethod::SkillsConfirmInstall,
            ClientMethod::SkillsUpsert,
            ClientMethod::SkillsRemove,
            ClientMethod::SkillsSetEnabled,
            ClientMethod::SkillsVersions,
            ClientMethod::SkillsRestore,
            ClientMethod::SkillsSetBinding,
            ClientMethod::McpList,
            ClientMethod::McpUpsert,
            ClientMethod::McpRemove,
            ClientMethod::McpImport,
            ClientMethod::McpLogin,
            ClientMethod::McpLogout,
            ClientMethod::McpRestart,
            ClientMethod::HooksList,
            ClientMethod::HooksApprove,
            ClientMethod::HooksSetEnabled,
            ClientMethod::MemoryList,
            ClientMethod::MemoryUpdate,
            ClientMethod::MemoryDelete,
            ClientMethod::MemoryUndo,
            ClientMethod::CheckpointList,
            ClientMethod::CheckpointDiff,
            ClientMethod::CheckpointRestore,
            ClientMethod::LspInstall,
            ClientMethod::ScheduleList,
            ClientMethod::ScheduleUpsert,
            ClientMethod::ScheduleRemove,
            ClientMethod::ScheduleRunNow,
            ClientMethod::SchedulePause,
            ClientMethod::RunList,
            ClientMethod::RunGet,
            ClientMethod::RunCancel,
            ClientMethod::RunRetry,
            ClientMethod::ApprovalsList,
            ClientMethod::ApprovalsDecide,
            ClientMethod::BackgroundSetEnabled,
            ClientMethod::ManagerSummary,
            ClientMethod::WorktreeList,
            ClientMethod::WorktreeCleanupPreview,
            ClientMethod::WorktreeCleanupApply,
            ClientMethod::AcpRegistry,
            ClientMethod::AcpAgentsList,
            ClientMethod::AcpAgentsProbe,
            ClientMethod::VmStatus,
            ClientMethod::VmStop,
            ClientMethod::VmKill,
            ClientMethod::VmResize,
            ClientMethod::VmResources,
            ClientMethod::VmResourcesSet,
            ClientMethod::VmSetNetwork,
            ClientMethod::VmImport,
            ClientMethod::VmExport,
            ClientMethod::VmDelete,
            ClientMethod::VmLog,
            ClientMethod::VmResolveConflict,
            ClientMethod::VmList,
            ClientMethod::VmExecList,
            ClientMethod::VmExecCancel,
            ClientMethod::VmExecStdin,
            ClientMethod::VmProcesses,
            ClientMethod::VmConsole,
            ClientMethod::VmChanges,
            ClientMethod::VmDiff,
            ClientMethod::VmSyncLog,
            ClientMethod::VmDisplayOpen,
            ClientMethod::VmDisplayClose,
            ClientMethod::VmDisplayStatus,
            ClientMethod::VmDisplayTicket,
            ClientMethod::VmDisplayLease,
            ClientMethod::VmOrphans,
            ClientMethod::VmGuiTemplate,
            ClientMethod::VmExecOutput,
            ClientMethod::VmExecForget,
            ClientMethod::VmTerminalOpen,
            ClientMethod::VmTerminalRead,
            ClientMethod::VmTerminalWrite,
            ClientMethod::VmTerminalResize,
            ClientMethod::VmTerminalClose,
            ClientMethod::AgentVmStatus,
            ClientMethod::AgentVmStart,
            ClientMethod::AgentVmStop,
            ClientMethod::AgentVmSetResources,
            ClientMethod::AgentVmResizeDisk,
            ClientMethod::AgentVmBuildTemplate,
            ClientMethod::AgentVmCleanup,
            ClientMethod::CompanyStart,
            ClientMethod::CompanyOrgGet,
            ClientMethod::CompanyTaskList,
            ClientMethod::CompanyPause,
            ClientMethod::CompanyOrgUpsert,
            ClientMethod::CompanyEmployeeUpsert,
            ClientMethod::CompanyEmployeeSetEnabled,
            ClientMethod::CompanyProjectUpsert,
            ClientMethod::CompanyProjectList,
            ClientMethod::CompanyEvalSuiteUpsert,
            ClientMethod::CompanyEvalRun,
            ClientMethod::CompanyEvalGet,
            ClientMethod::CompanyTeamList,
            ClientMethod::CompanyTeamInstall,
            ClientMethod::CompanyTeamUninstall,
            ClientMethod::CompanyConnectorUpsert,
            ClientMethod::CompanyConnectorList,
            ClientMethod::CompanySummary,
            ClientMethod::CompanyOrchestrationCoreRollback,
            ClientMethod::AssistantStatus,
            ClientMethod::AssistantListSources,
            ClientMethod::AssistantStart,
            ClientMethod::AssistantStop,
            ClientMethod::AssistantSendAudio,
            ClientMethod::AssistantSendText,
            ClientMethod::AssistantSetCapture,
            ClientMethod::AssistantSetContext,
            ClientMethod::OrchRunList,
            ClientMethod::OrchRunGet,
            ClientMethod::OrchTaskList,
            ClientMethod::OrchWorkerStop,
            ClientMethod::OrchWorkerRetry,
            ClientMethod::OrchWorkerAbandon,
            ClientMethod::OrchGateResolve,
            ClientMethod::OrchMessageReply,
            ClientMethod::OrchMessageList,
            ClientMethod::OrchTriggerList,
            ClientMethod::OrchTriggerUpsert,
            ClientMethod::OrchTriggerRemove,
            ClientMethod::OrchTriggerPoll,
            ClientMethod::OrchAttentionList,
            ClientMethod::OrchAttentionDismiss,
            ClientMethod::LookAroundList,
            ClientMethod::LookAroundRunNow,
            ClientMethod::LookAroundDismiss,
            ClientMethod::CodegraphStatus,
            ClientMethod::CodegraphMap,
            ClientMethod::CodegraphSearch,
            ClientMethod::CodegraphInspect,
            ClientMethod::CodegraphNeighbors,
            ClientMethod::CodegraphFlow,
            ClientMethod::CodegraphImpact,
            ClientMethod::CodegraphSemanticRefresh,
            ClientMethod::CodegraphTraceControl,
            ClientMethod::CodegraphTraceList,
            ClientMethod::CodegraphTraceGet,
            ClientMethod::MemoryUpkeepRun,
            ClientMethod::MemoryUpkeepList,
            ClientMethod::CompanyEmployeeDocGet,
            ClientMethod::CompanyEmployeeDocUpdate,
            ClientMethod::AssistantSetMode,
            ClientMethod::AssistantRunTask,
            ClientMethod::AssistantStopTask,
            ClientMethod::AssistantConfirmReply,
            ClientMethod::AssistantTranscribe,
            ClientMethod::AssistantSetConfig,
        ];
        let mut names = std::collections::HashSet::new();
        for method in methods {
            assert!(
                names.insert(method.as_str()),
                "duplicate {}",
                method.as_str()
            );
            let capability = capability_for(method);
            assert_eq!(capability_for(method), method.capability());
            assert!(
                capability == IMPLICIT_CAPABILITY || CAPABILITIES.contains(&capability),
                "unknown capability {capability} for {}",
                method.as_str()
            );
        }
        assert_eq!(names.len(), 226);
    }
}
