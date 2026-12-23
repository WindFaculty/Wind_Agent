//! Host settings, split into named sections so a screen reads and saves only what it shows.

use windagent_api_macros::dto;

use crate::ns::code::{LspArtifact, LspLanguage};
use crate::ns::model::DecisionBackendRef;
use crate::ns::session::{Execution, Permission};
use crate::ns::usage::{BudgetPeriod, BudgetScope};
use crate::ns::vm::VmSettings;
use crate::value::{BudgetId, Empty, ModelRef, ProviderId, SafeU64, Watermark, WorkspaceId};

crate::methods! {
    group A;
    /// Reads every settings section together with the settings revision.
    query "setting.get" SettingGet(Empty) -> SettingGetResult, v3 ["settings/get"];
    /// Replaces the sections present in the patch; fails with `conflict` when `expected_revision` is stale.
    command "setting.update" SettingUpdate(SettingUpdateParams) -> Setting, v3 ["settings/update"];
}

crate::topics! {
    /// The settings after a change.
    single "setting" SettingTopic => SettingEvent;
}

#[dto]
pub struct Setting {
    pub revision: SafeU64,
    pub agent: AgentSetting,
    pub safety: SafetySetting,
    pub web_search: WebSearchSetting,
    pub browser: BrowserSetting,
    pub sandbox: SandboxSetting,
    pub budget: BudgetSetting,
    pub routing: RoutingSetting,
    pub git_ai: GitAiSetting,
    pub memory: MemorySetting,
    pub lsp: LspSetting,
    pub checkpoint: CheckpointSetting,
    pub code_graph: CodeGraphSetting,
    pub context: ContextSetting,
    pub background: BackgroundSetting,
    pub notification: NotificationSetting,
    pub voice: VoiceSetting,
    pub tray: TraySetting,
    pub orchestration: OrchestrationSetting,
    pub trigger: TriggerSetting,
    pub insight: InsightSetting,
    pub vm: VmSettings,
    pub shared_vm: SharedVmSetting,
    pub external_agents: ExternalAgentsSetting,
    pub acp_agents: AcpAgentsSetting,
}

#[dto]
pub struct SettingGetResult {
    pub setting: Setting,
    /// Position in topic `setting`.
    pub watermark: Watermark,
}

#[dto(tag = "type", content = "data")]
pub enum SettingEvent {
    #[serde(rename = "setting.updated")]
    Updated(Setting),
}

/// Sections to replace; sections left out keep their current value.
#[dto]
pub struct SettingUpdateParams {
    /// Current revision; omitted to save without checking.
    pub expected_revision: Option<SafeU64>,
    pub agent: Option<AgentSetting>,
    pub safety: Option<SafetySetting>,
    pub web_search: Option<WebSearchSetting>,
    pub browser: Option<BrowserSetting>,
    pub sandbox: Option<SandboxSetting>,
    pub budget: Option<BudgetSetting>,
    pub routing: Option<RoutingSetting>,
    pub git_ai: Option<GitAiSetting>,
    pub memory: Option<MemorySetting>,
    pub lsp: Option<LspSetting>,
    pub checkpoint: Option<CheckpointSetting>,
    pub code_graph: Option<CodeGraphSetting>,
    pub context: Option<ContextSetting>,
    pub background: Option<BackgroundSetting>,
    pub notification: Option<NotificationSetting>,
    pub voice: Option<VoiceSetting>,
    pub tray: Option<TraySetting>,
    pub orchestration: Option<OrchestrationSetting>,
    pub trigger: Option<TriggerSetting>,
    pub insight: Option<InsightSetting>,
    pub vm: Option<VmSettings>,
    pub shared_vm: Option<SharedVmSetting>,
    pub external_agents: Option<ExternalAgentsSetting>,
    pub acp_agents: Option<AcpAgentsSetting>,
}

#[dto]
pub struct AgentSetting {
    /// Where new sessions run.
    pub default_execution: Execution,
    /// How much the agent may do on the host without asking; used for new sessions.
    pub permission: Permission,
    /// Model for new sessions; the host picks one when omitted.
    pub default_model: Option<ModelRef>,
    /// Model that summarises long history; the default model is used when omitted.
    pub summary_model: Option<ModelRef>,
    /// Most steps one turn may take.
    pub max_steps: u32,
    pub command_timeout_ms: SafeU64,
    /// Glob patterns over workspace paths the agent may not touch.
    pub deny_path_globs: Vec<String>,
    /// Case-insensitive command prefixes the agent may not run.
    pub deny_command_prefixes: Vec<String>,
    /// Command that checks a worktree before the agent uses it.
    pub worktree_check_command: Option<String>,
}

#[dto]
pub enum SafetyBackend {
    Local,
    Api,
    LocalThenApi,
}

#[dto]
pub enum SafetyJudgeMode {
    Decision,
    Chat,
}

#[dto]
pub struct SafetySetting {
    pub enabled: bool,
    pub backend: SafetyBackend,
    /// Local model name, such as `nimble:9b-q4_K_M`.
    pub model: String,
    pub mode: SafetyJudgeMode,
    /// Probability above which a call is blocked, 0 to 1.
    pub block_threshold: f64,
    pub deadline_ms: SafeU64,
    pub load_timeout_ms: SafeU64,
    pub max_consecutive_blocks: u32,
    /// Model for the `api` backend; the API backend fails closed when omitted.
    pub api_model: Option<ModelRef>,
    pub api_deadline_ms: SafeU64,
}

#[dto]
pub enum SearchBackend {
    GeminiGrounding,
    Exa,
    Browser,
}

#[dto]
pub struct WebSearchSetting {
    /// Backends tried in order.
    pub backends: Vec<SearchBackend>,
    pub max_results: u32,
}

#[dto]
pub struct BrowserSetting {
    pub enabled: bool,
    /// Backend that decides browser steps; the host default when omitted.
    pub driver_decision: Option<DecisionBackendRef>,
    pub max_steps: u32,
}

#[dto]
pub enum SandboxMode {
    Restricted,
    JobOnly,
}

#[dto]
pub struct SandboxSetting {
    pub mode: SandboxMode,
}

#[dto]
pub struct Budget {
    pub budget_id: BudgetId,
    pub scope: BudgetScope,
    pub provider_id: Option<ProviderId>,
    /// Company tier id for department, project, employee and task scopes.
    pub scope_id: Option<String>,
    pub period: BudgetPeriod,
    /// Decimal string in US dollars.
    pub limit_usd: String,
}

#[dto]
pub struct BudgetSetting {
    /// No budget applies when empty.
    pub items: Vec<Budget>,
}

#[dto]
pub struct BreakerSetting {
    pub failures: u32,
    pub window_ms: SafeU64,
    pub cooldown_ms: SafeU64,
}

/// Omitted fields keep the gateway defaults.
#[dto]
#[derive(Default)]
pub struct GatewayPolicySetting {
    pub auth_quarantine_cooldown_ms: Option<SafeU64>,
    pub quota_quarantine_cooldown_ms: Option<SafeU64>,
    pub max_derived_candidates: Option<u32>,
    pub all_blocked_wait_ms: Option<SafeU64>,
    pub adaptive_pacing: Option<bool>,
    pub pacing_interval_ms: Option<SafeU64>,
    pub max_inflight_per_provider: Option<u32>,
    pub quality_guard: Option<bool>,
}

#[dto]
pub struct RoutingSetting {
    /// Prefer free or local models when choosing among equals.
    pub free_first: bool,
    /// Models tried in order when the chosen model fails.
    pub fallback_chain: Vec<ModelRef>,
    pub breaker: BreakerSetting,
    pub policy: Option<GatewayPolicySetting>,
}

#[dto]
pub struct GitAiSetting {
    pub enabled: bool,
    /// Model for commit and pull request drafts; a free or local model is picked when omitted.
    pub model_ref: Option<ModelRef>,
    /// Prompt template with placeholders `{basePrompt}`, `{branch}`, `{stagedFiles}`, `{stagedPatch}` and `{linkedIssue}`.
    pub commit_message_template: String,
    /// Prompt template with placeholders such as `{baseBranch}`, `{currentTitle}`, `{currentBody}`, `{commitSummary}`, `{changedFiles}` and `{patch}`.
    pub pull_request_template: String,
}

#[dto]
pub struct MemoryUpkeepSetting {
    pub enabled: bool,
    /// Cron expression, such as `0 3 * * *`.
    pub schedule: String,
    pub timezone: Option<String>,
    pub model_ref: Option<ModelRef>,
    pub only_when_changed: bool,
    /// Largest share of memory content upkeep may remove, 0 to 100.
    pub max_loss_percent: u32,
}

#[dto]
pub struct MemorySetting {
    pub enabled: bool,
    pub model_ref: Option<ModelRef>,
    pub fallback_model_ref: Option<ModelRef>,
    /// Idle time before memory is written.
    pub idle_after_ms: SafeU64,
    pub upkeep: MemoryUpkeepSetting,
}

#[dto]
pub struct LspInstalled {
    pub language: LspLanguage,
    pub path: String,
    pub version: String,
    pub artifacts: Vec<LspArtifact>,
}

#[dto]
pub struct LspSetting {
    pub enabled: bool,
    pub attach_diagnostics: bool,
    /// Idle time before a language server is stopped.
    pub idle_stop_ms: SafeU64,
    pub max_servers: u32,
    /// Servers installed by `code.lsp.install`; the host keeps this list up to date.
    pub installed: Vec<LspInstalled>,
}

#[dto]
pub struct CheckpointSetting {
    pub enabled: bool,
    pub keep_turns: u32,
    pub keep_rescues: u32,
    /// Largest untracked file captured, in bytes.
    pub max_untracked_bytes: SafeU64,
}

#[dto]
pub struct CodeGraphSetting {
    /// Give the agent the code graph tool.
    pub agent_tool: bool,
}

#[dto]
pub enum ContextProfile {
    /// Follow the session mode: autonomous mode gets the autonomous profile.
    Auto,
    Interactive,
    Autonomous,
}

/// Omitted thresholds keep the defaults of the resolved profile.
#[dto]
pub struct ContextSetting {
    pub profile: ContextProfile,
    pub prepare: Option<SafeU64>,
    pub compact: Option<SafeU64>,
    pub hard: Option<SafeU64>,
    pub keep_recent_results: Option<u32>,
    pub mask_tranche_bytes: Option<SafeU64>,
    pub repo_map_tokens: Option<u32>,
    pub tail_verbatim_tokens: Option<u32>,
    pub system_budget_bytes: Option<SafeU64>,
}

#[dto]
pub struct BackgroundSetting {
    pub enabled: bool,
    pub max_parallel_runs: u32,
    pub per_run_max_turns: u32,
    pub per_run_max_tokens: SafeU64,
    pub per_run_timeout_ms: SafeU64,
}

#[dto]
pub struct NotificationSetting {
    /// Notify when something waits for the user's decision.
    pub needs_decision: bool,
    /// Notify when a session or run fails.
    pub failed: bool,
    /// Notify when a long run finishes.
    pub done: bool,
}

#[dto]
pub struct VoiceSetting {
    /// Voice used to read answers aloud, such as `Kore`.
    pub voice: String,
    /// `true` to read agent answers aloud.
    pub read_aloud: bool,
}

#[dto]
pub struct TraySetting {
    pub close_to_tray: bool,
    pub autostart: bool,
}

#[dto]
pub struct OrchestrationSetting {
    pub enabled: bool,
    pub circuit_breaker_failures: u32,
    pub max_depth: u32,
    pub max_parallel_workers: u32,
    /// Free disk space in GiB needed before a worker starts; 0 turns the check off.
    pub min_free_disk_gb: u32,
    /// Let the coordinator approve permissions for workers.
    pub coordinator_can_approve: bool,
    /// Let workers use desktop control tools.
    pub worker_desktop: bool,
    /// Let workers run as external agents such as `codex`, `claude_code` or ACP agents.
    pub external_workers_enabled: bool,
}

/// Global trigger controls; trigger definitions live in `trigger.*`.
#[dto]
pub struct TriggerSetting {
    /// `false` stops every trigger; schedules and background runs are not affected.
    pub enabled: bool,
    /// Loopback address the local webhook listens on: `127.0.0.1` or `::1`.
    pub webhook_bind: String,
    /// Webhook listener port; 0 turns the listener off.
    pub webhook_port: u32,
    /// Accepted webhook deliveries per trigger per minute.
    pub webhook_rate_limit_per_min: u32,
    /// Poll interval in seconds for triggers that leave their own interval 0.
    pub default_poll_interval_secs: u32,
}

#[dto]
pub struct InsightSetting {
    pub enabled: bool,
    /// Cron expression.
    pub schedule: String,
    pub timezone: Option<String>,
    pub model_ref: Option<ModelRef>,
    pub workspace_id: Option<WorkspaceId>,
    pub max_items: u32,
}

#[dto]
pub struct SharedVmSetting {
    pub processors: u32,
    /// Boot memory in MiB.
    pub memory_mib: SafeU64,
    /// Fixed disk file size in GiB.
    pub disk_gib: u32,
    pub vm_name: Option<String>,
    /// Run `execution=vm` sessions in the shared VM with the guest runtime.
    pub shared_sessions: bool,
    pub autoscale_cpu: bool,
    pub autoscale_memory: bool,
    pub max_vcpu: Option<u32>,
    pub max_memory_mib: Option<SafeU64>,
}

#[dto]
pub struct ExternalAgentConfig {
    /// External agent name, such as `codex` or `claude_code`.
    pub agent: String,
    pub enabled: bool,
    pub model_ref: Option<ModelRef>,
}

#[dto]
pub struct ExternalAgentsSetting {
    pub items: Vec<ExternalAgentConfig>,
}

#[dto]
pub enum AcpInstallMethod {
    Binary,
    Npx,
    Uvx,
}

#[dto]
pub enum AcpSource {
    Preset,
    Registry,
    User,
}

#[dto]
pub struct AcpEnvVar {
    pub name: String,
    pub value: Option<String>,
    /// Credential Manager reference for secret-shaped names; exactly one of `value` and `credential` is set.
    pub credential: Option<String>,
}

#[dto]
pub struct AcpDeclarationPin {
    pub resolved_command: String,
    pub args: Vec<String>,
    pub package_version: Option<String>,
    pub hash: String,
}

#[dto]
pub struct AcpAgentConfig {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub id: Option<String>,
    pub env: Vec<AcpEnvVar>,
    pub install_method: Option<AcpInstallMethod>,
    pub source: AcpSource,
    /// Resolved executable path set by the host.
    pub resolved_command: Option<String>,
    /// Integrity pin set by the host when the agent is declared.
    pub declaration_pin: Option<AcpDeclarationPin>,
}

#[dto]
pub struct AcpAgentsSetting {
    pub items: Vec<AcpAgentConfig>,
}
