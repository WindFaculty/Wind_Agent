import { Channel, invoke } from "@tauri-apps/api/core";
import type {
  AcpAgentsListParams,
  AcpAgentsListResult,
  AcpAgentsProbeParams,
  AcpAgentsProbeResult,
  AcpRegistryParams,
  AcpRegistryResult,
  AgentsListResult,
  ApprovalsChangedNotification,
  ApprovalsDecideParams,
  ApprovalsDecideResult,
  ApprovalsListParams,
  ApprovalsListResult,
  AssistantConfirmReplyParams,
  AssistantConfirmReplyResult,
  AssistantListSourcesParams,
  AssistantListSourcesResult,
  AssistantRunTaskParams,
  AssistantRunTaskResult,
  AssistantSendAudioParams,
  AssistantSendAudioResult,
  AssistantSendTextParams,
  AssistantSendTextResult,
  AssistantSetCaptureParams,
  AssistantSetCaptureResult,
  AssistantSetConfigParams,
  AssistantSetConfigResult,
  AssistantSetContextParams,
  AssistantSetContextResult,
  AssistantSetModeParams,
  AssistantSetModeResult,
  AssistantStartParams,
  AssistantStartResult,
  AssistantStatusParams,
  AssistantStatusResult,
  AssistantStopParams,
  AssistantStopResult,
  AssistantStopTaskParams,
  AssistantStopTaskResult,
  AssistantTranscribeParams,
  AssistantTranscribeResult,
  AssistantUpdateNotification,
  BackgroundSetEnabledParams,
  BackgroundSetEnabledResult,
  BlobReadParams,
  BlobReadResult,
  BrowserOpenProfileParams,
  BrowserOpenProfileResult,
  BrowserRunParams,
  BrowserRunResult,
  BrowserStatusParams,
  BrowserStatusResult,
  BrowserUpdate,
  BudgetsStatusParams,
  BudgetsStatusResult,
  ChangesetGetParams,
  ChangesetGetResult,
  ChangesetListParams,
  ChangesetListResult,
  ChangesetReviewParams,
  ChangesetReviewResult,
  GitAiSessionResult,
  GitCiFailuresParams,
  GitCiFailuresResult,
  GitCiFixResult,
  GitCiFixTaskParams,
  GitCiLogParams,
  GitCiLogResult,
  GitCommitParams,
  GitCommitResult,
  GitFixCommitFailureParams,
  GitContinueParams,
  GitContinueResult,
  GitGenerateCommitParams,
  GitGenerateCommitResult,
  GitGeneratePrParams,
  GitGeneratePrResult,
  GitPushParams,
  GitPushResult,
  GitResolveConflictsParams,
  GitStatusParams,
  GitStatusResult,
  ReviewNoteAddParams,
  ReviewNoteAddResult,
  ReviewNoteDeleteParams,
  ReviewNoteDeleteResult,
  ReviewNoteListParams,
  ReviewNoteListResult,
  ReviewNoteResolveParams,
  ReviewNoteResolveResult,
  ReviewNoteUpdateParams,
  ReviewNoteUpdateResult,
  CheckpointDiffParams,
  CheckpointDiffResult,
  CheckpointListParams,
  CheckpointListResult,
  CheckpointRestoreParams,
  CheckpointRestoreResult,
  CompanyConnectorListParams,
  CompanyConnectorListResult,
  CompanyConnectorUpsertParams,
  CompanyConnectorUpsertResult,
  CompanyEmployeeSetEnabledParams,
  CompanyEmployeeSetEnabledResult,
  CompanyEmployeeUpsertParams,
  CompanyEmployeeUpsertResult,
  CompanyEvalGetParams,
  CompanyEvalGetResult,
  CompanyEvalRunParams,
  CompanyEvalRunResult,
  CompanyEvalSuiteUpsertParams,
  CompanyEvalSuiteUpsertResult,
  CompanyOrgGetParams,
  CompanyOrgGetResult,
  CompanyOrgUpsertParams,
  CompanyOrgUpsertResult,
  CompanyPauseParams,
  CompanyPauseResult,
  CompanyProjectListParams,
  CompanyProjectListResult,
  CompanyProjectUpsertParams,
  CompanyProjectUpsertResult,
  CompanyStartParams,
  CompanyStartResult,
  CompanySummaryParams,
  CompanySummaryResult,
  CompanyOrchestrationCoreRollbackParams,
  CompanyOrchestrationCoreRollbackResult,
  CompanyTaskListParams,
  CompanyTaskListResult,
  CompanyTeamInstallParams,
  CompanyTeamInstallResult,
  CompanyTeamListParams,
  CompanyTeamListResult,
  CompanyTeamUninstallParams,
  CompanyTeamUninstallResult,
  AgentsListParams,
  CredentialsDeleteParams,
  CredentialsDeleteResult,
  CredentialsPromptParams,
  CredentialsPromptResult,
  CredentialsStatusParams,
  CredentialsStatusResult,
  ErrorCode,
  FsReadParams,
  FsReadResult,
  FsSearchParams,
  FsSearchResult,
  FsTreeParams,
  FsTreeResult,
  FsWriteParams,
  FsWriteResult,
  HealthParams,
  HealthResult,
  HooksApproveParams,
  HooksApproveResult,
  HooksListParams,
  HooksListResult,
  HooksSetEnabledParams,
  HooksSetEnabledResult,
  HostStatusParams,
  HostStatusResult,
  HostUpdateNotification,
  CompanyEmployeeDocGetParams,
  CompanyEmployeeDocGetResult,
  CompanyEmployeeDocUpdateParams,
  CompanyEmployeeDocUpdateResult,
  LookAroundDismissParams,
  LookAroundDismissResult,
  LookAroundListParams,
  LookAroundListResult,
  LookAroundRunNowParams,
  LookAroundRunNowResult,
  MemoryUpkeepListParams,
  MemoryUpkeepListResult,
  MemoryUpkeepRunParams,
  MemoryUpkeepRunResult,
  LspInstallParams,
  LspInstallResult,
  LspStatusNotification,
  ManagerSummaryParams,
  ManagerSummaryResult,
  McpImportParams,
  McpImportResult,
  McpListParams,
  McpListResult,
  McpLoginParams,
  McpLoginResult,
  McpLogoutParams,
  McpLogoutResult,
  McpRemoveParams,
  McpRemoveResult,
  McpRestartParams,
  McpRestartResult,
  McpStatusNotification,
  McpUpsertParams,
  McpUpsertResult,
  MemoryDeleteParams,
  MemoryDeleteResult,
  MemoryListParams,
  MemoryListResult,
  MemoryUndoParams,
  MemoryUndoResult,
  MemoryUpdateParams,
  MemoryUpdateResult,
  ModelsListParams,
  ModelsListResult,
  ModelsRefreshParams,
  ModelsRefreshResult,
  OllamaPullParams,
  OllamaPullResult,
  OllamaStatusParams,
  OllamaStatusResult,
  OrchAttentionDismissParams,
  OrchAttentionDismissResult,
  OrchAttentionListParams,
  OrchAttentionListResult,
  OrchGateResolveParams,
  OrchGateResolveResult,
  OrchMessageListParams,
  OrchMessageListResult,
  OrchMessageReplyParams,
  OrchMessageReplyResult,
  OrchRunGetParams,
  OrchRunGetResult,
  OrchRunListParams,
  OrchRunListResult,
  OrchTaskListParams,
  OrchTaskListResult,
  OrchTriggerListParams,
  OrchTriggerListResult,
  OrchTriggerPollParams,
  OrchTriggerPollResult,
  OrchTriggerRemoveParams,
  OrchTriggerRemoveResult,
  OrchTriggerUpsertParams,
  OrchTriggerUpsertResult,
  OrchUpdateNotification,
  OrchWorkerAbandonParams,
  OrchWorkerAbandonResult,
  OrchWorkerRetryParams,
  OrchWorkerRetryResult,
  OrchWorkerStopParams,
  OrchWorkerStopResult,
  PermissionRespondParams,
  PermissionRespondResult,
  PlanExecuteParams,
  PlanExecuteResult,
  ProvidersListParams,
  ProvidersListResult,
  ProvidersRemoveParams,
  ProvidersRemoveResult,
  ProvidersTestParams,
  ProvidersTestResult,
  ProvidersUpsertParams,
  ProvidersUpsertResult,
  RunCancelParams,
  RunCancelResult,
  RunGetParams,
  RunGetResult,
  RunListParams,
  RunListResult,
  RunRetryParams,
  RunRetryResult,
  RunsChangedNotification,
  ScheduleListParams,
  ScheduleListResult,
  SchedulePauseParams,
  SchedulePauseResult,
  ScheduleRemoveParams,
  ScheduleRemoveResult,
  ScheduleRunNowParams,
  ScheduleRunNowResult,
  ScheduleUpsertParams,
  ScheduleUpsertResult,
  SchedulesChangedNotification,
  SessionCancelParams,
  SessionCancelResult,
  SessionCompactParams,
  SessionCompactResult,
  SessionDeleteParams,
  SessionDeleteResult,
  SessionListParams,
  SessionListResult,
  SessionLoadParams,
  SessionLoadResult,
  SessionNewParams,
  SessionNewResult,
  SessionPromptParams,
  SessionPromptResult,
  SessionRenameParams,
  SessionRenameResult,
  SessionResumeParams,
  SessionResumeResult,
  SessionSetModeParams,
  SessionSetModeResult,
  SessionSetModelParams,
  SessionSetModelResult,
  SessionUpdateNotification,
  SettingsGetParams,
  SettingsGetResult,
  SettingsUpdateParams,
  SettingsUpdateResult,
  SkillInstallPreview,
  SkillsChangedNotification,
  SkillsConfirmInstallParams,
  SkillsConfirmInstallResult,
  SkillsInstallParams,
  SkillsListParams,
  SkillsListResult,
  SkillsRemoveParams,
  SkillsRemoveResult,
  SkillsRestoreParams,
  SkillsRestoreResult,
  SkillsSetBindingParams,
  SkillsSetBindingResult,
  SkillsSetEnabledParams,
  SkillsSetEnabledResult,
  SkillsUpsertParams,
  SkillsUpsertResult,
  SkillsVersionsParams,
  SkillsVersionsResult,
  SpecGetParams,
  SpecGetResult,
  SpecUpdateTaskParams,
  SpecUpdateTaskResult,
  UsageCallsParams,
  UsageCallsResult,
  UsageSummaryParams,
  UsageSummaryResult,
  VmDeleteParams,
  VmDeleteResult,
  VmExportParams,
  VmExportResult,
  VmImportParams,
  VmImportResult,
  VmKillParams,
  VmKillResult,
  VmListParams,
  VmListResult,
  VmExecListParams,
  VmExecListResult,
  VmExecCancelParams,
  VmExecCancelResult,
  VmExecStdinParams,
  VmExecStdinResult,
  VmExecOutputParams,
  VmExecOutputResult,
  VmExecForgetParams,
  VmExecForgetResult,
  VmTerminalOpenParams,
  VmTerminalOpenResult,
  VmTerminalReadParams,
  VmTerminalReadResult,
  VmTerminalWriteParams,
  VmTerminalWriteResult,
  VmTerminalResizeParams,
  VmTerminalResizeResult,
  VmTerminalCloseParams,
  VmTerminalCloseResult,
  VmProcessesParams,
  VmProcessesResult,
  VmConsoleParams,
  VmConsoleResult,
  VmChangesParams,
  VmChangesResult,
  VmDisplayCloseParams,
  VmDisplayCloseResult,
  VmDisplayLeaseParams,
  VmDisplayLeaseResult,
  VmDisplayOpenParams,
  VmDisplayOpenResult,
  VmDisplayStatusParams,
  VmDisplayStatusResult,
  VmDisplayTicketParams,
  VmDisplayTicketResult,
  VmOrphansParams,
  VmOrphansResult,
  VmGuiTemplateParams,
  VmGuiTemplateResult,
  AgentVmBuildTemplateParams,
  AgentVmCleanupParams,
  AgentVmCleanupResult,
  AgentVmResizeDiskParams,
  AgentVmSetResourcesParams,
  AgentVmStartParams,
  AgentVmStatusParams,
  AgentVmStatusResult,
  AgentVmStopParams,
  AgentVmTemplateResult,
  VmDiffParams,
  VmDiffResult,
  VmSyncLogParams,
  VmSyncLogResult,
  SessionSteerParams,
  SessionSteerResult,
  VmLogParams,
  VmLogResult,
  VmResizeParams,
  VmResizeResult,
  VmResourcesParams,
  VmResourcesResult,
  VmResourcesSetParams,
  VmResolveConflictParams,
  VmResolveConflictResult,
  VmSetNetworkParams,
  VmSetNetworkResult,
  VmStatusParams,
  VmStatusResult,
  VmStopParams,
  VmStopResult,
  WorkspaceCloseParams,
  WorkspaceCloseResult,
  WorkspaceGrantWriteParams,
  WorkspaceGrantWriteResult,
  WorkspaceListParams,
  WorkspaceListResult,
  WorkspaceOpenParams,
  WorkspaceOpenResult,
  WorkspaceRevokeWriteParams,
  WorkspaceRevokeWriteResult,
  WorkspaceSetStorageParams,
  WorkspaceSetStorageResult,
  WorkspaceUpdateNotification,
  WorktreeCleanupApplyParams,
  WorktreeCleanupApplyResult,
  WorktreeCleanupPreviewParams,
  WorktreeCleanupPreviewResult,
  WorktreeListParams,
  WorktreeListResult,
  CodegraphFlowParams,
  CodegraphFlowResult,
  CodegraphImpactParams,
  CodegraphImpactResult,
  CodegraphInspectParams,
  CodegraphInspectResult,
  CodegraphMapParams,
  CodegraphMapResult,
  CodegraphNeighborsParams,
  CodegraphNeighborsResult,
  CodegraphSearchParams,
  CodegraphSearchResult,
  CodegraphSemanticRefreshParams,
  CodegraphSemanticRefreshResult,
  CodegraphStatusParams,
  CodegraphStatusResult,
  CodegraphTraceControlParams,
  CodegraphTraceControlResult,
  CodegraphTraceGetParams,
  CodegraphTraceGetResult,
  CodegraphTraceListParams,
  CodegraphTraceListResult,
} from "../generated/protocol";

/** Error object returned by the `rpc_call` bridge command. */
export interface RpcError {
  code: number;
  message: string;
  data?: ErrorCode;
}

export class RpcCallError extends Error {
  readonly code: number;
  readonly data?: ErrorCode;

  constructor(error: RpcError) {
    super(error.message);
    this.name = "RpcCallError";
    this.code = error.code;
    this.data = error.data;
  }
}

/** Snapshot chẩn đoán của gateway (`gateway/diagnostics`, P3). */
export interface GatewayPolicySnapshot {
  max_derived_candidates: number;
  all_blocked_wait_ms: number;
  adaptive_pacing: boolean;
  pacing_interval_ms: number;
  max_inflight_per_provider: number;
  quality_guard: boolean;
  auth_quarantine_cooldown_ms: number;
  quota_quarantine_cooldown_ms: number;
}

export interface GatewayCounters {
  calls_total: number;
  calls_ok: number;
  calls_error: number;
  attempts_total: number;
  retries_total: number;
  reroutes_failover: number;
  reroutes_budget_downgrade: number;
  breaker_opens_total: number;
  provider_quarantines_total: number;
  provider_quarantine_clears_total: number;
  all_blocked_total: number;
  all_blocked_waits_total: number;
}

export interface ModelBreakerSnapshot {
  provider_id: string;
  model_id: string;
  state: string;
  failures: number;
  retry_after_ms: number | null;
}

export interface ProviderQuarantineSnapshot {
  provider_id: string;
  quarantined: boolean;
  error_class: string | null;
  retry_after_ms: number | null;
}

export interface RateLimitSnapshot {
  provider_id: string;
  model_id: string;
  cooldown_remaining_ms: number | null;
  daily_exhausted: boolean;
}

export interface DiagnosticEvent {
  ts_ms: number;
  event_id?: string;
  kind: string;
  provider_id: string | null;
  model_id: string | null;
  detail: string;
}

export interface GatewayDiagnostics {
  uptime_ms?: number;
  policy: GatewayPolicySnapshot;
  counters: GatewayCounters;
  models: ModelBreakerSnapshot[];
  providers: ProviderQuarantineSnapshot[];
  rate_limits: RateLimitSnapshot[];
  recent_events: DiagnosticEvent[];
}

export interface GatewayClearQuarantineResult {
  cleared: boolean;
}

function toRpcError(value: unknown): RpcError {
  if (typeof value === "object" && value !== null) {
    const record = value as Record<string, unknown>;
    if (typeof record.code === "number" && typeof record.message === "string") {
      return {
        code: record.code,
        message: record.message,
        ...(record.data === undefined ? {} : { data: record.data as ErrorCode }),
      };
    }
  }
  return {
    code: -32603,
    message: value instanceof Error ? value.message : String(value),
  };
}

/**
 * Method → params/result map for the exposed v3 client methods. `initialize`
 * and `shutdown` are bridge-owned and deliberately absent.
 */
export interface MethodTypes {
  health: { params: HealthParams; result: HealthResult };
  "host/status": { params: HostStatusParams; result: HostStatusResult };
  "workspace/open": { params: WorkspaceOpenParams; result: WorkspaceOpenResult };
  "workspace/close": { params: WorkspaceCloseParams; result: WorkspaceCloseResult };
  "workspace/list": { params: WorkspaceListParams; result: WorkspaceListResult };
  "workspace/set_storage": {
    params: WorkspaceSetStorageParams;
    result: WorkspaceSetStorageResult;
  };
  "workspace/revoke_write": {
    params: WorkspaceRevokeWriteParams;
    result: WorkspaceRevokeWriteResult;
  };
  "workspace/grant_write": {
    params: WorkspaceGrantWriteParams;
    result: WorkspaceGrantWriteResult;
  };
  "fs/tree": { params: FsTreeParams; result: FsTreeResult };
  "fs/read": { params: FsReadParams; result: FsReadResult };
  "fs/write": { params: FsWriteParams; result: FsWriteResult };
  "fs/search": { params: FsSearchParams; result: FsSearchResult };
  "session/new": { params: SessionNewParams; result: SessionNewResult };
  "session/list": { params: SessionListParams; result: SessionListResult };
  "session/load": { params: SessionLoadParams; result: SessionLoadResult };
  "session/prompt": { params: SessionPromptParams; result: SessionPromptResult };
  "session/cancel": { params: SessionCancelParams; result: SessionCancelResult };
  "session/set_model": { params: SessionSetModelParams; result: SessionSetModelResult };
  "session/resume": { params: SessionResumeParams; result: SessionResumeResult };
  "session/compact": { params: SessionCompactParams; result: SessionCompactResult };
  "session/delete": { params: SessionDeleteParams; result: SessionDeleteResult };
  "session/rename": { params: SessionRenameParams; result: SessionRenameResult };
  "session/set_mode": { params: SessionSetModeParams; result: SessionSetModeResult };
  "plan/execute": { params: PlanExecuteParams; result: PlanExecuteResult };
  "spec/get": { params: SpecGetParams; result: SpecGetResult };
  "spec/update_task": { params: SpecUpdateTaskParams; result: SpecUpdateTaskResult };
  "permission/respond": { params: PermissionRespondParams; result: PermissionRespondResult };
  "changeset/list": { params: ChangesetListParams; result: ChangesetListResult };
  "changeset/get": { params: ChangesetGetParams; result: ChangesetGetResult };
  "changeset/review": { params: ChangesetReviewParams; result: ChangesetReviewResult };
  "git/status": { params: GitStatusParams; result: GitStatusResult };
  "git/commit": { params: GitCommitParams; result: GitCommitResult };
  "git/push": { params: GitPushParams; result: GitPushResult };
  "git/continue": { params: GitContinueParams; result: GitContinueResult };
  "git/generate_commit": { params: GitGenerateCommitParams; result: GitGenerateCommitResult };
  "git/generate_pr": { params: GitGeneratePrParams; result: GitGeneratePrResult };
  "git/fix_commit_failure": { params: GitFixCommitFailureParams; result: GitAiSessionResult };
  "git/resolve_conflicts": { params: GitResolveConflictsParams; result: GitAiSessionResult };
  "git/ci_failures": { params: GitCiFailuresParams; result: GitCiFailuresResult };
  "git/ci_log": { params: GitCiLogParams; result: GitCiLogResult };
  "git/ci_fix_task": { params: GitCiFixTaskParams; result: GitCiFixResult };
  "review/note.add": { params: ReviewNoteAddParams; result: ReviewNoteAddResult };
  "review/note.update": { params: ReviewNoteUpdateParams; result: ReviewNoteUpdateResult };
  "review/note.resolve": { params: ReviewNoteResolveParams; result: ReviewNoteResolveResult };
  "review/note.delete": { params: ReviewNoteDeleteParams; result: ReviewNoteDeleteResult };
  "review/note.list": { params: ReviewNoteListParams; result: ReviewNoteListResult };
  "models/list": { params: ModelsListParams; result: ModelsListResult };
  "models/refresh": { params: ModelsRefreshParams; result: ModelsRefreshResult };
  "providers/list": { params: ProvidersListParams; result: ProvidersListResult };
  "providers/upsert": { params: ProvidersUpsertParams; result: ProvidersUpsertResult };
  "providers/remove": { params: ProvidersRemoveParams; result: ProvidersRemoveResult };
  "providers/test": { params: ProvidersTestParams; result: ProvidersTestResult };
  "ollama/status": { params: OllamaStatusParams; result: OllamaStatusResult };
  "ollama/pull": { params: OllamaPullParams; result: OllamaPullResult };
  "budgets/status": { params: BudgetsStatusParams; result: BudgetsStatusResult };
  "browser/status": { params: BrowserStatusParams; result: BrowserStatusResult };
  "browser/open_profile": { params: BrowserOpenProfileParams; result: BrowserOpenProfileResult };
  "browser/takeover": { params: BrowserRunParams; result: BrowserRunResult };
  "browser/resume": { params: BrowserRunParams; result: BrowserRunResult };
  "browser/stop": { params: BrowserRunParams; result: BrowserRunResult };
  // The bridge injects `parent_hwnd`; the UI cannot choose it.
  "credentials/prompt": {
    params: Omit<CredentialsPromptParams, "parent_hwnd">;
    result: CredentialsPromptResult;
  };
  "credentials/delete": { params: CredentialsDeleteParams; result: CredentialsDeleteResult };
  "credentials/status": { params: CredentialsStatusParams; result: CredentialsStatusResult };
  "usage/summary": { params: UsageSummaryParams; result: UsageSummaryResult };
  "usage/calls": { params: UsageCallsParams; result: UsageCallsResult };
  "settings/get": { params: SettingsGetParams; result: SettingsGetResult };
  "settings/update": { params: SettingsUpdateParams; result: SettingsUpdateResult };
  "agents/list": { params: AgentsListParams; result: AgentsListResult };
  "blob/read": { params: BlobReadParams; result: BlobReadResult };
  "skills/list": { params: SkillsListParams; result: SkillsListResult };
  "skills/install": { params: SkillsInstallParams; result: SkillInstallPreview };
  "skills/confirm_install": {
    params: SkillsConfirmInstallParams;
    result: SkillsConfirmInstallResult;
  };
  "skills/upsert": { params: SkillsUpsertParams; result: SkillsUpsertResult };
  "skills/remove": { params: SkillsRemoveParams; result: SkillsRemoveResult };
  "skills/set_enabled": { params: SkillsSetEnabledParams; result: SkillsSetEnabledResult };
  "skills/versions": { params: SkillsVersionsParams; result: SkillsVersionsResult };
  "skills/restore": { params: SkillsRestoreParams; result: SkillsRestoreResult };
  "skills/set_binding": { params: SkillsSetBindingParams; result: SkillsSetBindingResult };
  "mcp/list": { params: McpListParams; result: McpListResult };
  "mcp/upsert": { params: McpUpsertParams; result: McpUpsertResult };
  "mcp/remove": { params: McpRemoveParams; result: McpRemoveResult };
  "mcp/import": { params: McpImportParams; result: McpImportResult };
  "mcp/login": { params: McpLoginParams; result: McpLoginResult };
  "mcp/logout": { params: McpLogoutParams; result: McpLogoutResult };
  "mcp/restart": { params: McpRestartParams; result: McpRestartResult };
  "hooks/list": { params: HooksListParams; result: HooksListResult };
  "hooks/approve": { params: HooksApproveParams; result: HooksApproveResult };
  "hooks/set_enabled": { params: HooksSetEnabledParams; result: HooksSetEnabledResult };
  "memory/list": { params: MemoryListParams; result: MemoryListResult };
  "memory/update": { params: MemoryUpdateParams; result: MemoryUpdateResult };
  "memory/delete": { params: MemoryDeleteParams; result: MemoryDeleteResult };
  "memory/undo": { params: MemoryUndoParams; result: MemoryUndoResult };
  "memory/upkeep/run": { params: MemoryUpkeepRunParams; result: MemoryUpkeepRunResult };
  "memory/upkeep/list": { params: MemoryUpkeepListParams; result: MemoryUpkeepListResult };
  "look_around/list": { params: LookAroundListParams; result: LookAroundListResult };
  "look_around/run_now": { params: LookAroundRunNowParams; result: LookAroundRunNowResult };
  "look_around/dismiss": { params: LookAroundDismissParams; result: LookAroundDismissResult };
  "checkpoint/list": { params: CheckpointListParams; result: CheckpointListResult };
  "checkpoint/diff": { params: CheckpointDiffParams; result: CheckpointDiffResult };
  "checkpoint/restore": { params: CheckpointRestoreParams; result: CheckpointRestoreResult };
  "lsp/install": { params: LspInstallParams; result: LspInstallResult };
  "schedule/list": { params: ScheduleListParams; result: ScheduleListResult };
  "schedule/upsert": { params: ScheduleUpsertParams; result: ScheduleUpsertResult };
  "schedule/remove": { params: ScheduleRemoveParams; result: ScheduleRemoveResult };
  "schedule/run_now": { params: ScheduleRunNowParams; result: ScheduleRunNowResult };
  "schedule/pause": { params: SchedulePauseParams; result: SchedulePauseResult };
  "run/list": { params: RunListParams; result: RunListResult };
  "run/get": { params: RunGetParams; result: RunGetResult };
  "run/cancel": { params: RunCancelParams; result: RunCancelResult };
  "run/retry": { params: RunRetryParams; result: RunRetryResult };
  "approvals/list": { params: ApprovalsListParams; result: ApprovalsListResult };
  "approvals/decide": { params: ApprovalsDecideParams; result: ApprovalsDecideResult };
  "background/set_enabled": {
    params: BackgroundSetEnabledParams;
    result: BackgroundSetEnabledResult;
  };
  "manager/summary": { params: ManagerSummaryParams; result: ManagerSummaryResult };
  "acp/registry": { params: AcpRegistryParams; result: AcpRegistryResult };
  "acp/agents/list": { params: AcpAgentsListParams; result: AcpAgentsListResult };
  "acp/agents/probe": { params: AcpAgentsProbeParams; result: AcpAgentsProbeResult };
  "vm/status": { params: VmStatusParams; result: VmStatusResult };
  "vm/stop": { params: VmStopParams; result: VmStopResult };
  "vm/kill": { params: VmKillParams; result: VmKillResult };
  "vm/resize": { params: VmResizeParams; result: VmResizeResult };
  "vm/resources": { params: VmResourcesParams; result: VmResourcesResult };
  "vm/resources_set": { params: VmResourcesSetParams; result: VmResourcesResult };
  "vm/set_network": { params: VmSetNetworkParams; result: VmSetNetworkResult };
  "vm/import": { params: VmImportParams; result: VmImportResult };
  "vm/export": { params: VmExportParams; result: VmExportResult };
  "vm/delete": { params: VmDeleteParams; result: VmDeleteResult };
  "vm/log": { params: VmLogParams; result: VmLogResult };
  "vm/resolve_conflict": {
    params: VmResolveConflictParams;
    result: VmResolveConflictResult;
  };
  "vm/list": { params: VmListParams; result: VmListResult };
  "vm/exec_list": { params: VmExecListParams; result: VmExecListResult };
  "vm/exec_cancel": { params: VmExecCancelParams; result: VmExecCancelResult };
  "vm/exec_stdin": { params: VmExecStdinParams; result: VmExecStdinResult };
  "vm/processes": { params: VmProcessesParams; result: VmProcessesResult };
  "vm/console": { params: VmConsoleParams; result: VmConsoleResult };
  "vm/changes": { params: VmChangesParams; result: VmChangesResult };
  "vm/diff": { params: VmDiffParams; result: VmDiffResult };
  "vm/sync_log": { params: VmSyncLogParams; result: VmSyncLogResult };
  "vm/display_open": { params: VmDisplayOpenParams; result: VmDisplayOpenResult };
  "vm/display_close": { params: VmDisplayCloseParams; result: VmDisplayCloseResult };
  "vm/display_status": { params: VmDisplayStatusParams; result: VmDisplayStatusResult };
  "vm/display_ticket": { params: VmDisplayTicketParams; result: VmDisplayTicketResult };
  "vm/display_lease": { params: VmDisplayLeaseParams; result: VmDisplayLeaseResult };
  "vm/orphans": { params: VmOrphansParams; result: VmOrphansResult };
  "vm/gui_template": { params: VmGuiTemplateParams; result: VmGuiTemplateResult };
  "agent_vm/status": { params: AgentVmStatusParams; result: AgentVmStatusResult };
  "agent_vm/start": { params: AgentVmStartParams; result: AgentVmStatusResult };
  "agent_vm/stop": { params: AgentVmStopParams; result: AgentVmStatusResult };
  "agent_vm/set_resources": { params: AgentVmSetResourcesParams; result: AgentVmStatusResult };
  "agent_vm/resize_disk": { params: AgentVmResizeDiskParams; result: AgentVmStatusResult };
  "agent_vm/build_template": {
    params: AgentVmBuildTemplateParams;
    result: AgentVmTemplateResult;
  };
  "agent_vm/cleanup": { params: AgentVmCleanupParams; result: AgentVmCleanupResult };
  "vm/exec_output": { params: VmExecOutputParams; result: VmExecOutputResult };
  "vm/exec_forget": { params: VmExecForgetParams; result: VmExecForgetResult };
  "vm/terminal_open": { params: VmTerminalOpenParams; result: VmTerminalOpenResult };
  "vm/terminal_read": { params: VmTerminalReadParams; result: VmTerminalReadResult };
  "vm/terminal_write": { params: VmTerminalWriteParams; result: VmTerminalWriteResult };
  "vm/terminal_resize": { params: VmTerminalResizeParams; result: VmTerminalResizeResult };
  "vm/terminal_close": { params: VmTerminalCloseParams; result: VmTerminalCloseResult };
  "session/steer": { params: SessionSteerParams; result: SessionSteerResult };
  "company/start": { params: CompanyStartParams; result: CompanyStartResult };
  "company/pause": { params: CompanyPauseParams; result: CompanyPauseResult };
  "company/org/get": { params: CompanyOrgGetParams; result: CompanyOrgGetResult };
  "company/org/upsert": { params: CompanyOrgUpsertParams; result: CompanyOrgUpsertResult };
  "company/employee/upsert": { params: CompanyEmployeeUpsertParams; result: CompanyEmployeeUpsertResult };
  "company/employee/set_enabled": { params: CompanyEmployeeSetEnabledParams; result: CompanyEmployeeSetEnabledResult };
  "company/employee/doc/get": { params: CompanyEmployeeDocGetParams; result: CompanyEmployeeDocGetResult };
  "company/employee/doc/update": { params: CompanyEmployeeDocUpdateParams; result: CompanyEmployeeDocUpdateResult };
  "company/project/upsert": { params: CompanyProjectUpsertParams; result: CompanyProjectUpsertResult };
  "company/project/list": { params: CompanyProjectListParams; result: CompanyProjectListResult };
  "company/task/list": { params: CompanyTaskListParams; result: CompanyTaskListResult };
  "company/eval/suite/upsert": {
    params: CompanyEvalSuiteUpsertParams;
    result: CompanyEvalSuiteUpsertResult;
  };
  "company/eval/run": { params: CompanyEvalRunParams; result: CompanyEvalRunResult };
  "company/eval/get": { params: CompanyEvalGetParams; result: CompanyEvalGetResult };
  "company/team/list": { params: CompanyTeamListParams; result: CompanyTeamListResult };
  "company/team/install": { params: CompanyTeamInstallParams; result: CompanyTeamInstallResult };
  "company/team/uninstall": {
    params: CompanyTeamUninstallParams;
    result: CompanyTeamUninstallResult;
  };
  "company/connector/upsert": {
    params: CompanyConnectorUpsertParams;
    result: CompanyConnectorUpsertResult;
  };
  "company/connector/list": { params: CompanyConnectorListParams; result: CompanyConnectorListResult };
  "company/summary": { params: CompanySummaryParams; result: CompanySummaryResult };
  "company/orchestration_core.rollback": {
    params: CompanyOrchestrationCoreRollbackParams;
    result: CompanyOrchestrationCoreRollbackResult;
  };
  "orch/run.list": { params: OrchRunListParams; result: OrchRunListResult };
  "orch/run.get": { params: OrchRunGetParams; result: OrchRunGetResult };
  "orch/task.list": { params: OrchTaskListParams; result: OrchTaskListResult };
  "orch/worker.stop": { params: OrchWorkerStopParams; result: OrchWorkerStopResult };
  "orch/worker.abandon": { params: OrchWorkerAbandonParams; result: OrchWorkerAbandonResult };
  "orch/worker.retry": { params: OrchWorkerRetryParams; result: OrchWorkerRetryResult };
  "orch/gate.resolve": { params: OrchGateResolveParams; result: OrchGateResolveResult };
  "orch/message.reply": { params: OrchMessageReplyParams; result: OrchMessageReplyResult };
  "orch/message.list": { params: OrchMessageListParams; result: OrchMessageListResult };
  "orch/trigger.list": { params: OrchTriggerListParams; result: OrchTriggerListResult };
  "orch/trigger.upsert": { params: OrchTriggerUpsertParams; result: OrchTriggerUpsertResult };
  "orch/trigger.remove": { params: OrchTriggerRemoveParams; result: OrchTriggerRemoveResult };
  "orch/trigger.poll": { params: OrchTriggerPollParams; result: OrchTriggerPollResult };
  "orch/attention.list": { params: OrchAttentionListParams; result: OrchAttentionListResult };
  "orch/attention.dismiss": {
    params: OrchAttentionDismissParams;
    result: OrchAttentionDismissResult;
  };
  "worktree/list": { params: WorktreeListParams; result: WorktreeListResult };
  "worktree/cleanup_preview": {
    params: WorktreeCleanupPreviewParams;
    result: WorktreeCleanupPreviewResult;
  };
  "worktree/cleanup_apply": {
    params: WorktreeCleanupApplyParams;
    result: WorktreeCleanupApplyResult;
  };
  "assistant/status": { params: AssistantStatusParams; result: AssistantStatusResult };
  "assistant/list_sources": {
    params: AssistantListSourcesParams;
    result: AssistantListSourcesResult;
  };
  "assistant/start": { params: AssistantStartParams; result: AssistantStartResult };
  "assistant/stop": { params: AssistantStopParams; result: AssistantStopResult };
  "assistant/send_audio": { params: AssistantSendAudioParams; result: AssistantSendAudioResult };
  "assistant/send_text": { params: AssistantSendTextParams; result: AssistantSendTextResult };
  "assistant/set_capture": {
    params: AssistantSetCaptureParams;
    result: AssistantSetCaptureResult;
  };
  "assistant/set_context": {
    params: AssistantSetContextParams;
    result: AssistantSetContextResult;
  };
  "assistant/set_mode": { params: AssistantSetModeParams; result: AssistantSetModeResult };
  "assistant/run_task": { params: AssistantRunTaskParams; result: AssistantRunTaskResult };
  "assistant/stop_task": { params: AssistantStopTaskParams; result: AssistantStopTaskResult };
  "assistant/confirm_reply": {
    params: AssistantConfirmReplyParams;
    result: AssistantConfirmReplyResult;
  };
  "assistant/transcribe": {
    params: AssistantTranscribeParams;
    result: AssistantTranscribeResult;
  };
  "assistant/set_config": {
    params: AssistantSetConfigParams;
    result: AssistantSetConfigResult;
  };
  "codegraph/flow": {
    params: CodegraphFlowParams;
    result: CodegraphFlowResult;
  };
  "codegraph/impact": {
    params: CodegraphImpactParams;
    result: CodegraphImpactResult;
  };
  "codegraph/inspect": {
    params: CodegraphInspectParams;
    result: CodegraphInspectResult;
  };
  "codegraph/map": {
    params: CodegraphMapParams;
    result: CodegraphMapResult;
  };
  "codegraph/neighbors": {
    params: CodegraphNeighborsParams;
    result: CodegraphNeighborsResult;
  };
  "codegraph/search": {
    params: CodegraphSearchParams;
    result: CodegraphSearchResult;
  };
  "codegraph/semantic_refresh": {
    params: CodegraphSemanticRefreshParams;
    result: CodegraphSemanticRefreshResult;
  };
  "codegraph/status": {
    params: CodegraphStatusParams;
    result: CodegraphStatusResult;
  };
  "codegraph/trace_control": {
    params: CodegraphTraceControlParams;
    result: CodegraphTraceControlResult;
  };
  "codegraph/trace_get": {
    params: CodegraphTraceGetParams;
    result: CodegraphTraceGetResult;
  };
  "codegraph/trace_list": {
    params: CodegraphTraceListParams;
    result: CodegraphTraceListResult;
  };
}

export type Method = keyof MethodTypes;

export async function call<M extends Method>(
  method: M,
  params: MethodTypes[M]["params"],
): Promise<MethodTypes[M]["result"]> {
  try {
    return await invoke<MethodTypes[M]["result"]>("rpc_call", { method, params });
  } catch (error) {
    throw new RpcCallError(toRpcError(error));
  }
}

/** Wrapper cho các RPC chẩn đoán ngoài schema protocol v3 (P3). */
export async function gatewayDiagnostics(): Promise<GatewayDiagnostics> {
  try {
    return await invoke<GatewayDiagnostics>("rpc_call", {
      method: "gateway/diagnostics",
      params: {},
    });
  } catch (error) {
    throw new RpcCallError(toRpcError(error));
  }
}

export async function gatewayClearQuarantine(
  provider_id: string,
): Promise<GatewayClearQuarantineResult> {
  try {
    return await invoke<GatewayClearQuarantineResult>("rpc_call", {
      method: "gateway/clear_quarantine",
      params: { provider_id },
    });
  } catch (error) {
    throw new RpcCallError(toRpcError(error));
  }
}

/** Bridge-only update: the host process disappeared. */
export interface HostDisconnectedNotification {
  update: { type: "host_disconnected" };
}

export type UpdateEnvelope =
  | { method: "session/update"; params: SessionUpdateNotification }
  | { method: "workspace/update"; params: WorkspaceUpdateNotification }
  | {
      method: "host/update";
      params: HostUpdateNotification | HostDisconnectedNotification;
    }
  | { method: "browser/update"; params: BrowserUpdate }
  | { method: "mcp/status"; params: McpStatusNotification }
  | { method: "lsp/status"; params: LspStatusNotification }
  | { method: "skills/changed"; params: SkillsChangedNotification }
  | { method: "schedules/changed"; params: SchedulesChangedNotification }
  | { method: "runs/changed"; params: RunsChangedNotification }
  | { method: "approvals/changed"; params: ApprovalsChangedNotification }
  | { method: "orch/update"; params: OrchUpdateNotification }
  | { method: "assistant/update"; params: AssistantUpdateNotification };

/**
 * Subscribe to host notifications. Returns an unsubscribe function; the bridge
 * keeps the channel alive, so messages received after unsubscribe are ignored.
 */
export function subscribe(onUpdate: (update: UpdateEnvelope) => void): () => void {
  const channel = new Channel<UpdateEnvelope>();
  let active = true;
  channel.onmessage = (update) => {
    if (active) onUpdate(update);
  };
  void invoke("subscribe_updates", { channel }).catch((error: unknown) => {
    console.error("subscribe_updates failed:", toRpcError(error).message);
  });
  return () => {
    active = false;
    channel.onmessage = () => {};
  };
}
