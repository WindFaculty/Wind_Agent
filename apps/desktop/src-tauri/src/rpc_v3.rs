//! Protocol v3 bridge: owns the host sidecar, performs `initialize`, keeps the
//! pending-request map with per-method timeouts, drops late responses (GAP-11)
//! and fans notifications out to Tauri channels (DES-G3-062).

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    process::Child,
    sync::{mpsc, oneshot},
    task::JoinHandle,
};
#[cfg(windows)]
use windagent_platform::job::Job;
use windagent_protocol::{
    JSON_RPC,
    v3::{
        APPROVALS_CHANGED, ASSISTANT_UPDATE, AcpAgentsListParams, AcpAgentsProbeParams,
        AcpRegistryParams, ApprovalsDecideParams, ApprovalsListParams, AssistantConfirmReplyParams,
        AssistantListSourcesParams, AssistantRunTaskParams, AssistantSendAudioParams,
        AssistantSendTextParams, AssistantSetCaptureParams, AssistantSetConfigParams,
        AssistantSetContextParams, AssistantSetModeParams, AssistantStartParams,
        AssistantStatusParams, AssistantStopParams, AssistantStopTaskParams,
        AssistantTranscribeParams, BROWSER_UPDATE, BackgroundSetEnabledParams, BlobReadParams,
        BrowserOpenProfileParams, BrowserRunParams, BrowserStatusParams, BudgetsStatusParams,
        CAPABILITIES, ChangesetGetParams, ChangesetListParams, ChangesetReviewParams,
        CheckpointDiffParams, CheckpointListParams, CheckpointRestoreParams, ClientMethod,
        CodegraphFlowParams, CodegraphImpactParams, CodegraphInspectParams, CodegraphMapParams,
        CodegraphNeighborsParams, CodegraphSearchParams, CodegraphSemanticRefreshParams,
        CodegraphStatusParams, CodegraphTraceControlParams, CodegraphTraceGetParams,
        CodegraphTraceListParams, CredentialsDeleteParams, CredentialsPromptParams,
        CredentialsStatusParams, DEFAULT_MAX_FRAME_BYTES, ErrorCode, FsReadParams, FsSearchParams,
        FsTreeParams, FsWriteParams, GitCiFailuresParams, GitCiFixTaskParams, GitCiLogParams,
        GitCommitParams, GitContinueParams, GitFixCommitFailureParams, GitGenerateCommitParams,
        GitGeneratePrParams, GitPushParams, GitResolveConflictsParams, GitStatusParams,
        HOST_UPDATE, HealthParams, HooksApproveParams, HooksListParams, HooksSetEnabledParams,
        HostStatusParams, InitializeResult, LSP_STATUS, LspInstallParams, MCP_STATUS,
        ManagerSummaryParams, McpImportParams, McpListParams, McpLoginParams, McpLogoutParams,
        McpRemoveParams, McpRestartParams, McpUpsertParams, MemoryDeleteParams, MemoryListParams,
        MemoryUndoParams, MemoryUpdateParams, ModelsListParams, ModelsRefreshParams, ORCH_UPDATE,
        OllamaPullParams, OllamaStatusParams, OrchAttentionDismissParams, OrchAttentionListParams,
        OrchGateResolveParams, OrchMessageListParams, OrchMessageReplyParams, OrchRunGetParams,
        OrchRunListParams, OrchTaskListParams, OrchTriggerListParams, OrchTriggerPollParams,
        OrchTriggerRemoveParams, OrchTriggerUpsertParams, OrchWorkerAbandonParams,
        OrchWorkerRetryParams, OrchWorkerStopParams, PermissionRespondParams, PlanExecuteParams,
        ProviderId, ProvidersListParams, ProvidersRemoveParams, ProvidersTestParams,
        ProvidersUpsertParams, RUNS_CHANGED, ReviewNoteAddParams, ReviewNoteDeleteParams,
        ReviewNoteListParams, ReviewNoteResolveParams, ReviewNoteUpdateParams, RunCancelParams,
        RunGetParams, RunListParams, RunRetryParams, SCHEDULES_CHANGED, SESSION_UPDATE, SHUTDOWN,
        SKILLS_CHANGED, SafeU64, ScheduleListParams, SchedulePauseParams, ScheduleRemoveParams,
        ScheduleRunNowParams, ScheduleUpsertParams, SessionCancelParams, SessionCompactParams,
        SessionDeleteParams, SessionListParams, SessionLoadParams, SessionNewParams,
        SessionPromptParams, SessionRenameParams, SessionResumeParams, SessionSetModeParams,
        SessionSetModelParams, SettingsGetParams, SettingsUpdateParams, SkillsConfirmInstallParams,
        SkillsInstallParams, SkillsListParams, SkillsRemoveParams, SkillsSetEnabledParams,
        SkillsUpsertParams, SpecGetParams, SpecUpdateTaskParams, UsageCallsParams,
        UsageSummaryParams, WORKSPACE_UPDATE, WorkspaceCloseParams, WorkspaceGrantWriteParams,
        WorkspaceListParams, WorkspaceOpenParams, WorkspaceRevokeWriteParams,
        WorkspaceSetStorageParams, WorktreeCleanupApplyParams, WorktreeCleanupPreviewParams,
        WorktreeListParams, read_frame, write_frame,
    },
};

use crate::probe::spawn_sidecar;

pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const INITIALIZE_TIMEOUT: Duration = Duration::from_secs(10);
const SHUTDOWN_DEADLINE: Duration = Duration::from_secs(3);
/// The credential dialog is interactive, so it may stay open longer than a
/// normal host call.
const CREDENTIALS_PROMPT_TIMEOUT: Duration = Duration::from_secs(300);
/// Refreshing one or all remote provider catalogs can exceed 30 s on slow
/// upstreams or multi-provider refreshes.
const MODELS_REFRESH_TIMEOUT: Duration = Duration::from_secs(120);
/// Pulling multi-GB Ollama models can take many minutes; stream stalls are
/// enforced by the gateway's own idle timeout.
const OLLAMA_PULL_TIMEOUT: Duration = Duration::from_secs(3600);

pub(crate) fn request_timeout(method: ClientMethod, default_timeout: Duration) -> Duration {
    match method {
        ClientMethod::CredentialsPrompt => CREDENTIALS_PROMPT_TIMEOUT,
        ClientMethod::ModelsRefresh => MODELS_REFRESH_TIMEOUT,
        ClientMethod::OllamaPull => OLLAMA_PULL_TIMEOUT,
        // Hosted transcription (30 s) may be followed by the local fallback (25 s).
        ClientMethod::AssistantTranscribe => Duration::from_secs(90),
        ClientMethod::AgentVmStart | ClientMethod::AgentVmResizeDisk => Duration::from_secs(180),
        ClientMethod::GitCommit
        | ClientMethod::GitPush
        | ClientMethod::GitContinue
        | ClientMethod::GitFixCommitFailure
        | ClientMethod::GitResolveConflicts
        | ClientMethod::GitCiFixTask => Duration::from_secs(180),
        ClientMethod::LookAroundRunNow => Duration::from_secs(600),
        ClientMethod::MemoryUpkeepRun => Duration::from_secs(300),
        _ => default_timeout,
    }
}

pub const HOST_DISCONNECTED_CODE: i32 = -32099;

pub type NotificationSink = Arc<dyn Fn(Value) + Send + Sync>;

/// Error shape returned by the `rpc_call` Tauri command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcErrorDto {
    pub code: i32,
    pub message: String,
    // Boxed so `Result<_, RpcErrorDto>` stays small; serialisation is unchanged.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Box<ErrorCode>>,
}

impl RpcErrorDto {
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self {
            code: ErrorCode::InvalidParams.rpc_code(),
            message: message.into(),
            data: Some(Box::new(ErrorCode::InvalidParams)),
        }
    }

    fn internal(message: impl Into<String>) -> Self {
        Self {
            code: ErrorCode::Internal.rpc_code(),
            message: message.into(),
            data: Some(Box::new(ErrorCode::Internal)),
        }
    }

    fn timeout() -> Self {
        Self {
            code: ErrorCode::Timeout.rpc_code(),
            message: ErrorCode::Timeout.default_message().to_string(),
            data: Some(Box::new(ErrorCode::Timeout)),
        }
    }

    pub fn host_disconnected() -> Self {
        Self {
            code: HOST_DISCONNECTED_CODE,
            message: "Mất kết nối tới runtime host.".to_string(),
            data: Some(Box::new(ErrorCode::Internal)),
        }
    }
}

fn parse_client_method(method: &str) -> Result<ClientMethod, RpcErrorDto> {
    serde_json::from_value(Value::String(method.to_string()))
        .map_err(|_| RpcErrorDto::invalid_params("Phương thức không nằm trong allowlist."))
}

/// `initialize`/`shutdown` are bridge-owned lifecycle calls and are not exposed
/// to the WebView.
pub fn is_exposed(method: ClientMethod) -> bool {
    !matches!(method, ClientMethod::Initialize | ClientMethod::Shutdown)
}

fn typed_params<T>(params: Value) -> Result<Value, RpcErrorDto>
where
    T: DeserializeOwned + Serialize,
{
    let typed: T = serde_json::from_value(params)
        .map_err(|error| RpcErrorDto::invalid_params(format!("Tham số không hợp lệ: {error}")))?;
    serde_json::to_value(typed).map_err(|error| RpcErrorDto::internal(error.to_string()))
}

/// Validate params against the protocol DTO and rebuild the object that is sent
/// to the host. `credentials/prompt` never accepts a UI-chosen window handle:
/// the bridge overwrites it with the main window HWND.
pub fn prepare_params(
    method: ClientMethod,
    params: Value,
    parent_hwnd: u64,
) -> Result<Value, RpcErrorDto> {
    match method {
        ClientMethod::Initialize | ClientMethod::Shutdown => Err(RpcErrorDto::invalid_params(
            "Phương thức vòng đời chỉ do bridge gọi.",
        )),
        ClientMethod::Health => typed_params::<HealthParams>(params),
        ClientMethod::HostStatus => typed_params::<HostStatusParams>(params),
        ClientMethod::WorkspaceOpen => typed_params::<WorkspaceOpenParams>(params),
        ClientMethod::WorkspaceClose => typed_params::<WorkspaceCloseParams>(params),
        ClientMethod::WorkspaceList => typed_params::<WorkspaceListParams>(params),
        ClientMethod::WorkspaceSetStorage => typed_params::<WorkspaceSetStorageParams>(params),
        ClientMethod::WorkspaceRevokeWrite => typed_params::<WorkspaceRevokeWriteParams>(params),
        ClientMethod::WorkspaceGrantWrite => typed_params::<WorkspaceGrantWriteParams>(params),
        ClientMethod::FsTree => typed_params::<FsTreeParams>(params),
        ClientMethod::FsRead => typed_params::<FsReadParams>(params),
        ClientMethod::FsWrite => typed_params::<FsWriteParams>(params),
        ClientMethod::FsSearch => typed_params::<FsSearchParams>(params),
        ClientMethod::SessionNew => typed_params::<SessionNewParams>(params),
        ClientMethod::SessionList => typed_params::<SessionListParams>(params),
        ClientMethod::SessionLoad => typed_params::<SessionLoadParams>(params),
        ClientMethod::SessionPrompt => typed_params::<SessionPromptParams>(params),
        ClientMethod::SessionCancel => typed_params::<SessionCancelParams>(params),
        ClientMethod::SessionSetModel => typed_params::<SessionSetModelParams>(params),
        ClientMethod::SessionResume => typed_params::<SessionResumeParams>(params),
        ClientMethod::SessionCompact => typed_params::<SessionCompactParams>(params),
        ClientMethod::SessionDelete => typed_params::<SessionDeleteParams>(params),
        ClientMethod::SessionRename => typed_params::<SessionRenameParams>(params),
        ClientMethod::SessionSetMode => typed_params::<SessionSetModeParams>(params),
        ClientMethod::PlanExecute => typed_params::<PlanExecuteParams>(params),
        ClientMethod::SpecGet => typed_params::<SpecGetParams>(params),
        ClientMethod::SpecUpdateTask => typed_params::<SpecUpdateTaskParams>(params),
        ClientMethod::PermissionRespond => typed_params::<PermissionRespondParams>(params),
        ClientMethod::ChangesetList => typed_params::<ChangesetListParams>(params),
        ClientMethod::ChangesetGet => typed_params::<ChangesetGetParams>(params),
        ClientMethod::ChangesetReview => typed_params::<ChangesetReviewParams>(params),
        ClientMethod::ReviewNoteAdd => typed_params::<ReviewNoteAddParams>(params),
        ClientMethod::ReviewNoteUpdate => typed_params::<ReviewNoteUpdateParams>(params),
        ClientMethod::ReviewNoteResolve => typed_params::<ReviewNoteResolveParams>(params),
        ClientMethod::ReviewNoteDelete => typed_params::<ReviewNoteDeleteParams>(params),
        ClientMethod::ReviewNoteList => typed_params::<ReviewNoteListParams>(params),
        ClientMethod::GitStatus => typed_params::<GitStatusParams>(params),
        ClientMethod::GitCommit => typed_params::<GitCommitParams>(params),
        ClientMethod::GitPush => typed_params::<GitPushParams>(params),
        ClientMethod::GitContinue => typed_params::<GitContinueParams>(params),
        ClientMethod::GitGenerateCommit => typed_params::<GitGenerateCommitParams>(params),
        ClientMethod::GitGeneratePr => typed_params::<GitGeneratePrParams>(params),
        ClientMethod::GitFixCommitFailure => typed_params::<GitFixCommitFailureParams>(params),
        ClientMethod::GitResolveConflicts => typed_params::<GitResolveConflictsParams>(params),
        ClientMethod::GitCiFailures => typed_params::<GitCiFailuresParams>(params),
        ClientMethod::GitCiLog => typed_params::<GitCiLogParams>(params),
        ClientMethod::GitCiFixTask => typed_params::<GitCiFixTaskParams>(params),
        ClientMethod::ModelsList => typed_params::<ModelsListParams>(params),
        ClientMethod::ModelsRefresh => typed_params::<ModelsRefreshParams>(params),
        ClientMethod::ProvidersList => typed_params::<ProvidersListParams>(params),
        ClientMethod::ProvidersUpsert => typed_params::<ProvidersUpsertParams>(params),
        ClientMethod::ProvidersRemove => typed_params::<ProvidersRemoveParams>(params),
        ClientMethod::ProvidersTest => typed_params::<ProvidersTestParams>(params),
        ClientMethod::OllamaStatus => typed_params::<OllamaStatusParams>(params),
        ClientMethod::OllamaPull => typed_params::<OllamaPullParams>(params),
        ClientMethod::BudgetsStatus => typed_params::<BudgetsStatusParams>(params),
        ClientMethod::BrowserStatus => typed_params::<BrowserStatusParams>(params),
        ClientMethod::BrowserOpenProfile => typed_params::<BrowserOpenProfileParams>(params),
        ClientMethod::BrowserTakeover | ClientMethod::BrowserResume | ClientMethod::BrowserStop => {
            typed_params::<BrowserRunParams>(params)
        }
        ClientMethod::CredentialsPrompt => {
            let Value::Object(mut object) = params else {
                return Err(RpcErrorDto::invalid_params("Tham số không hợp lệ."));
            };
            object.remove("parent_hwnd");
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct UiParams {
                provider_id: ProviderId,
            }
            let ui: UiParams = serde_json::from_value(Value::Object(object))
                .map_err(|error| RpcErrorDto::invalid_params(error.to_string()))?;
            serde_json::to_value(CredentialsPromptParams {
                provider_id: ui.provider_id,
                parent_hwnd: SafeU64::saturating(parent_hwnd),
            })
            .map_err(|error| RpcErrorDto::internal(error.to_string()))
        }
        ClientMethod::CredentialsDelete => typed_params::<CredentialsDeleteParams>(params),
        ClientMethod::CredentialsStatus => typed_params::<CredentialsStatusParams>(params),
        ClientMethod::UsageSummary => typed_params::<UsageSummaryParams>(params),
        ClientMethod::UsageCalls => typed_params::<UsageCallsParams>(params),
        ClientMethod::SettingsGet => typed_params::<SettingsGetParams>(params),
        ClientMethod::SettingsUpdate => typed_params::<SettingsUpdateParams>(params),
        ClientMethod::AgentsList => {
            typed_params::<windagent_protocol::v3::AgentsListParams>(params)
        }
        ClientMethod::BlobRead => typed_params::<BlobReadParams>(params),
        ClientMethod::SkillsList => typed_params::<SkillsListParams>(params),
        ClientMethod::SkillsInstall => typed_params::<SkillsInstallParams>(params),
        ClientMethod::SkillsConfirmInstall => typed_params::<SkillsConfirmInstallParams>(params),
        ClientMethod::SkillsUpsert => typed_params::<SkillsUpsertParams>(params),
        ClientMethod::SkillsRemove => typed_params::<SkillsRemoveParams>(params),
        ClientMethod::SkillsSetEnabled => typed_params::<SkillsSetEnabledParams>(params),
        ClientMethod::SkillsVersions => {
            typed_params::<windagent_protocol::v3::SkillsVersionsParams>(params)
        }
        ClientMethod::SkillsRestore => {
            typed_params::<windagent_protocol::v3::SkillsRestoreParams>(params)
        }
        ClientMethod::SkillsSetBinding => {
            typed_params::<windagent_protocol::v3::SkillsSetBindingParams>(params)
        }
        ClientMethod::McpList => typed_params::<McpListParams>(params),
        ClientMethod::McpUpsert => typed_params::<McpUpsertParams>(params),
        ClientMethod::McpRemove => typed_params::<McpRemoveParams>(params),
        ClientMethod::McpImport => typed_params::<McpImportParams>(params),
        ClientMethod::McpLogin => typed_params::<McpLoginParams>(params),
        ClientMethod::McpLogout => typed_params::<McpLogoutParams>(params),
        ClientMethod::McpRestart => typed_params::<McpRestartParams>(params),
        ClientMethod::HooksList => typed_params::<HooksListParams>(params),
        ClientMethod::HooksApprove => typed_params::<HooksApproveParams>(params),
        ClientMethod::HooksSetEnabled => typed_params::<HooksSetEnabledParams>(params),
        ClientMethod::MemoryList => typed_params::<MemoryListParams>(params),
        ClientMethod::MemoryUpdate => typed_params::<MemoryUpdateParams>(params),
        ClientMethod::MemoryDelete => typed_params::<MemoryDeleteParams>(params),
        ClientMethod::MemoryUndo => typed_params::<MemoryUndoParams>(params),
        ClientMethod::MemoryUpkeepRun => {
            typed_params::<windagent_protocol::v3::MemoryUpkeepRunParams>(params)
        }
        ClientMethod::MemoryUpkeepList => {
            typed_params::<windagent_protocol::v3::MemoryUpkeepListParams>(params)
        }
        ClientMethod::LookAroundList => {
            typed_params::<windagent_protocol::v3::LookAroundListParams>(params)
        }
        ClientMethod::LookAroundRunNow => {
            typed_params::<windagent_protocol::v3::LookAroundRunNowParams>(params)
        }
        ClientMethod::LookAroundDismiss => {
            typed_params::<windagent_protocol::v3::LookAroundDismissParams>(params)
        }
        ClientMethod::CompanyEmployeeDocGet => {
            typed_params::<windagent_protocol::v3::CompanyEmployeeDocGetParams>(params)
        }
        ClientMethod::CompanyEmployeeDocUpdate => {
            typed_params::<windagent_protocol::v3::CompanyEmployeeDocUpdateParams>(params)
        }
        ClientMethod::CheckpointList => typed_params::<CheckpointListParams>(params),
        ClientMethod::CheckpointDiff => typed_params::<CheckpointDiffParams>(params),
        ClientMethod::CheckpointRestore => typed_params::<CheckpointRestoreParams>(params),
        ClientMethod::LspInstall => typed_params::<LspInstallParams>(params),
        ClientMethod::ScheduleList => typed_params::<ScheduleListParams>(params),
        ClientMethod::ScheduleUpsert => typed_params::<ScheduleUpsertParams>(params),
        ClientMethod::ScheduleRemove => typed_params::<ScheduleRemoveParams>(params),
        ClientMethod::ScheduleRunNow => typed_params::<ScheduleRunNowParams>(params),
        ClientMethod::SchedulePause => typed_params::<SchedulePauseParams>(params),
        ClientMethod::RunList => typed_params::<RunListParams>(params),
        ClientMethod::RunGet => typed_params::<RunGetParams>(params),
        ClientMethod::RunCancel => typed_params::<RunCancelParams>(params),
        ClientMethod::RunRetry => typed_params::<RunRetryParams>(params),
        ClientMethod::ApprovalsList => typed_params::<ApprovalsListParams>(params),
        ClientMethod::ApprovalsDecide => typed_params::<ApprovalsDecideParams>(params),
        ClientMethod::BackgroundSetEnabled => typed_params::<BackgroundSetEnabledParams>(params),
        ClientMethod::ManagerSummary => typed_params::<ManagerSummaryParams>(params),
        ClientMethod::AcpRegistry => typed_params::<AcpRegistryParams>(params),
        ClientMethod::AcpAgentsList => typed_params::<AcpAgentsListParams>(params),
        ClientMethod::AcpAgentsProbe => typed_params::<AcpAgentsProbeParams>(params),
        ClientMethod::VmStatus => typed_params::<windagent_protocol::v3::VmStatusParams>(params),
        ClientMethod::VmStop => typed_params::<windagent_protocol::v3::VmStopParams>(params),
        ClientMethod::VmKill => typed_params::<windagent_protocol::v3::VmKillParams>(params),
        ClientMethod::VmResize => typed_params::<windagent_protocol::v3::VmResizeParams>(params),
        ClientMethod::VmResources => {
            typed_params::<windagent_protocol::v3::VmResourcesParams>(params)
        }
        ClientMethod::VmResourcesSet => {
            typed_params::<windagent_protocol::v3::VmResourcesSetParams>(params)
        }
        ClientMethod::VmSetNetwork => {
            typed_params::<windagent_protocol::v3::VmSetNetworkParams>(params)
        }
        ClientMethod::VmImport => typed_params::<windagent_protocol::v3::VmImportParams>(params),
        ClientMethod::VmExport => typed_params::<windagent_protocol::v3::VmExportParams>(params),
        ClientMethod::VmDelete => typed_params::<windagent_protocol::v3::VmDeleteParams>(params),
        ClientMethod::VmLog => typed_params::<windagent_protocol::v3::VmLogParams>(params),
        ClientMethod::VmResolveConflict => {
            typed_params::<windagent_protocol::v3::VmResolveConflictParams>(params)
        }
        ClientMethod::VmList => typed_params::<windagent_protocol::v3::VmListParams>(params),
        ClientMethod::VmExecList => {
            typed_params::<windagent_protocol::v3::VmExecListParams>(params)
        }
        ClientMethod::VmExecCancel => {
            typed_params::<windagent_protocol::v3::VmExecCancelParams>(params)
        }
        ClientMethod::VmExecStdin => {
            typed_params::<windagent_protocol::v3::VmExecStdinParams>(params)
        }
        ClientMethod::VmProcesses => {
            typed_params::<windagent_protocol::v3::VmProcessesParams>(params)
        }
        ClientMethod::VmConsole => typed_params::<windagent_protocol::v3::VmConsoleParams>(params),
        ClientMethod::VmChanges => typed_params::<windagent_protocol::v3::VmChangesParams>(params),
        ClientMethod::VmDiff => typed_params::<windagent_protocol::v3::VmDiffParams>(params),
        ClientMethod::VmSyncLog => typed_params::<windagent_protocol::v3::VmSyncLogParams>(params),
        ClientMethod::VmDisplayOpen => {
            typed_params::<windagent_protocol::v3::VmDisplayOpenParams>(params)
        }
        ClientMethod::VmDisplayClose => {
            typed_params::<windagent_protocol::v3::VmDisplayCloseParams>(params)
        }
        ClientMethod::VmDisplayStatus => {
            typed_params::<windagent_protocol::v3::VmDisplayStatusParams>(params)
        }
        ClientMethod::VmOrphans => typed_params::<windagent_protocol::v3::VmOrphansParams>(params),
        ClientMethod::VmGuiTemplate => {
            typed_params::<windagent_protocol::v3::VmGuiTemplateParams>(params)
        }
        ClientMethod::VmDisplayTicket => {
            typed_params::<windagent_protocol::v3::VmDisplayTicketParams>(params)
        }
        ClientMethod::VmDisplayLease => {
            typed_params::<windagent_protocol::v3::VmDisplayLeaseParams>(params)
        }
        ClientMethod::VmExecOutput => {
            typed_params::<windagent_protocol::v3::VmExecOutputParams>(params)
        }
        ClientMethod::VmExecForget => {
            typed_params::<windagent_protocol::v3::VmExecForgetParams>(params)
        }
        ClientMethod::VmTerminalOpen => {
            typed_params::<windagent_protocol::v3::VmTerminalOpenParams>(params)
        }
        ClientMethod::VmTerminalRead => {
            typed_params::<windagent_protocol::v3::VmTerminalReadParams>(params)
        }
        ClientMethod::VmTerminalWrite => {
            typed_params::<windagent_protocol::v3::VmTerminalWriteParams>(params)
        }
        ClientMethod::VmTerminalResize => {
            typed_params::<windagent_protocol::v3::VmTerminalResizeParams>(params)
        }
        ClientMethod::VmTerminalClose => {
            typed_params::<windagent_protocol::v3::VmTerminalCloseParams>(params)
        }
        ClientMethod::AgentVmStatus => {
            typed_params::<windagent_protocol::v3::AgentVmStatusParams>(params)
        }
        ClientMethod::AgentVmStart => {
            typed_params::<windagent_protocol::v3::AgentVmStartParams>(params)
        }
        ClientMethod::AgentVmStop => {
            typed_params::<windagent_protocol::v3::AgentVmStopParams>(params)
        }
        ClientMethod::AgentVmSetResources => {
            typed_params::<windagent_protocol::v3::AgentVmSetResourcesParams>(params)
        }
        ClientMethod::AgentVmResizeDisk => {
            typed_params::<windagent_protocol::v3::AgentVmResizeDiskParams>(params)
        }
        ClientMethod::AgentVmBuildTemplate => {
            typed_params::<windagent_protocol::v3::AgentVmBuildTemplateParams>(params)
        }
        ClientMethod::AgentVmCleanup => {
            typed_params::<windagent_protocol::v3::AgentVmCleanupParams>(params)
        }
        ClientMethod::CompanyStart => {
            typed_params::<windagent_protocol::v3::CompanyStartParams>(params)
        }
        ClientMethod::CompanyOrgGet => {
            typed_params::<windagent_protocol::v3::CompanyOrgGetParams>(params)
        }
        ClientMethod::CompanyTaskList => {
            typed_params::<windagent_protocol::v3::CompanyTaskListParams>(params)
        }
        ClientMethod::CompanyPause => {
            typed_params::<windagent_protocol::v3::CompanyPauseParams>(params)
        }
        ClientMethod::CompanyOrgUpsert => {
            typed_params::<windagent_protocol::v3::CompanyOrgUpsertParams>(params)
        }
        ClientMethod::CompanyEmployeeUpsert => {
            typed_params::<windagent_protocol::v3::CompanyEmployeeUpsertParams>(params)
        }
        ClientMethod::CompanyEmployeeSetEnabled => {
            typed_params::<windagent_protocol::v3::CompanyEmployeeSetEnabledParams>(params)
        }
        ClientMethod::CompanyProjectUpsert => {
            typed_params::<windagent_protocol::v3::CompanyProjectUpsertParams>(params)
        }
        ClientMethod::CompanyProjectList => {
            typed_params::<windagent_protocol::v3::CompanyProjectListParams>(params)
        }
        ClientMethod::CompanyEvalSuiteUpsert => {
            typed_params::<windagent_protocol::v3::CompanyEvalSuiteUpsertParams>(params)
        }
        ClientMethod::CompanyEvalRun => {
            typed_params::<windagent_protocol::v3::CompanyEvalRunParams>(params)
        }
        ClientMethod::CompanyEvalGet => {
            typed_params::<windagent_protocol::v3::CompanyEvalGetParams>(params)
        }
        ClientMethod::CompanyTeamList => {
            typed_params::<windagent_protocol::v3::CompanyTeamListParams>(params)
        }
        ClientMethod::CompanyTeamInstall => {
            typed_params::<windagent_protocol::v3::CompanyTeamInstallParams>(params)
        }
        ClientMethod::CompanyTeamUninstall => {
            typed_params::<windagent_protocol::v3::CompanyTeamUninstallParams>(params)
        }
        ClientMethod::CompanyConnectorUpsert => {
            typed_params::<windagent_protocol::v3::CompanyConnectorUpsertParams>(params)
        }
        ClientMethod::CompanyConnectorList => {
            typed_params::<windagent_protocol::v3::CompanyConnectorListParams>(params)
        }
        ClientMethod::CompanySummary => {
            typed_params::<windagent_protocol::v3::CompanySummaryParams>(params)
        }
        ClientMethod::CompanyOrchestrationCoreRollback => {
            typed_params::<windagent_protocol::v3::CompanyOrchestrationCoreRollbackParams>(params)
        }
        ClientMethod::SessionSteer => {
            typed_params::<windagent_protocol::v3::SessionSteerParams>(params)
        }
        ClientMethod::AssistantStatus => typed_params::<AssistantStatusParams>(params),
        ClientMethod::AssistantListSources => typed_params::<AssistantListSourcesParams>(params),
        ClientMethod::AssistantStart => typed_params::<AssistantStartParams>(params),
        ClientMethod::AssistantStop => typed_params::<AssistantStopParams>(params),
        ClientMethod::AssistantSendAudio => typed_params::<AssistantSendAudioParams>(params),
        ClientMethod::AssistantSendText => typed_params::<AssistantSendTextParams>(params),
        ClientMethod::AssistantSetCapture => typed_params::<AssistantSetCaptureParams>(params),
        ClientMethod::AssistantSetContext => typed_params::<AssistantSetContextParams>(params),
        ClientMethod::AssistantSetMode => typed_params::<AssistantSetModeParams>(params),
        ClientMethod::AssistantRunTask => typed_params::<AssistantRunTaskParams>(params),
        ClientMethod::AssistantStopTask => typed_params::<AssistantStopTaskParams>(params),
        ClientMethod::AssistantConfirmReply => typed_params::<AssistantConfirmReplyParams>(params),
        ClientMethod::AssistantTranscribe => typed_params::<AssistantTranscribeParams>(params),
        ClientMethod::AssistantSetConfig => typed_params::<AssistantSetConfigParams>(params),
        ClientMethod::OrchRunList => typed_params::<OrchRunListParams>(params),
        ClientMethod::OrchRunGet => typed_params::<OrchRunGetParams>(params),
        ClientMethod::OrchTaskList => typed_params::<OrchTaskListParams>(params),
        ClientMethod::OrchWorkerStop => typed_params::<OrchWorkerStopParams>(params),
        ClientMethod::OrchWorkerAbandon => typed_params::<OrchWorkerAbandonParams>(params),
        ClientMethod::OrchWorkerRetry => typed_params::<OrchWorkerRetryParams>(params),
        ClientMethod::OrchGateResolve => typed_params::<OrchGateResolveParams>(params),
        ClientMethod::OrchMessageReply => typed_params::<OrchMessageReplyParams>(params),
        ClientMethod::OrchMessageList => typed_params::<OrchMessageListParams>(params),
        ClientMethod::OrchTriggerList => typed_params::<OrchTriggerListParams>(params),
        ClientMethod::OrchTriggerUpsert => typed_params::<OrchTriggerUpsertParams>(params),
        ClientMethod::OrchTriggerRemove => typed_params::<OrchTriggerRemoveParams>(params),
        ClientMethod::OrchTriggerPoll => typed_params::<OrchTriggerPollParams>(params),
        ClientMethod::OrchAttentionList => typed_params::<OrchAttentionListParams>(params),
        ClientMethod::OrchAttentionDismiss => typed_params::<OrchAttentionDismissParams>(params),
        ClientMethod::WorktreeList => typed_params::<WorktreeListParams>(params),
        ClientMethod::WorktreeCleanupPreview => {
            typed_params::<WorktreeCleanupPreviewParams>(params)
        }
        ClientMethod::WorktreeCleanupApply => typed_params::<WorktreeCleanupApplyParams>(params),
        ClientMethod::CodegraphStatus => typed_params::<CodegraphStatusParams>(params),
        ClientMethod::CodegraphMap => typed_params::<CodegraphMapParams>(params),
        ClientMethod::CodegraphSearch => typed_params::<CodegraphSearchParams>(params),
        ClientMethod::CodegraphInspect => typed_params::<CodegraphInspectParams>(params),
        ClientMethod::CodegraphNeighbors => typed_params::<CodegraphNeighborsParams>(params),
        ClientMethod::CodegraphFlow => typed_params::<CodegraphFlowParams>(params),
        ClientMethod::CodegraphImpact => typed_params::<CodegraphImpactParams>(params),
        ClientMethod::CodegraphSemanticRefresh => {
            typed_params::<CodegraphSemanticRefreshParams>(params)
        }
        ClientMethod::CodegraphTraceControl => typed_params::<CodegraphTraceControlParams>(params),
        ClientMethod::CodegraphTraceList => typed_params::<CodegraphTraceListParams>(params),
        ClientMethod::CodegraphTraceGet => typed_params::<CodegraphTraceGetParams>(params),
    }
}

struct PendingEntry {
    sender: oneshot::Sender<Result<Value, RpcErrorDto>>,
}

#[derive(Default)]
struct PendingRequests {
    entries: Mutex<HashMap<u64, PendingEntry>>,
    next_id: AtomicU64,
}

impl PendingRequests {
    fn register(&self) -> Option<(u64, oneshot::Receiver<Result<Value, RpcErrorDto>>)> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (sender, receiver) = oneshot::channel();
        let mut entries = self.entries.lock().ok()?;
        entries.insert(id, PendingEntry { sender });
        Some((id, receiver))
    }

    /// Returns false when the id no longer exists, i.e. a late response.
    fn resolve(&self, id: u64, result: Result<Value, RpcErrorDto>) -> bool {
        let entry = self
            .entries
            .lock()
            .ok()
            .and_then(|mut entries| entries.remove(&id));
        match entry {
            Some(entry) => {
                let _ = entry.sender.send(result);
                true
            }
            None => false,
        }
    }

    fn remove(&self, id: u64) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.remove(&id);
        }
    }

    fn fail_all(&self, error: &RpcErrorDto) -> usize {
        let entries = self
            .entries
            .lock()
            .map(|mut entries| entries.drain().collect::<Vec<_>>())
            .unwrap_or_default();
        let count = entries.len();
        for (_, entry) in entries {
            let _ = entry.sender.send(Err(error.clone()));
        }
        count
    }
}

#[derive(Default)]
struct ConnectionFlags {
    connected: AtomicBool,
    closing: AtomicBool,
}

fn notify_disconnected(
    flags: &ConnectionFlags,
    pending: &PendingRequests,
    sink: &NotificationSink,
) {
    // Reader and writer can both observe the end; report it once.
    if !flags.connected.swap(false, Ordering::AcqRel) {
        return;
    }
    if flags.closing.load(Ordering::Acquire) {
        return;
    }
    pending.fail_all(&RpcErrorDto::host_disconnected());
    sink(json!({
        "method": HOST_UPDATE,
        "params": { "update": { "type": "host_disconnected" } },
    }));
}

fn parse_rpc_error(error: &Value) -> RpcErrorDto {
    let code = error
        .get("code")
        .and_then(Value::as_i64)
        .and_then(|code| i32::try_from(code).ok())
        .unwrap_or(-32603);
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("Runtime host trả lỗi không xác định.")
        .to_string();
    let data = error
        .get("data")
        .cloned()
        .and_then(|value| serde_json::from_value::<ErrorCode>(value).ok())
        .map(Box::new);
    RpcErrorDto {
        code,
        message,
        data,
    }
}

fn handle_message(message: Value, pending: &PendingRequests, sink: &NotificationSink) {
    if let Some(id) = message.get("id").and_then(Value::as_u64) {
        let result = if let Some(result) = message.get("result") {
            Ok(result.clone())
        } else if let Some(error) = message.get("error") {
            Err(parse_rpc_error(error))
        } else {
            Err(RpcErrorDto::internal("Phản hồi thiếu result/error."))
        };
        if !pending.resolve(id, result) {
            // GAP-11: a timed-out request's response is dropped without touching
            // any other pending request.
            tracing::warn!(event = "rpc_late_response", request_id = id);
        }
        return;
    }

    let Some(method) = message.get("method").and_then(Value::as_str) else {
        return;
    };
    if matches!(
        method,
        SESSION_UPDATE
            | WORKSPACE_UPDATE
            | HOST_UPDATE
            | BROWSER_UPDATE
            | MCP_STATUS
            | LSP_STATUS
            | SKILLS_CHANGED
            | SCHEDULES_CHANGED
            | RUNS_CHANGED
            | APPROVALS_CHANGED
            | ORCH_UPDATE
            | ASSISTANT_UPDATE
    ) {
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        sink(json!({ "method": method, "params": params }));
    }
}

async fn reader_loop<R>(
    mut reader: R,
    pending: Arc<PendingRequests>,
    sink: NotificationSink,
    flags: Arc<ConnectionFlags>,
    max_frame_bytes: Arc<AtomicUsize>,
) where
    R: AsyncRead + Unpin,
{
    loop {
        let limit = max_frame_bytes.load(Ordering::Acquire);
        match read_frame(&mut reader, limit).await {
            Ok(Some(body)) => match serde_json::from_slice::<Value>(&body) {
                Ok(message) => handle_message(message, &pending, &sink),
                Err(error) => {
                    tracing::warn!(event = "rpc_bad_frame", error = %error);
                }
            },
            Ok(None) => break,
            Err(error) => {
                tracing::warn!(event = "rpc_read_error", error = %error);
                break;
            }
        }
    }
    notify_disconnected(&flags, &pending, &sink);
}

async fn writer_loop<W>(
    mut writer: W,
    mut receiver: mpsc::UnboundedReceiver<Vec<u8>>,
    pending: Arc<PendingRequests>,
    sink: NotificationSink,
    flags: Arc<ConnectionFlags>,
    max_frame_bytes: Arc<AtomicUsize>,
) where
    W: AsyncWrite + Unpin,
{
    while let Some(payload) = receiver.recv().await {
        let limit = max_frame_bytes.load(Ordering::Acquire);
        if let Err(error) = write_frame(&mut writer, &payload, limit).await {
            tracing::warn!(event = "rpc_write_error", error = %error);
            break;
        }
    }
    notify_disconnected(&flags, &pending, &sink);
}

struct RpcTransport {
    tx: mpsc::UnboundedSender<Vec<u8>>,
    pending: Arc<PendingRequests>,
    max_frame_bytes: Arc<AtomicUsize>,
    flags: Arc<ConnectionFlags>,
    reader_task: JoinHandle<()>,
    writer_task: JoinHandle<()>,
}

impl RpcTransport {
    fn new<R, W>(reader: R, writer: W, sink: NotificationSink) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (tx, receiver) = mpsc::unbounded_channel();
        let pending = Arc::new(PendingRequests::default());
        let flags = Arc::new(ConnectionFlags {
            connected: AtomicBool::new(true),
            closing: AtomicBool::new(false),
        });
        let max_frame_bytes = Arc::new(AtomicUsize::new(DEFAULT_MAX_FRAME_BYTES.get() as usize));
        let reader_task = tokio::spawn(reader_loop(
            reader,
            Arc::clone(&pending),
            Arc::clone(&sink),
            Arc::clone(&flags),
            Arc::clone(&max_frame_bytes),
        ));
        let writer_task = tokio::spawn(writer_loop(
            writer,
            receiver,
            Arc::clone(&pending),
            sink,
            Arc::clone(&flags),
            Arc::clone(&max_frame_bytes),
        ));
        Self {
            tx,
            pending,
            max_frame_bytes,
            flags,
            reader_task,
            writer_task,
        }
    }

    fn is_connected(&self) -> bool {
        self.flags.connected.load(Ordering::Acquire)
    }

    fn begin_close(&self) {
        self.flags.closing.store(true, Ordering::Release);
    }

    fn set_max_frame_bytes(&self, limit: usize) {
        self.max_frame_bytes.store(limit, Ordering::Release);
    }

    async fn call(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, RpcErrorDto> {
        if !self.is_connected() {
            return Err(RpcErrorDto::host_disconnected());
        }
        let Some((id, receiver)) = self.pending.register() else {
            return Err(RpcErrorDto::internal("Không cấp được id yêu cầu."));
        };
        let request = json!({
            "jsonrpc": JSON_RPC,
            "id": id,
            "method": method,
            "params": params,
        });
        let Ok(payload) = serde_json::to_vec(&request) else {
            self.pending.remove(id);
            return Err(RpcErrorDto::internal("Không mã hoá được yêu cầu."));
        };
        let limit = self.max_frame_bytes.load(Ordering::Acquire);
        if payload.is_empty() || payload.len() > limit {
            self.pending.remove(id);
            return Err(RpcErrorDto {
                code: ErrorCode::FrameTooLarge.rpc_code(),
                message: ErrorCode::FrameTooLarge.default_message().to_string(),
                data: Some(Box::new(ErrorCode::FrameTooLarge)),
            });
        }
        if self.tx.send(payload).is_err() {
            self.pending.remove(id);
            return Err(RpcErrorDto::host_disconnected());
        }

        match tokio::time::timeout(timeout, receiver).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(RpcErrorDto::host_disconnected()),
            Err(_) => {
                // Remove the waiter so a late response is logged and dropped.
                self.pending.remove(id);
                Err(RpcErrorDto::timeout())
            }
        }
    }
}

impl Drop for RpcTransport {
    fn drop(&mut self) {
        self.reader_task.abort();
        self.writer_task.abort();
    }
}

struct LiveConnection {
    transport: Arc<RpcTransport>,
    child: Child,
    #[cfg(windows)]
    job: Option<Job>,
}

pub struct RpcV3Host {
    executable: PathBuf,
    launch_args: Vec<String>,
    sink: NotificationSink,
    default_timeout: Duration,
    live: tokio::sync::Mutex<Option<LiveConnection>>,
}

impl RpcV3Host {
    pub fn new(executable: PathBuf, launch_args: Vec<String>, sink: NotificationSink) -> Self {
        Self {
            executable,
            launch_args,
            sink,
            default_timeout: DEFAULT_REQUEST_TIMEOUT,
            live: tokio::sync::Mutex::new(None),
        }
    }

    pub async fn ensure_started(&self) -> Result<(), RpcErrorDto> {
        let mut live = self.live.lock().await;
        if live
            .as_ref()
            .is_some_and(|connection| connection.transport.is_connected())
        {
            return Ok(());
        }
        *live = None;

        let process = spawn_sidecar(&self.executable, &self.launch_args).map_err(|code| {
            RpcErrorDto::internal(format!("Không khởi động được host: {code:?}"))
        })?;
        let transport = RpcTransport::new(process.output, process.input, Arc::clone(&self.sink));
        let initialize = transport
            .call(
                "initialize",
                json!({
                    "protocol_versions": [3],
                    "client_info": {
                        "name": "windagent-desktop",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                    "requested_capabilities": CAPABILITIES,
                }),
                INITIALIZE_TIMEOUT,
            )
            .await?;
        let negotiated: InitializeResult = serde_json::from_value(initialize)
            .map_err(|error| RpcErrorDto::internal(format!("initialize không hợp lệ: {error}")))?;
        if negotiated.protocol_version.get() != 3 {
            return Err(RpcErrorDto::internal("Host không đồng ý protocol v3."));
        }
        transport.set_max_frame_bytes(negotiated.max_frame_bytes.get() as usize);
        *live = Some(LiveConnection {
            transport: Arc::new(transport),
            child: process.child,
            #[cfg(windows)]
            job: process.job,
        });
        Ok(())
    }

    pub async fn rpc_call(
        &self,
        method: &str,
        params: Value,
        parent_hwnd: u64,
    ) -> Result<Value, RpcErrorDto> {
        let method = parse_client_method(method)?;
        if !is_exposed(method) {
            return Err(RpcErrorDto::invalid_params(
                "Phương thức vòng đời chỉ do bridge gọi.",
            ));
        }
        let params = prepare_params(method, params, parent_hwnd)?;
        self.ensure_started().await?;

        let transport = {
            let live = self.live.lock().await;
            Arc::clone(
                &live
                    .as_ref()
                    .ok_or_else(RpcErrorDto::host_disconnected)?
                    .transport,
            )
        };
        let timeout = request_timeout(method, self.default_timeout);
        let result = transport.call(method.as_str(), params, timeout).await;
        if !transport.is_connected() {
            let mut live = self.live.lock().await;
            *live = None;
        }
        result
    }

    /// GAP-22: give the host up to 3 s, then terminate its Job.
    pub async fn stop(&self) {
        let connection = {
            let mut live = self.live.lock().await;
            live.take()
        };
        let Some(mut connection) = connection else {
            return;
        };
        connection.transport.begin_close();

        let started = Instant::now();
        let _ = tokio::time::timeout(
            SHUTDOWN_DEADLINE,
            connection
                .transport
                .call(SHUTDOWN, json!({}), SHUTDOWN_DEADLINE),
        )
        .await;

        let remaining = SHUTDOWN_DEADLINE.saturating_sub(started.elapsed());
        match tokio::time::timeout(remaining, connection.child.wait()).await {
            Ok(Ok(_)) => {}
            _ => {
                #[cfg(windows)]
                if let Some(job) = &connection.job {
                    let _ = job.terminate(1);
                }
                let _ = connection.child.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(1), connection.child.wait()).await;
            }
        }
    }
}

/// Subscribed WebView channels. Notifications are broadcast to every channel;
/// stale channels are dropped on send failure.
#[derive(Default)]
pub struct UpdateHub {
    channels: Mutex<Vec<tauri::ipc::Channel<Value>>>,
}

impl UpdateHub {
    pub fn subscribe(&self, channel: tauri::ipc::Channel<Value>) {
        if let Ok(mut channels) = self.channels.lock() {
            channels.push(channel);
        }
    }

    pub fn broadcast(&self, value: Value) {
        let Ok(mut channels) = self.channels.lock() else {
            return;
        };
        channels.retain(|channel| channel.send(value.clone()).is_ok());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;
    use tokio::io::{AsyncWriteExt, duplex, split};

    fn frame(value: &Value) -> Vec<u8> {
        let body = serde_json::to_vec(value).expect("encode");
        let mut wire = Vec::with_capacity(body.len() + 4);
        wire.extend_from_slice(&(body.len() as u32).to_le_bytes());
        wire.extend_from_slice(&body);
        wire
    }

    #[test]
    fn allowlist_excludes_bridge_owned_lifecycle_methods() {
        assert!(!is_exposed(ClientMethod::Initialize));
        assert!(!is_exposed(ClientMethod::Shutdown));
        assert!(is_exposed(ClientMethod::HostStatus));
        assert!(is_exposed(ClientMethod::SessionPrompt));
        assert!(is_exposed(ClientMethod::CredentialsPrompt));
    }

    #[test]
    fn typed_validation_rejects_unknown_fields() {
        let rejected = prepare_params(ClientMethod::HostStatus, json!({ "bogus": 1 }), 0);
        assert_eq!(
            rejected.expect_err("unknown field").data,
            Some(Box::new(ErrorCode::InvalidParams))
        );

        let accepted = prepare_params(ClientMethod::HostStatus, json!({}), 0)
            .expect("empty host/status params");
        assert_eq!(accepted, json!({}));
    }

    #[test]
    fn credentials_prompt_hwnd_is_overwritten_by_the_bridge() {
        let prepared = prepare_params(
            ClientMethod::CredentialsPrompt,
            json!({ "provider_id": "openai", "parent_hwnd": 99 }),
            0x1234,
        )
        .expect("prepare credentials/prompt");
        assert_eq!(prepared["provider_id"], "openai");
        assert_eq!(prepared["parent_hwnd"], 0x1234);

        let without_hwnd = prepare_params(
            ClientMethod::CredentialsPrompt,
            json!({ "provider_id": "openai" }),
            42,
        )
        .expect("UI omits the HWND");
        assert_eq!(without_hwnd["parent_hwnd"], 42);
    }

    #[tokio::test]
    async fn late_response_after_timeout_does_not_fail_other_requests() {
        let (client, mut stub) = duplex(64 * 1024);
        let (reader, writer) = split(client);
        let sink: NotificationSink = Arc::new(|_| {});
        let transport = RpcTransport::new(reader, writer, sink);

        let stub_task = tokio::spawn(async move {
            let first = read_frame(&mut stub, 1_048_576)
                .await
                .expect("read request")
                .expect("request frame");
            let second = read_frame(&mut stub, 1_048_576)
                .await
                .expect("read request")
                .expect("request frame");
            let first: Value = serde_json::from_slice(&first).expect("decode");
            let second: Value = serde_json::from_slice(&second).expect("decode");
            // Let the first request time out before answering it.
            tokio::time::sleep(Duration::from_millis(150)).await;
            stub.write_all(&frame(&json!({
                "jsonrpc": "2.0",
                "id": first["id"],
                "result": {},
            })))
            .await
            .expect("late response");
            stub.write_all(&frame(&json!({
                "jsonrpc": "2.0",
                "id": second["id"],
                "result": { "ok": true },
            })))
            .await
            .expect("second response");
        });

        let first = transport.call("session/prompt", json!({}), Duration::from_millis(50));
        let second = transport.call("session/list", json!({}), Duration::from_secs(2));
        let (first, second) = tokio::join!(first, second);

        let error = first.expect_err("first request times out");
        assert_eq!(error.data, Some(Box::new(ErrorCode::Timeout)));
        assert_eq!(
            second.expect("second request survives"),
            json!({ "ok": true })
        );
        stub_task.await.expect("stub completes");
    }

    #[tokio::test]
    async fn disconnect_fails_pending_requests_and_notifies_subscribers() {
        let (client, mut stub) = duplex(64 * 1024);
        let (reader, writer) = split(client);
        let seen = Arc::new(StdMutex::new(Vec::<Value>::new()));
        let sink_seen = Arc::clone(&seen);
        let sink: NotificationSink = Arc::new(move |value| {
            sink_seen.lock().expect("sink lock").push(value);
        });
        let transport = RpcTransport::new(reader, writer, sink);

        let stub_task = tokio::spawn(async move {
            let _ = read_frame(&mut stub, 1_048_576).await;
            drop(stub);
        });

        let result = transport
            .call("host/status", json!({}), Duration::from_secs(5))
            .await;
        assert_eq!(
            result.expect_err("disconnect fails the call").code,
            HOST_DISCONNECTED_CODE
        );
        stub_task.await.expect("stub completes");

        let seen = seen.lock().expect("sink lock");
        assert!(seen.iter().any(|value| {
            value["method"] == HOST_UPDATE
                && value["params"]["update"]["type"] == "host_disconnected"
        }));
    }

    #[test]
    fn m3a_methods_are_exposed_and_notifications_are_forwarded() {
        let cases: &[(&str, Value)] = &[
            (
                "session/set_mode",
                json!({ "session_id": "ses-1", "mode": "plan" }),
            ),
            (
                "plan/execute",
                json!({
                    "session_id": "ses-1",
                    "target": { "kind": "plan", "id": "p-1" },
                    "place": "here"
                }),
            ),
            (
                "spec/get",
                json!({ "workspace_id": "ws-1", "spec_id": "s-1" }),
            ),
            (
                "spec/update_task",
                json!({
                    "workspace_id": "ws-1",
                    "spec_id": "s-1",
                    "task_id": "t-1",
                    "status": "done"
                }),
            ),
            ("skills/list", json!({ "workspace_id": "ws-1" })),
            (
                "skills/install",
                json!({ "source_url": "https://example.com/skill.git" }),
            ),
            (
                "skills/confirm_install",
                json!({ "staging_id": "stg-1", "replace": false }),
            ),
            (
                "skills/upsert",
                json!({ "name": "n", "description": "d", "body": "b" }),
            ),
            ("skills/remove", json!({ "name": "n" })),
            (
                "skills/set_enabled",
                json!({ "name": "n", "source": "profile", "enabled": true }),
            ),
            ("mcp/list", json!({})),
            (
                "mcp/upsert",
                json!({
                    "server": {
                        "id": "m",
                        "transport": { "type": "http", "url": "https://example.com/mcp", "headers": [] },
                        "enabled": false
                    }
                }),
            ),
            ("mcp/remove", json!({ "server_id": "m" })),
            ("mcp/import", json!({ "config_json": "{}" })),
            ("mcp/login", json!({ "server_id": "m" })),
            ("mcp/logout", json!({ "server_id": "m" })),
            ("mcp/restart", json!({ "server_id": "m" })),
            ("hooks/list", json!({ "workspace_id": "ws-1" })),
            (
                "hooks/approve",
                json!({ "hook_id": "h-1", "approved_hash": "abc" }),
            ),
            (
                "hooks/set_enabled",
                json!({ "hook_id": "h-1", "enabled": false }),
            ),
            ("memory/list", json!({ "workspace_id": "ws-1" })),
            (
                "memory/update",
                json!({ "scope": "user", "text": "keep short" }),
            ),
            (
                "memory/delete",
                json!({ "scope": "user", "memory_id": "m-1" }),
            ),
            ("memory/undo", json!({ "scope": "user", "batch_id": "b-1" })),
            ("checkpoint/list", json!({ "workspace_id": "ws-1" })),
            (
                "checkpoint/diff",
                json!({ "workspace_id": "ws-1", "checkpoint_id": "cp-1" }),
            ),
            (
                "checkpoint/restore",
                json!({
                    "workspace_id": "ws-1",
                    "checkpoint_id": "cp-1",
                    "scope": "files"
                }),
            ),
            ("lsp/install", json!({ "language": "rust" })),
            ("workspace/revoke_write", json!({ "workspace_id": "ws-1" })),
            ("workspace/grant_write", json!({ "workspace_id": "ws-1" })),
        ];
        assert_eq!(cases.len(), 30);

        for (name, params) in cases {
            let method = parse_client_method(name).expect("method in allowlist");
            assert!(is_exposed(method));
            prepare_params(method, params.clone(), 0).expect("valid params accepted");
            let mut bad = params.clone();
            bad.as_object_mut()
                .expect("object")
                .insert("bogus".to_string(), json!(1));
            assert_eq!(
                prepare_params(method, bad, 0)
                    .expect_err("unknown field rejected")
                    .data,
                Some(Box::new(ErrorCode::InvalidParams))
            );
        }

        let seen = Arc::new(StdMutex::new(Vec::<Value>::new()));
        let sink_seen = Arc::clone(&seen);
        let sink: NotificationSink = Arc::new(move |value| {
            sink_seen.lock().expect("sink lock").push(value);
        });
        let pending = PendingRequests::default();
        for notification in [
            json!({
                "jsonrpc": "2.0",
                "method": MCP_STATUS,
                "params": {
                    "server_id": "fs",
                    "state": "ready",
                    "read_only_tools": 1,
                    "ask_tools": 0
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "method": LSP_STATUS,
                "params": {
                    "workspace_id": "ws-1",
                    "language": "rust",
                    "state": "ready"
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "method": SKILLS_CHANGED,
                "params": { "workspace_id": "ws-1" }
            }),
        ] {
            handle_message(notification, &pending, &sink);
        }
        let seen = seen.lock().expect("sink lock");
        let methods: Vec<&str> = seen
            .iter()
            .filter_map(|v| v.get("method").and_then(Value::as_str))
            .collect();
        assert_eq!(methods, vec![MCP_STATUS, LSP_STATUS, SKILLS_CHANGED]);
    }

    #[test]
    fn m3b_methods_are_exposed_and_notifications_are_forwarded() {
        let schedule = json!({
            "name": "Nightly",
            "enabled": true,
            "paused": false,
            "trigger": { "type": "every", "every_seconds": 3600 },
            "workspace_id": "ws-1",
            "prompt": "Fix tests"
        });
        let cases: &[(&str, Value)] = &[
            ("schedule/list", json!({})),
            ("schedule/upsert", json!({ "schedule": schedule.clone() })),
            ("schedule/remove", json!({ "schedule_id": "sched-1" })),
            ("schedule/run_now", json!({ "schedule_id": "sched-1" })),
            (
                "schedule/pause",
                json!({ "schedule_id": "sched-1", "paused": true }),
            ),
            ("run/list", json!({ "state": "failed", "limit": 5 })),
            ("run/get", json!({ "run_id": "run-1" })),
            ("run/cancel", json!({ "run_id": "run-1" })),
            ("run/retry", json!({ "run_id": "run-1" })),
            ("approvals/list", json!({})),
            (
                "approvals/decide",
                json!({ "run_id": "run-1", "action_key": "k-1", "decision": "allow" }),
            ),
            ("background/set_enabled", json!({ "enabled": false })),
            ("manager/summary", json!({})),
            ("acp/registry", json!({ "force_refresh": true })),
            ("acp/agents/list", json!({})),
            ("acp/agents/probe", json!({ "agent_id": "opencode" })),
        ];
        assert_eq!(cases.len(), 16);

        for (name, params) in cases {
            let method = parse_client_method(name).expect("method in allowlist");
            assert!(is_exposed(method), "{name}");
            prepare_params(method, params.clone(), 0).expect("valid params accepted");
            let mut bad = params.clone();
            bad.as_object_mut()
                .expect("object")
                .insert("bogus".to_string(), json!(1));
            assert_eq!(
                prepare_params(method, bad, 0)
                    .expect_err("unknown field rejected")
                    .data,
                Some(Box::new(ErrorCode::InvalidParams)),
                "{name}"
            );
        }

        let seen = Arc::new(StdMutex::new(Vec::<Value>::new()));
        let sink_seen = Arc::clone(&seen);
        let sink: NotificationSink = Arc::new(move |value| {
            sink_seen.lock().expect("sink lock").push(value);
        });
        let pending = PendingRequests::default();
        for notification in [
            json!({
                "jsonrpc": "2.0",
                "method": SCHEDULES_CHANGED,
                "params": { "schedule_id": "sched-1" }
            }),
            json!({
                "jsonrpc": "2.0",
                "method": RUNS_CHANGED,
                "params": { "run_id": "run-1", "schedule_id": "sched-1", "state": "running" }
            }),
            json!({
                "jsonrpc": "2.0",
                "method": APPROVALS_CHANGED,
                "params": { "pending_count": 2 }
            }),
        ] {
            handle_message(notification, &pending, &sink);
        }
        let seen = seen.lock().expect("sink lock");
        let methods: Vec<&str> = seen
            .iter()
            .filter_map(|v| v.get("method").and_then(Value::as_str))
            .collect();
        assert_eq!(
            methods,
            vec![SCHEDULES_CHANGED, RUNS_CHANGED, APPROVALS_CHANGED]
        );
    }

    #[test]
    fn orch_methods_are_exposed_and_orch_update_is_forwarded() {
        let cases: &[(&str, Value)] = &[
            ("orch/run.list", json!({})),
            ("orch/run.get", json!({ "run_id": "run_1" })),
            (
                "orch/task.list",
                json!({ "run_id": "run_1", "state": "ready" }),
            ),
            (
                "orch/worker.stop",
                json!({ "dispatch_id": "disp_1", "request_id": "req-1" }),
            ),
            (
                "orch/worker.abandon",
                json!({ "dispatch_id": "disp_1", "request_id": "req-5" }),
            ),
            (
                "orch/worker.retry",
                json!({ "dispatch_id": "disp_1", "request_id": "req-2" }),
            ),
            (
                "orch/gate.resolve",
                json!({ "gate_id": "gate_1", "resolution": "main", "request_id": "req-3" }),
            ),
            (
                "orch/message.reply",
                json!({ "message_id": "msg_1", "body": "Use main", "request_id": "req-4" }),
            ),
            (
                "orch/message.list",
                json!({ "run_id": "run_1", "unread_only": true }),
            ),
        ];
        assert_eq!(cases.len(), 9);

        for (name, params) in cases {
            let method = parse_client_method(name).expect("method in allowlist");
            assert!(is_exposed(method), "{name}");
            prepare_params(method, params.clone(), 0).expect("valid params accepted");
            let mut bad = params.clone();
            bad.as_object_mut()
                .expect("object")
                .insert("bogus".to_string(), json!(1));
            assert_eq!(
                prepare_params(method, bad, 0)
                    .expect_err("unknown field rejected")
                    .data,
                Some(Box::new(ErrorCode::InvalidParams)),
                "{name}"
            );
        }

        let seen = Arc::new(StdMutex::new(Vec::<Value>::new()));
        let sink_seen = Arc::clone(&seen);
        let sink: NotificationSink = Arc::new(move |value| {
            sink_seen.lock().expect("sink lock").push(value);
        });
        let pending = PendingRequests::default();
        handle_message(
            json!({
                "jsonrpc": "2.0",
                "method": ORCH_UPDATE,
                "params": {
                    "run_id": "run_1",
                    "change": { "type": "task_upserted", "task": { "id": "task_1" } }
                }
            }),
            &pending,
            &sink,
        );
        let seen = seen.lock().expect("sink lock");
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0]["method"], json!(ORCH_UPDATE));
        assert_eq!(seen[0]["params"]["change"]["type"], json!("task_upserted"));
    }

    #[test]
    fn codegraph_methods_accept_what_the_desktop_sends() {
        let cases: &[(&str, Value)] = &[
            ("codegraph/status", json!({ "workspace_id": "ws-1" })),
            (
                "codegraph/map",
                json!({ "workspace_id": "ws-1", "include_tests": true }),
            ),
            (
                "codegraph/search",
                json!({ "workspace_id": "ws-1", "query": "open", "limit": 30 }),
            ),
            (
                "codegraph/inspect",
                json!({ "workspace_id": "ws-1", "target": "src/lib.rs#open" }),
            ),
            (
                "codegraph/neighbors",
                json!({ "workspace_id": "ws-1", "target": "src/lib.rs", "direction": "out", "limit": 500 }),
            ),
            (
                "codegraph/flow",
                json!({ "workspace_id": "ws-1", "entry": "src/lib.rs#open", "depth": 5, "goal": "src/a.rs" }),
            ),
            (
                "codegraph/impact",
                json!({ "workspace_id": "ws-1", "targets": [] }),
            ),
            (
                "codegraph/semantic_refresh",
                json!({ "workspace_id": "ws-1" }),
            ),
            ("codegraph/trace_control", json!({ "enabled": true })),
            ("codegraph/trace_list", json!({})),
            (
                "codegraph/trace_get",
                json!({ "trace_id": "1", "workspace_id": "ws-1" }),
            ),
        ];
        for (name, params) in cases {
            let method = parse_client_method(name).expect("method in allowlist");
            assert!(is_exposed(method), "{name}");
            let sent = prepare_params(method, params.clone(), 0).expect("valid params accepted");
            for (key, value) in params.as_object().expect("object") {
                assert_eq!(&sent[key], value, "{name} {key}");
            }
        }
    }

    #[test]
    fn long_running_provider_and_ollama_calls_get_extended_timeouts() {
        assert_eq!(
            request_timeout(ClientMethod::CredentialsPrompt, DEFAULT_REQUEST_TIMEOUT),
            CREDENTIALS_PROMPT_TIMEOUT
        );
        assert_eq!(
            request_timeout(ClientMethod::ModelsRefresh, DEFAULT_REQUEST_TIMEOUT),
            MODELS_REFRESH_TIMEOUT
        );
        assert_eq!(
            request_timeout(ClientMethod::OllamaPull, DEFAULT_REQUEST_TIMEOUT),
            OLLAMA_PULL_TIMEOUT
        );
        assert_eq!(
            request_timeout(ClientMethod::ProvidersList, DEFAULT_REQUEST_TIMEOUT),
            DEFAULT_REQUEST_TIMEOUT
        );
    }
}
