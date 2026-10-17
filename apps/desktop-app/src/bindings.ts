/**
 * Hand-written wire types for the Tauri commands the renderer consumes.
 *
 * These are transcribed from the Rust side, not generated. Every field below
 * cites the line it came from, because a binding that drifts from the producer
 * fails at runtime with no compiler to catch it.
 *
 * Why not `ts-rs`: all 30 commands return `serde_json::Value`
 * (`apps/desktop-app/src/main.rs`), so a derive macro emits `any` for the whole
 * surface unless every command signature is rewritten. Five commands build
 * their payload as a `json!` literal, which no derive macro can see into at
 * all -- including `app_status`, the single most-consumed payload in the app.
 * The remaining structs live in three crates, one of them `wind-runtime`, so
 * deriving would pull a proc-macro into the crate that ships inside the host.
 * See `docs/adr/ADR-021-desktop-ui-react-vite.md`.
 *
 * Two conventions in this file are not guesses, and both have bitten before:
 *
 * - A field is `| null`, never optional, when Rust is `Option<T>` under a plain
 *   `#[derive(Serialize)]`. Serde writes those as JSON `null`.
 * - A field is `?` ONLY when the Rust side carries
 *   `#[serde(default, skip_serializing_if = "...")]`, which drops the key
 *   entirely rather than writing null. Getting this backwards is exactly the
 *   bug the old renderer's `?? []` fallbacks were hiding, so it is worth the
 *   repetition.
 */

// ---------------------------------------------------------------------------
// Enumerations
// ---------------------------------------------------------------------------

/*
 * V1 command surface types. Feature domain contracts live in `shared/types/`;
 * this file only binds them to command names, because `tests/ui_contract.rs`
 * reconciles `CommandMap`/`CommandArgs` against the Rust registry in both
 * directions.
 */
import type {
  AgentEventsPollQuery,
  AgentMessagePage,
  AgentMessagesQuery,
  AgentSessionDetail,
  AgentSessionGetQuery,
  AgentSessionSummary,
  AgentUsage,
  CancelTurnQuery,
  CreateSessionRequest,
  LogEntry,
  LogsQuery,
  SendMessageRequest,
  SessionIdQuery,
  SubAgentDetail,
  SubAgentNode,
  SubAgentQuery,
  TodoItem,
  ToolInvocation,
} from "./shared/types/agent";
import type {
  AssetByIdQuery,
  AssetDetail,
  AssetImportRequest,
  AssetSummary,
  AssetUpdateRequest,
  AssetUsage,
  AssetVersion,
  AssetsQuery,
} from "./shared/types/assets";
import type { DesktopEvent } from "./shared/types/events";
import type {
  ArtifactsQuery,
  Character,
  CreateFilmRequest,
  EditView,
  FilmIdQuery,
  FilmProject,
  FilmProjectSummary,
  PipelineStage,
  PipelineUpdateQuery,
  ReviewView,
  Scene,
  ScriptDoc,
  ScriptSaveQuery,
  Shot,
  ShootingView,
  ShotsQuery,
  StageArtifact,
  StageDetail,
  StageQuery,
  StoryDoc,
  StorySaveQuery,
  StoryboardPanel,
} from "./shared/types/film";
import type { RenderShotQuery } from "./shared/types/film-shooting";
import type {
  BenchmarkRun,
  DecisionLogEntry,
  DecisionLogsQuery,
  DecisionMetrics,
  DecisionRecord,
  DecisionRecordsQuery,
  LocalModelStatus,
  LocalRuntimeInfo,
  RuntimeLoadQuery,
} from "./shared/types/localDecision";
import type {
  FilmArtifactAttachQuery,
  RecordingControlView,
  RecordingExportQuery,
  RecordingIdQuery,
  RecordingStartQuery,
} from "./shared/types/recording";
import type { ExportJob, ExportRequest, OutputByIdQuery, ProjectOutput, ProjectOutputDetail } from "./shared/types/projects";
import type {
  CredentialByIdQuery,
  CredentialSaveRequest,
  CredentialSummary,
  DashboardQuery,
  ProviderByIdQuery,
  ProviderDetail,
  ProviderFilterQuery,
  ProviderModel,
  ProviderHealthEntry,
  ProviderSaveRequest,
  ProviderSummary,
  RequestByIdQuery,
  RequestQuery,
  RouterDashboard,
  RouterHealth,
  RouterRequestDetail,
  RouterRequestSummary,
} from "./shared/types/router";
import type {
  AboutInfo,
  ResetSectionRequest,
  SetSettingRequest,
  SettingsCatalog,
  StorageReport,
  UpdateStatus,
} from "./shared/types/settings";


/**
 * `apps/desktop/src/onboarding.rs:20-29` with `#[serde(rename_all = "snake_case")]`
 * at :19. The eight probed tools; the first three in REQUIRED_DEPENDENCIES
 * block a coding mission when absent (`onboarding.rs:107-111`).
 */
export type DependencyId =
  | "vscode"
  | "edge"
  | "git"
  | "rust"
  | "python"
  | "blender"
  | "unreal"
  | "ffmpeg";

/** `onboarding.rs:107-111` -- the tools that block a mission when missing. */
export const REQUIRED_DEPENDENCIES: readonly DependencyId[] = ["git", "rust", "python"] as const;

/**
 * `apps/desktop/src/settings.rs:14-18` with `#[serde(rename_all = "snake_case")]`.
 * Deliberately NOT `"local"`/`"provider"`: `as_str()` at :20-26 spells these
 * out, and `main.rs:129` writes `as_str()` into the response, not the variant.
 */
export type PrivacyMode = "local_only" | "provider_allowed";

/**
 * `apps/desktop/src/onboarding.rs:365-369`. The wire values come from
 * `as_str()` at :372-378, not from the variant names -- `P1080p60` serialises
 * as `"1080p60"` and `Efficient720p30` as `"720p30"`.
 *
 * `core.rs:252-267` rejects anything else without persisting, so this union is
 * the complete set the host can honour.
 */
export type RecordingProfile = "1080p60" | "1600p60" | "720p30";

/** `main.rs:288-293` -- the match that turns a wire string into `TaskControl`. */
export type TaskControlName = "pause" | "resume" | "cancel" | "emergency_stop";

/**
 * `apps/desktop/src/integrations.rs:11-16`. NO `rename_all` here, so serde
 * writes the variant names verbatim: `"Healthy"`, not `"healthy"`. Every other
 * enum in this file is snake_case, so switching case by habit silently
 * produces a value nothing compares equal to.
 */
export type IntegrationHealth = "Detected" | "Healthy" | "Degraded" | "Unavailable";

/** `apps/desktop-app/src/core/views.rs:107-114`, `rename_all = "snake_case"`. */
export type ResyncCause = "host_generation_changed" | "run_not_open" | "snapshot_rejected";

// ---------------------------------------------------------------------------
// Leaf views
// ---------------------------------------------------------------------------

/** `apps/desktop-app/src/core/views.rs:6-19`. */
export interface HostStatus {
  reachable: boolean;
  pid: number | null;
  generation: number | null;
  protocol_version: number | null;
  schema_version: number | null;
  emergency_stopped: boolean;
  /** True while the host reports a recovery or terminal-commit failure. */
  degraded: boolean;
  degraded_reason: string | null;
  spawned_by_app: boolean;
  note: string;
}

/** `core/views.rs:22-28`. */
export interface RouterStatus {
  configured: boolean;
  reachable: boolean;
  endpoint: string | null;
  pid: number | null;
  note: string;
}

/** `core/views.rs:31-36`. The provider value is a keychain reference, not a secret. */
export interface CredentialStatus {
  provider: string;
  present: boolean;
  backend: string;
  note: string;
}

/** `apps/desktop/src/onboarding.rs:118-124`. */
export interface DependencyStatus {
  id: DependencyId;
  name: string;
  detected: boolean;
  path: string | null;
  version: string | null;
}

/** `apps/desktop/src/onboarding.rs:150-152`. */
export interface DependencyReport {
  statuses: DependencyStatus[];
}

/** `apps/desktop/src/integrations.rs:30-38`. */
export interface IntegrationStatus {
  integration_id: string;
  capability: string;
  version: string;
  health: IntegrationHealth;
  supported_operations: string[];
  permissions: string[];
  degraded_reason: string | null;
}

/** `apps/desktop/src/integrations.rs:76-80`. */
export interface IntegrationsView {
  /** False means discovery is not exposed yet -- NOT "there are none". */
  available: boolean;
  note: string;
  integrations: IntegrationStatus[];
}

/**
 * `core/views.rs:56-60`. Identity only: the control API never exposes the tool
 * arguments an approval would authorize.
 */
export interface PendingGrant {
  approval_id: string;
  operation_id: string;
  state: string;
}

/**
 * `core/views.rs:66-71`. `available: false` means the queue could not be read
 * in full, so this view must never be rendered as an empty queue.
 */
export interface GrantsView {
  available: boolean;
  note: string;
  tool_policy: string;
  pending: PendingGrant[];
}

/**
 * The one `query` argument of `decide_grant` (`commands/app.rs`). camelCase
 * because Tauri renames top-level arguments only.
 */
export interface DecideGrantQuery {
  approvalId: string;
  approved: boolean;
  /** Stored with the durable decision. */
  reason?: string;
}

// ---------------------------------------------------------------------------
// Control-plane views (wind_runtime::control)
// ---------------------------------------------------------------------------

/** `runtime/wind-runtime/src/control/contract.rs:102-105`. */
export interface TaskTreeRowView {
  task_id: string;
  state: string;
}

/** `contract.rs:94-100`. */
export interface TurnTreeView {
  turn_id: string;
  ordinal: number;
  state: string;
  execution_phase: string | null;
  tasks: TaskTreeRowView[];
}

/** `contract.rs:107-110`. */
export interface AgentSummaryView {
  agent_id: string;
  state: string;
}

/**
 * `contract.rs:58-92`.
 *
 * `turn_rows` and `agent_rows` carry
 * `#[serde(default, skip_serializing_if = "Vec::is_empty")]` at :85 and :88,
 * and `domain_task_id` / `domain_task_state` carry
 * `#[serde(default, skip_serializing_if = "Option::is_none")]` at :66 and :68.
 * All four are **omitted** from the JSON when empty or None -- never written as
 * `null` -- so they are optional, not nullable. Reading `.length` on an absent
 * `turn_rows` is a compile error, and the fix is `?? []` rather than a
 * non-null assertion. That is the point of typing the wire.
 *
 * `tasks` (and every other count) is a plain `u64` at :79 with no serde
 * attribute, so the host always writes it. The old renderer's "unknown task(s)"
 * branch guarded a shape this struct cannot produce; see `src/lib/wire.ts`.
 *
 * `task_id` and `state` are protocol-v1 aliases of `session_id` and
 * `session_state` (:62, :65). They are navigation handles and must never be
 * read as a domain task identity.
 */
export interface TaskView {
  session_id: string;
  session_state: string;
  task_id: string;
  state: string;
  domain_task_id?: string;
  domain_task_state?: string;
  revision: number;
  workspace_id: string;
  mode: string;
  forked_from: string | null;
  archived_at: string | null;
  created_at: string;
  updated_at: string;
  last_sequence: number;
  turns: number;
  tasks: number;
  agents: number;
  nonterminal_turns: number;
  artifacts: number;
  turn_rows?: TurnTreeView[];
  agent_rows?: AgentSummaryView[];
}

/** `contract.rs:174-183` -- the compact `task_list` entry. */
export interface TaskSummaryView {
  session_id: string;
  session_state: string;
  revision: number;
  workspace_id: string;
  archived: boolean;
  last_sequence: number;
  created_at: string;
  updated_at: string;
}

/** `runtime/wind-runtime/src/facade/agents.rs:802-807`. */
export interface RouterProgressView {
  state: string;
  model_id: string;
  provider_id: string | null;
  retry_after_ms: number | null;
  note: string;
}

// ---------------------------------------------------------------------------
// Deliverable
// ---------------------------------------------------------------------------

/** `apps/desktop/src/deliverable.rs:169-175`. */
export interface ToolCallView {
  tool: string;
  operation_id: string | null;
  /** `completed`, `failed`, `blocked` or `unknown`. */
  status: string;
  receipt: string | null;
}

/** `deliverable.rs:181-190`. */
export interface ToolHistoryView {
  available: boolean;
  /** True when `calls` holds individual receipts rather than a summary. */
  detailed: boolean;
  note: string;
  calls: ToolCallView[];
  total_calls: number;
  mutations: number;
  blocked_mutations: number;
  duplicate_calls: number;
  verification_runs: number;
}

/** `deliverable.rs:14-19`. */
export interface PatchFileView {
  path: string;
  /** `added`, `modified` or `removed`. */
  change: string;
  diff: string;
}

/** `deliverable.rs:23-27`. */
export interface PatchView {
  files: PatchFileView[];
  /** True when the host truncated the patch at its byte cap. */
  truncated: boolean;
}

/** `deliverable.rs:111-119`. */
export interface VerificationView {
  /** Raw lifecycle state: `PASSED`, `FAILED`, `INCONCLUSIVE`, ... */
  state: string;
  passed: boolean;
  required_checks: number;
  passed_checks: number;
  failed_checks: number;
  detail: string | null;
}

/** `deliverable.rs:251-261`. */
export interface DeliverableView {
  available: boolean;
  note: string;
  turn_id: string | null;
  /** `COMPLETED`, `FAILED`, `WAITING_APPROVAL`, `CANCELLED` or `UNKNOWN`. */
  state: string;
  failure: string | null;
  verification: VerificationView | null;
  patch: PatchView;
  tool_history: ToolHistoryView;
}

// ---------------------------------------------------------------------------
// Delegation
// ---------------------------------------------------------------------------

/** `apps/desktop/src/delegation.rs:13-19`. */
export interface TaskTreeNode {
  task_id: string;
  parent_id: string | null;
  state: string;
  depth: number;
  optional: boolean;
}

/** `delegation.rs:40-45`. */
export interface ReservationSummary {
  parent_id: string;
  child_id: string;
  reserved_units: number | null;
  usage_unknown: boolean;
}

/** `delegation.rs:49-53`. */
export interface WaitReason {
  task_id: string;
  reason: string;
}

/** `delegation.rs:55-61`. */
export interface DelegationView {
  /** False when the host has not exposed delegation data at all. */
  available: boolean;
  note: string;
  task_tree: TaskTreeNode[];
  reservations: ReservationSummary[];
  wait_reasons: WaitReason[];
}

/** `apps/desktop/src/runs.rs:18-21`. */
export interface EventRecord {
  sequence: number;
  kind: string;
}

/**
 * `apps/desktop/src/runs.rs:25-31`. `available: false` and every counter null
 * is the honest state: the control API has no per-run usage endpoint, so these
 * are never inferred from the event log.
 */
export interface ToolUsageView {
  available: boolean;
  completed: number | null;
  failed: number | null;
  unknown: boolean;
  note: string;
}

// ---------------------------------------------------------------------------
// App-level snapshots
// ---------------------------------------------------------------------------

/** `core/views.rs:39-51`. */
export interface OnboardingSnapshot {
  ready: boolean;
  state: string;
  workspace_root: string | null;
  workspace_valid: boolean;
  budget_usd: number;
  model: string;
  recording_profile: string;
  dependencies: DependencyReport;
  credential: CredentialStatus;
  host: HostStatus;
  note: string;
}

/**
 * `main.rs:44-56`. A `json!` literal, so no derive could have produced it.
 * `workspace_root` and `config_revision` are `Option<String>` and serialise as
 * JSON `null`, not as an absent key.
 */
export interface AppStatus {
  channel: string;
  badge: string;
  version: string;
  build_digest: string;
  pipe: string;
  data_dir: string;
  workspace_root: string | null;
  budget_usd: number;
  model: string;
  recording_profile: string;
  config_revision: string | null;
}

/** `core/views.rs:76-82`. Acceptance is durable identity, not a claimed worker. */
export interface MissionAcceptance {
  session_id: string;
  task_id: string;
  operation_id: string;
  state: string;
  idempotency_key: string;
}

/** `core/views.rs:85-101`. */
export interface OperationView {
  operation_id: string;
  session_id: string;
  turn_id: string;
  state: string;
  effect_state: string;
  cancel_requested: boolean;
  failure: string | null;
  deliverable: DeliverableView | null;
  /** True only while the host reports the operation as queued. */
  waiting: boolean;
  /** True while the operation has not reached a terminal state. */
  active: boolean;
  terminal: boolean;
  note: string;
  router_progress: RouterProgressView | null;
}

/** `core/views.rs:131-151`. */
export interface RunPoll {
  task: TaskView;
  current_step: string | null;
  events: EventRecord[];
  deliverable: DeliverableView | null;
  tool_history: ToolHistoryView;
  tool_usage: ToolUsageView;
  worker_delegation: DelegationView;
  resnapshot_required: boolean;
  resync_cause: ResyncCause | null;
  note: string;
}

/**
 * `core/views.rs:154-170`.
 *
 * `tool_policy` and `grants` are `serde_json::Value` in Rust and stay
 * `unknown` here. They are forwarded control-plane payloads this build does
 * not model; narrowing them would be a guess, and `unknown` makes any guess a
 * compile error instead of a runtime `undefined`.
 */
export interface SettingsSnapshot {
  channel: string;
  badge: string;
  app_version: string;
  build_digest: string;
  workspace_root: string | null;
  budget_usd: number;
  model: string;
  recording_profile: string;
  privacy_mode: PrivacyMode;
  config_revision: string | null;
  host: HostStatus;
  router: RouterStatus;
  tool_policy: unknown;
  grants: unknown;
  note: string;
}

/** `core/views.rs:173-186`. `doctor` and `settings` are `Value` in Rust. */
export interface DiagnosticBundle {
  app_version: string;
  build_digest: string;
  channel: string;
  generated_at: string;
  workspace_root: string | null;
  host: HostStatus;
  dependencies: DependencyReport;
  doctor: unknown;
  settings: unknown;
  host_log_tail: string[];
  redactions: number;
  note: string;
}

/**
 * `main.rs:264-280` -- one `json!` literal producing two disjoint shapes. A
 * `kind` discriminator that Rust does not actually emit, so it is derived here
 * from which branch ran.
 */
export type ControlOutcome =
  | { kind: "task"; state: string; session_state: string }
  | { kind: "emergency_stop"; already_stopped: boolean; revoked_approvals: number };

/** `main.rs:128-130` and `main.rs:333-335` -- the two single-key responses. */
export interface PrivacyModeResponse {
  privacy_mode: PrivacyMode;
}

export interface RecordingProfileResponse {
  recording_profile: string;
}

// ---------------------------------------------------------------------------
// Router tab
// ---------------------------------------------------------------------------

/**
 * `apps/desktop-app/src/core/router.rs` -- one provider card.
 *
 * The card is built from `StaticModelCatalog::builtin()` plus whatever the user
 * saved, so `models` is a real catalog slice and `custom: true` means "added in
 * this app, the catalog declares nothing for it".
 */
export interface RouterProviderView {
  id: string;
  display_name: string;
  /** `openrouter` or `scripted` -- the two `providers.toml` dispatches. */
  protocol: string;
  endpoint: string | null;
  docs_url: string | null;
  /** The default model this provider dispatches. */
  model: string | null;
  models: RouterModelView[];
  priority: number;
  timeout_s: number;
  max_retries: number;
  temperature: number;
  /** A credential for this id is in the OS store. The value is never returned. */
  credential_present: boolean;
  /** The user has saved settings for this provider. */
  configured: boolean;
  custom: boolean;
  note: string;
}

/** `router.rs::RouterModelView`. `context_limit` is `| null` = UNKNOWN. */
export interface RouterModelView {
  model_id: string;
  provider_model_id: string;
  display_name: string;
  context_limit: number | null;
}

/**
 * `router.rs::RouterUsageView` -- the metrics bar.
 *
 * Every counter is `| null` on purpose and the rule is the same as
 * `ToolUsageView` above: `None` means "the host reported UNKNOWN", so a null is
 * rendered as unknown and never as `0`. `available: false` means the host could
 * not be reached, which is different from "there is no usage".
 */
export interface RouterUsageView {
  available: boolean;
  requests: number;
  total_tokens: number | null;
  input_tokens: number | null;
  output_tokens: number | null;
  cache_read_tokens: number | null;
  cost_usd: number | null;
  /** Gateway counter, not durable: it resets when the host restarts. */
  request_errors: number | null;
  ttft_ms_avg: number | null;
  note: string;
}

/**
 * `router.rs::RouterSessionView`.
 *
 * `provider_id` and `model_id` are `| null` because `RouterProgressView` is
 * `#[serde(default)]` upstream and the host omits it unless a router observer
 * is wired. Null means "not reported", not "none was used".
 */
export interface RouterSessionView {
  session_id: string;
  session_state: string;
  created_at: string;
  updated_at: string;
  last_sequence: number;
  provider_id: string | null;
  model_id: string | null;
}

/** `router.rs::RouterSnapshot` -- the whole tab, one command. */
export interface RouterSnapshot {
  providers: RouterProviderView[];
  selected: string | null;
  usage: RouterUsageView;
  sessions: RouterSessionView[];
  /** False when `task_list` could not be read; an empty list is not "no sessions". */
  sessions_available: boolean;
  protocols: string[];
  config_path: string;
  profile_path: string | null;
  router: RouterStatus;
  note: string;
}

/** `router.rs::RouterProbeView`. `latency_ms` is a TCP connect, not an API call. */
export interface RouterProbeView {
  reachable: boolean;
  latency_ms: number | null;
  note: string;
}

/**
 * `router.rs::ProviderSettings` -- the Save Changes payload.
 *
 * Mirrors the Rust struct field for field, including the `skip_serializing_if`
 * options: `protocol`, `endpoint`, `docs_url` and `model` are omitted from the
 * persisted JSON when absent, so they are optional here and not `| null`.
 */
export interface ProviderSettings {
  id: string;
  display_name?: string;
  protocol?: string;
  endpoint?: string;
  docs_url?: string;
  model?: string;
  priority?: number;
  timeout_s?: number;
  max_retries?: number;
  temperature?: number;
}

// ---------------------------------------------------------------------------
// Command surface
// ---------------------------------------------------------------------------

/**
 * Arguments for each command, keyed by command name.
 *
 * The keys here are **camelCase while every payload field in this file is
 * snake_case**, and that asymmetry is the Tauri macro, not a style choice.
 * `#[tauri::command]` renames each parameter to lowerCamelCase for the JS side
 * (`tauri-macros` `command/wrapper.rs:52` defaults `argument_case` to
 * `ArgumentCase::Camel`, and `:507` applies `to_lower_camel_case`). So a Rust
 * `task_id: String` is addressed as `{ taskId }` from the renderer, and sending
 * `{ task_id }` fails at runtime with a missing-argument error rather than a
 * type error. Responses go the other way: serde keeps the `snake_case` field
 * name on the way out, so the interfaces above really do use `task_id`.
 *
 * The old renderer already relied on this -- `ui/app.js:47` sent `budgetUsd`
 * and `ui/commands.js:102` sent `taskId` against the same Rust signatures.
 */
export interface CommandArgs {
  app_status: undefined;
  onboarding: undefined;
  set_workspace: { path: string };
  set_budget: { budgetUsd: number };
  set_model: { model: string };
  set_recording_profile: { profile: string };
  start_host: undefined;
  stop_host: undefined;
  save_credential: { secret: string };
  delete_credential: undefined;
  set_privacy_mode: { privacyMode: PrivacyMode };
  write_provider_profile: { force?: boolean };
  probe_dependencies: undefined;
  list_tasks: undefined;
  get_task: { taskId: string };
  complete_task: { taskId: string };
  accept_mission: {
    goal: string;
    constraints?: string[];
    acceptanceCriteria?: string[];
    verifyCommand?: string | null;
    verifyArgs?: string[];
  };
  poll_operation: { operationId: string };
  cancel_operation: { operationId: string };
  cancel_execution: { operationId: string };
  operation_for_task: { taskId: string };
  open_run: { taskId: string };
  poll_run: { taskId: string };
  run_snapshot: { taskId: string };
  apply_control: { taskId: string; control: TaskControlName };
  emergency_stop: undefined;
  integration_status: undefined;
  grants: undefined;
  decide_grant: { query: DecideGrantQuery };
  settings_snapshot: undefined;
  diagnostic_export: undefined;
  router_snapshot: undefined;
  router_save_provider: { settings: ProviderSettings };
  router_remove_provider: { provider: string };
  /**
   * `taskId` is the canonical session id, not the domain task id -- the same
   * alias `apply_control` and `poll_run` take (`lib/desktop.tsx:11-14`).
   * Omit it to read every session, which is what the control method does when
   * the payload key is absent (`control/usage.rs:36-42`).
   */
  router_usage: { taskId?: string };
  router_select_provider: { provider: string };
  router_probe: { endpoint: string };
  router_save_credential: { provider: string; secret: string };
  router_delete_credential: { provider: string };

  // -- V1 surface -----------------------------------------------------------
  // Convention: every request payload rides in one `query` argument, and the
  // Rust side declares `query: Option<Query>` with a
  // `#[serde(rename_all = "camelCase")]` struct. Keeping one argument means a
  // backend branch never changes the argument key, only the struct.
  agent_sessions_list: undefined;
  agent_session_create: { query: CreateSessionRequest };
  agent_session_get: { query: AgentSessionGetQuery };
  agent_session_delete: { query: SessionIdQuery };
  agent_messages_list: { query: AgentMessagesQuery };
  agent_message_send: { query: SendMessageRequest };
  agent_turn_cancel: { query: CancelTurnQuery };
  agent_subagents_list: { query: SessionIdQuery };
  agent_subagent_get: { query: SubAgentQuery };
  agent_todos_list: { query: SessionIdQuery };
  agent_tools_list: { query: SessionIdQuery };
  agent_logs_list: { query: LogsQuery };
  agent_usage_get: { query: SessionIdQuery };
  agent_events_poll: { query: AgentEventsPollQuery };
  assets_list: { query?: AssetsQuery };
  assets_get: { query: AssetByIdQuery };
  assets_import: { query: AssetImportRequest };
  assets_update: { query: AssetUpdateRequest };
  assets_delete: { query: AssetByIdQuery };
  assets_usage_get: { query: AssetByIdQuery };
  assets_versions_list: { query: AssetByIdQuery };
  film_projects_list: undefined;
  film_project_create: { query: CreateFilmRequest };
  film_project_get: { query: FilmIdQuery };
  film_pipeline_get: { query: FilmIdQuery };
  film_pipeline_update: { query: PipelineUpdateQuery };
  film_stage_get: { query: StageQuery };
  film_story_get: { query: FilmIdQuery };
  film_story_save: { query: StorySaveQuery };
  film_script_get: { query: FilmIdQuery };
  film_script_save: { query: ScriptSaveQuery };
  film_storyboard_list: { query: FilmIdQuery };
  film_characters_list: { query: FilmIdQuery };
  film_scenes_list: { query: FilmIdQuery };
  film_shots_list: { query: ShotsQuery };
  film_shooting_get: { query: FilmIdQuery };
  film_shooting_render: { query: RenderShotQuery };
  film_edit_get: { query: FilmIdQuery };
  film_edit_submit: { query: FilmIdQuery };
  film_review_get: { query: FilmIdQuery };
  film_artifacts_list: { query: ArtifactsQuery };
  film_artifact_attach: { query: FilmArtifactAttachQuery };
  recording_start: { query: RecordingStartQuery };
  recording_pause: { query: RecordingIdQuery };
  recording_resume: { query: RecordingIdQuery };
  recording_stop: { query: RecordingIdQuery };
  recording_status: { query: RecordingIdQuery };
  recording_export: { query: RecordingExportQuery };
  projects_outputs_list: undefined;
  projects_output_get: { query: OutputByIdQuery };
  projects_open_folder: { query: OutputByIdQuery };
  projects_export: { query: ExportRequest };
  router_dashboard_get: { query?: DashboardQuery };
  router_providers_list: undefined;
  router_provider_get: { query: ProviderByIdQuery };
  router_models_list: { query?: ProviderFilterQuery };
  router_credentials_list: { query?: ProviderFilterQuery };
  router_requests_list: { query?: RequestQuery };
  router_request_get: { query: RequestByIdQuery };
  router_health_get: undefined;
  router_provider_save: { query: ProviderSaveRequest };
  router_provider_remove: { query: ProviderByIdQuery };
  router_provider_select: { query: ProviderByIdQuery };
  router_provider_probe: { query: ProviderByIdQuery };
  router_credential_save: { query: CredentialSaveRequest };
  router_credential_delete: { query: CredentialByIdQuery };
  decision_status_get: undefined;
  decision_records_list: { query?: DecisionRecordsQuery };
  decision_logs_list: { query?: DecisionLogsQuery };
  decision_metrics_get: undefined;
  decision_runtime_get: undefined;
  decision_runtime_load: { query?: RuntimeLoadQuery };
  decision_runtime_unload: undefined;
  decision_benchmarks_list: undefined;
  settings_catalog_get: undefined;
  settings_value_set: { query: SetSettingRequest };
  settings_reset_section: { query: ResetSectionRequest };
  settings_storage_get: undefined;
  settings_updates_get: undefined;
  settings_about_get: undefined;
}

/**
 * Return type of each command, keyed by command name.
 *
 * The four `set_*` commands that mutate onboarding state all return the fresh
 * `OnboardingSnapshot` (`main.rs:72, 80, 88`), so a caller never has to
 * re-issue `onboarding` after a write.
 */
export interface CommandMap {
  app_status: AppStatus;
  onboarding: OnboardingSnapshot;
  set_workspace: OnboardingSnapshot;
  set_budget: OnboardingSnapshot;
  set_model: OnboardingSnapshot;
  set_recording_profile: RecordingProfileResponse;
  start_host: HostStatus;
  stop_host: boolean;
  save_credential: CredentialStatus;
  delete_credential: CredentialStatus;
  set_privacy_mode: PrivacyModeResponse;
  write_provider_profile: string;
  probe_dependencies: DependencyReport;
  list_tasks: TaskSummaryView[];
  get_task: TaskView;
  complete_task: TaskView;
  accept_mission: MissionAcceptance;
  poll_operation: OperationView;
  cancel_operation: OperationView;
  cancel_execution: OperationView;
  operation_for_task: string | null;
  open_run: RunPoll;
  poll_run: RunPoll;
  run_snapshot: RunPoll;
  apply_control: ControlOutcome;
  emergency_stop: ControlOutcome;
  integration_status: IntegrationsView;
  grants: GrantsView;
  decide_grant: { decided: boolean };
  settings_snapshot: SettingsSnapshot;
  diagnostic_export: DiagnosticBundle;
  router_snapshot: RouterSnapshot;
  router_usage: RouterUsageView;
  router_save_provider: RouterSnapshot;
  router_remove_provider: RouterSnapshot;
  router_select_provider: RouterSnapshot;
  router_probe: RouterProbeView;
  router_save_credential: CredentialStatus;
  router_delete_credential: CredentialStatus;

  // -- V1 surface -----------------------------------------------------------
  agent_sessions_list: AgentSessionSummary[];
  agent_session_create: AgentSessionDetail;
  agent_session_get: AgentSessionDetail;
  agent_session_delete: { deleted: boolean };
  agent_messages_list: AgentMessagePage;
  agent_message_send: { turnId: string };
  agent_turn_cancel: { cancelled: boolean };
  agent_subagents_list: SubAgentNode[];
  agent_subagent_get: SubAgentDetail;
  agent_todos_list: TodoItem[];
  agent_tools_list: ToolInvocation[];
  agent_logs_list: LogEntry[];
  agent_usage_get: AgentUsage;
  agent_events_poll: DesktopEvent[];
  assets_list: AssetSummary[];
  assets_get: AssetDetail;
  assets_import: AssetDetail;
  assets_update: AssetDetail;
  assets_delete: { deleted: boolean };
  assets_usage_get: AssetUsage[];
  assets_versions_list: AssetVersion[];
  film_projects_list: FilmProjectSummary[];
  film_project_create: FilmProject;
  film_project_get: FilmProject;
  film_pipeline_get: PipelineStage[];
  film_pipeline_update: PipelineStage[];
  film_stage_get: StageDetail;
  film_story_get: StoryDoc;
  film_story_save: StoryDoc;
  film_script_get: ScriptDoc;
  film_script_save: ScriptDoc;
  film_storyboard_list: StoryboardPanel[];
  film_characters_list: Character[];
  film_scenes_list: Scene[];
  film_shots_list: Shot[];
  film_shooting_get: ShootingView;
  film_shooting_render: ShootingView;
  film_edit_get: EditView;
  film_edit_submit: EditView;
  film_review_get: ReviewView;
  film_artifacts_list: StageArtifact[];
  film_artifact_attach: StageArtifact[];
  recording_start: RecordingControlView;
  recording_pause: RecordingControlView;
  recording_resume: RecordingControlView;
  recording_stop: RecordingControlView;
  recording_status: RecordingControlView;
  recording_export: RecordingControlView;
  projects_outputs_list: ProjectOutput[];
  projects_output_get: ProjectOutputDetail;
  projects_open_folder: { opened: boolean };
  projects_export: ExportJob;
  router_dashboard_get: RouterDashboard;
  router_providers_list: ProviderSummary[];
  router_provider_get: ProviderDetail;
  router_models_list: ProviderModel[];
  router_credentials_list: CredentialSummary[];
  router_requests_list: RouterRequestSummary[];
  router_request_get: RouterRequestDetail;
  router_health_get: RouterHealth;
  router_provider_save: ProviderDetail;
  router_provider_remove: { removed: boolean };
  router_provider_select: { selected: boolean };
  router_provider_probe: ProviderHealthEntry;
  router_credential_save: CredentialSummary;
  router_credential_delete: { deleted: boolean };
  decision_status_get: LocalModelStatus;
  decision_records_list: DecisionRecord[];
  decision_logs_list: DecisionLogEntry[];
  decision_metrics_get: DecisionMetrics;
  decision_runtime_get: LocalRuntimeInfo;
  decision_runtime_load: LocalRuntimeInfo;
  decision_runtime_unload: LocalRuntimeInfo;
  decision_benchmarks_list: BenchmarkRun[];
  settings_catalog_get: SettingsCatalog;
  settings_value_set: SettingsCatalog;
  settings_reset_section: SettingsCatalog;
  settings_storage_get: StorageReport;
  settings_updates_get: UpdateStatus;
  settings_about_get: AboutInfo;
}

export type CommandName = keyof CommandMap;
