//! Settings group: host-owned application configuration.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::v3::agent_vm::AgentVmSettings;
use crate::v3::budgets::{BudgetPeriod, BudgetScope};
use crate::v3::common::*;
use crate::v3::hooks::HookDecl;
use crate::v3::lsp::{LspArtifact, LspLanguage};
use crate::v3::mcp::McpServerConfig;
use crate::v3::session::SessionMode;
use crate::v3::skills::SkillSource;

pub const SETTINGS_GET: &str = "settings/get";
pub const SETTINGS_UPDATE: &str = "settings/update";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExternalAgentSetting {
    pub agent: String,
    pub enabled: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub model: Option<ModelRef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AcpInstallMethod {
    Binary,
    Npx,
    Uvx,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AcpAgentSource {
    Preset,
    Registry,
    #[default]
    User,
}

/// One explicit environment entry for an ACP agent (DES-G5-310).
/// Exactly one of `value` (plain) or `credential` (Credential Manager
/// reference, for secret-shaped names per SEC-G5-106) is set; plain secret
/// values are rejected by settings validation in the owning phase.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AcpEnvVar {
    pub name: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub value: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub credential: Option<String>,
}

/// Integrity pin recorded when the user declares delegation to an agent
/// (DES-G5-310, SEC-G5-106).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AcpDeclarationPin {
    pub resolved_command: String,
    pub args: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub package_version: Option<String>,
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AcpAgentConfig {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    /// Stable registry/preset/user id; absent in pre-M3b configs.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub id: Option<String>,
    #[serde(default)]
    pub env: Vec<AcpEnvVar>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub install_method: Option<AcpInstallMethod>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub resolved_command: Option<String>,
    #[serde(default)]
    pub source: AcpAgentSource,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub declaration_pin: Option<AcpDeclarationPin>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelRateLimitConfig {
    pub provider_id: ProviderId,
    pub model_id: ModelId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub rpm: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub tpm: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub rpd: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub tpd: Option<SafeU64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Budget {
    pub id: String,
    pub scope: BudgetScope,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub provider_id: Option<ProviderId>,
    /// Company tier id targeted by Department/Project/Employee/Task scopes.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub scope_id: Option<String>,
    pub period: BudgetPeriod,
    /// Decimal string, USD.
    pub limit_usd: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BreakerSettings {
    pub failures: SafeU64,
    pub window_s: SafeU64,
    pub cooldown_s: SafeU64,
}

/// Cấu hình policy gateway (định tuyến, cách ly, pacing). Mọi trường vắng mặt
/// giữ giá trị mặc định của `windagent_gateway::GatewayPolicy`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GatewayPolicySettings {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub auth_quarantine_cooldown_s: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub quota_quarantine_cooldown_s: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub max_derived_candidates: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub all_blocked_wait_ms: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub adaptive_pacing: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub pacing_interval_ms: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub max_inflight_per_provider: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub quality_guard: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoutingSettings {
    pub free_first: bool,
    pub fallback_chain: Vec<ModelRef>,
    pub breaker: BreakerSettings,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub policy: Option<GatewayPolicySettings>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DecisionBackend {
    Ollama,
    Openrouter,
    Gemini,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DecisionBackendRef {
    pub backend: DecisionBackend,
    pub model: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelTiers {
    pub light: Vec<ModelRef>,
    pub standard: Vec<ModelRef>,
    pub strong: Vec<ModelRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AutoModelSettings {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub classifier: Option<DecisionBackendRef>,
    pub deadline_ms: SafeU64,
    pub tiers: ModelTiers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SearchBackend {
    GeminiGrounding,
    Exa,
    Browser,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WebSearchSettings {
    pub backends: Vec<SearchBackend>,
    pub max_results: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserSettings {
    pub enabled: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub driver_decision: Option<DecisionBackendRef>,
    pub max_steps: SafeU64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SandboxMode {
    Restricted,
    JobOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SandboxSettings {
    pub mode: SandboxMode,
}

const fn default_true() -> bool {
    true
}

const fn default_zero_u64() -> SafeU64 {
    SafeU64::new(0)
}

const fn default_memory_idle_after_s() -> SafeU64 {
    SafeU64::new(60)
}

const fn default_lsp_idle_stop_s() -> SafeU64 {
    SafeU64::new(300)
}

const fn default_lsp_max_servers() -> SafeU64 {
    SafeU64::new(2)
}

const fn default_checkpoint_keep_turns() -> SafeU64 {
    SafeU64::new(50)
}

const fn default_checkpoint_keep_rescues() -> SafeU64 {
    SafeU64::new(20)
}

const fn default_checkpoint_max_untracked_bytes() -> SafeU64 {
    SafeU64::new(2 * 1024 * 1024)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillStateEntry {
    pub name: String,
    pub source: SkillSource,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub workspace_id: Option<WorkspaceId>,
    pub enabled: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillsSettings {
    #[serde(default)]
    pub states: Vec<SkillStateEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApprovedHook {
    pub hook_id: String,
    pub hash: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HooksSettings {
    #[serde(default)]
    pub profile_hooks: Vec<HookDecl>,
    #[serde(default)]
    pub approved: Vec<ApprovedHook>,
    #[serde(default)]
    pub disabled: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MemorySettings {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub model: Option<ModelRef>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub fallback_model: Option<ModelRef>,
    #[serde(default = "default_memory_idle_after_s")]
    pub idle_after_s: SafeU64,
    /// PH21 nightly memory upkeep (opt-in, default off).
    #[serde(default)]
    pub upkeep: MemoryUpkeepSettings,
}

fn default_memory_upkeep_schedule() -> String {
    "0 3 * * *".to_string()
}

fn default_memory_upkeep_max_loss_percent() -> SafeU64 {
    SafeU64::new(25)
}

/// PH21 nightly memory upkeep settings. Disabled by default: it never spends
/// model calls or edits memory until the owner opts in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MemoryUpkeepSettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_memory_upkeep_schedule")]
    pub schedule: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub timezone: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub model: Option<ModelRef>,
    #[serde(default = "default_true")]
    pub only_when_changed: bool,
    #[serde(default = "default_memory_upkeep_max_loss_percent")]
    pub max_loss_percent: SafeU64,
}

impl Default for MemoryUpkeepSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            schedule: default_memory_upkeep_schedule(),
            timezone: None,
            model: None,
            only_when_changed: true,
            max_loss_percent: default_memory_upkeep_max_loss_percent(),
        }
    }
}

impl Default for MemorySettings {
    fn default() -> Self {
        Self {
            enabled: true,
            model: None,
            fallback_model: None,
            idle_after_s: default_memory_idle_after_s(),
            upkeep: MemoryUpkeepSettings::default(),
        }
    }
}

/// PH21 read-only Look around settings (host-global job).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LookAroundSettings {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_look_around_schedule")]
    pub schedule: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub timezone: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub model: Option<ModelRef>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub workspace_id: Option<WorkspaceId>,
    #[serde(default = "default_look_around_max_items")]
    pub max_items: SafeU64,
}

fn default_look_around_schedule() -> String {
    "0 8-20/4 * * 1-5".to_string()
}

fn default_look_around_max_items() -> SafeU64 {
    SafeU64::new(10)
}

impl Default for LookAroundSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            schedule: default_look_around_schedule(),
            timezone: None,
            model: None,
            workspace_id: None,
            max_items: default_look_around_max_items(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LspInstalledEntry {
    pub language: LspLanguage,
    pub path: String,
    pub version: String,
    #[serde(default)]
    pub artifacts: Vec<LspArtifact>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LspSettings {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub attach_diagnostics: bool,
    #[serde(default = "default_lsp_idle_stop_s")]
    pub idle_stop_s: SafeU64,
    #[serde(default = "default_lsp_max_servers")]
    pub max_servers: SafeU64,
    #[serde(default)]
    pub installed: Vec<LspInstalledEntry>,
}

impl Default for LspSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            attach_diagnostics: true,
            idle_stop_s: default_lsp_idle_stop_s(),
            max_servers: default_lsp_max_servers(),
            installed: Vec::new(),
        }
    }
}

/// Code graph of the workspace (DOC-AUTO-006).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CodeGraphSettings {
    /// Gives the Agent the `code_graph` tool. On unless switched off.
    #[serde(default = "default_true")]
    pub agent_tool: bool,
}

impl Default for CodeGraphSettings {
    fn default() -> Self {
        Self { agent_tool: true }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CheckpointSettings {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_checkpoint_keep_turns")]
    pub keep_turns: SafeU64,
    #[serde(default = "default_checkpoint_keep_rescues")]
    pub keep_rescues: SafeU64,
    #[serde(default = "default_checkpoint_max_untracked_bytes")]
    pub max_untracked_bytes: SafeU64,
}

impl Default for CheckpointSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            keep_turns: default_checkpoint_keep_turns(),
            keep_rescues: default_checkpoint_keep_rescues(),
            max_untracked_bytes: default_checkpoint_max_untracked_bytes(),
        }
    }
}

/// Monotonic claim lease for a background run attempt (DES-G5-304/316).
/// A code constant, not a setting: H1 reads it from here.
pub const BACKGROUND_LEASE_SECONDS: SafeU64 = SafeU64::new(90);
/// Lease heartbeat period; must stay below [`BACKGROUND_LEASE_SECONDS`].
pub const BACKGROUND_HEARTBEAT_SECONDS: SafeU64 = SafeU64::new(30);

const fn default_background_max_parallel_runs() -> SafeU64 {
    SafeU64::new(6)
}

const fn default_per_run_max_turns() -> SafeU64 {
    SafeU64::new(60)
}

const fn default_per_run_max_tokens() -> SafeU64 {
    SafeU64::new(2_000_000)
}

const fn default_per_run_timeout_secs() -> SafeU64 {
    SafeU64::new(1800)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BackgroundSettings {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_background_max_parallel_runs")]
    pub max_parallel_runs: SafeU64,
    #[serde(default = "default_per_run_max_turns")]
    pub per_run_max_turns: SafeU64,
    #[serde(default = "default_per_run_max_tokens")]
    pub per_run_max_tokens: SafeU64,
    #[serde(default = "default_per_run_timeout_secs")]
    pub per_run_timeout_secs: SafeU64,
}

impl Default for BackgroundSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            max_parallel_runs: default_background_max_parallel_runs(),
            per_run_max_turns: default_per_run_max_turns(),
            per_run_max_tokens: default_per_run_max_tokens(),
            per_run_timeout_secs: default_per_run_timeout_secs(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TraySettings {
    #[serde(default = "default_true")]
    pub close_to_tray: bool,
    #[serde(default)]
    pub autostart: bool,
    #[serde(default = "default_true")]
    pub notify_needs_approval: bool,
    #[serde(default = "default_true")]
    pub notify_failed: bool,
    #[serde(default = "default_true")]
    pub notify_done: bool,
}

impl Default for TraySettings {
    fn default() -> Self {
        Self {
            close_to_tray: true,
            autostart: false,
            notify_needs_approval: true,
            notify_failed: true,
            notify_done: true,
        }
    }
}

fn default_voice_name() -> String {
    super::assistant::DEFAULT_ASSISTANT_VOICE.to_string()
}

/// Voice used to read answers aloud (v4 `setting.voice`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VoiceSettings {
    #[serde(default = "default_voice_name")]
    pub voice: String,
    #[serde(default)]
    pub read_aloud: bool,
}

impl Default for VoiceSettings {
    fn default() -> Self {
        Self {
            voice: default_voice_name(),
            read_aloud: false,
        }
    }
}

/// Cách suy chính sách ngữ cảnh của một phiên (M4 CT-1/CT-2). `Auto` theo
/// `SessionMode` của phiên; hai biến thể còn lại là ghi đè tường minh.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ContextProfile {
    #[default]
    Auto,
    Interactive,
    Autonomous,
}

impl ContextProfile {
    /// `Auto` thành `Autonomous` chỉ khi phiên ở mode `Autonomous`.
    #[must_use]
    pub const fn resolve(self, mode: SessionMode) -> Self {
        match (self, mode) {
            (Self::Auto, SessionMode::Autonomous) => Self::Autonomous,
            (Self::Auto, _) => Self::Interactive,
            (other, _) => other,
        }
    }
}

/// Company tier gate (Phase 2). Absent in `HostSettings` = company
/// tier off; `enabled` defaults to false so old settings files load
/// unchanged. `require_background_budget` defaults to true when the
/// struct is present (Phase-1 start required a Background budget).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompanySettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub max_parallel_department_runs: Option<SafeU64>,
    #[serde(default)]
    pub review_required: bool,
    #[serde(default = "default_zero_u64")]
    pub review_rounds_before_escalation: SafeU64,
    #[serde(default)]
    pub require_independent_reviewer: bool,
    /// Allows a reviewer whose model equals the author's model. Only
    /// consulted when `require_independent_reviewer` is true.
    #[serde(default)]
    pub allow_same_model_review: bool,
    #[serde(default = "default_true")]
    pub require_background_budget: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub default_task_budget_usd: Option<String>,
    /// PH22: run company tasks on the orchestration core (one-way migration
    /// with backup when enabled). Default false keeps the legacy path.
    #[serde(default)]
    pub orchestration_core: bool,
}

impl Default for CompanySettings {
    fn default() -> Self {
        Self {
            enabled: false,
            max_parallel_department_runs: None,
            review_required: false,
            review_rounds_before_escalation: SafeU64::new(0),
            require_independent_reviewer: false,
            allow_same_model_review: false,
            require_background_budget: true,
            default_task_budget_usd: None,
            orchestration_core: false,
        }
    }
}

/// Ghi đè ngưỡng ngữ cảnh phía host (M4 CT-2). Vắng trường nào thì tầng
/// agent dùng mặc định của profile đã resolve.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContextSettings {
    #[serde(default)]
    pub profile: ContextProfile,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub prepare: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub compact: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub hard: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub keep_recent_results: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub mask_tranche_bytes: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub repo_map_tokens: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub tail_verbatim_tokens: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub system_budget_bytes: Option<SafeU64>,
}

const fn default_circuit_breaker_failures() -> u32 {
    3
}

const fn default_max_depth() -> u32 {
    2
}

fn default_git_commit_message_template() -> String {
    "{basePrompt}".to_string()
}

fn default_git_pull_request_template() -> String {
    "{basePrompt}".to_string()
}

const fn default_orch_max_parallel_workers() -> SafeU64 {
    SafeU64::new(6)
}

const fn default_orch_min_free_disk_gb() -> SafeU64 {
    SafeU64::new(40)
}

fn default_webhook_bind() -> String {
    "127.0.0.1".to_string()
}

const fn default_webhook_rate_limit() -> SafeU64 {
    SafeU64::new(60)
}

const fn default_trigger_poll_interval_secs() -> SafeU64 {
    SafeU64::new(60)
}

/// Global trigger controls (PH20 · TASK-ORCH-020). Trigger definitions live
/// in the scheduler SQLite store; this settings block only holds the kill
/// switch and global limits. Default off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TriggerSettings {
    /// Kill switch for all triggers; scheduler cron/background runs are
    /// unaffected.
    #[serde(default)]
    pub enabled: bool,
    /// Loopback bind address for the local webhook listener: `127.0.0.1` or
    /// `::1` only.
    #[serde(default = "default_webhook_bind")]
    pub webhook_bind: String,
    /// Webhook listener port; 0 disables the listener.
    #[serde(default = "default_zero_u64")]
    pub webhook_port: SafeU64,
    /// Accepted webhook deliveries per trigger per minute.
    #[serde(default = "default_webhook_rate_limit")]
    pub webhook_rate_limit_per_min: SafeU64,
    /// Default GitHub poll interval when a trigger leaves its own interval 0.
    #[serde(default = "default_trigger_poll_interval_secs")]
    pub default_poll_interval_secs: SafeU64,
}

impl Default for TriggerSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            webhook_bind: default_webhook_bind(),
            webhook_port: SafeU64::new(0),
            webhook_rate_limit_per_min: default_webhook_rate_limit(),
            default_poll_interval_secs: default_trigger_poll_interval_secs(),
        }
    }
}

/// Orchestration core settings (DOC-AUTO-005 · DES-ORCH-004). Absent in
/// `HostSettings` = defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchestrationSettings {
    /// Cờ bật orchestration (DES-ORCH-011): mặc định `false` cho tới hết đợt C;
    /// khi tắt, chế độ Điều phối và tool `orch_*` không khả dụng.
    #[serde(default)]
    pub enabled: bool,
    /// Số dispatch `failed`/`circuit_broken` liên tiếp của một task trước khi
    /// circuit breaker ngắt task (mặc định 3).
    #[serde(default = "default_circuit_breaker_failures")]
    pub circuit_breaker_failures: u32,
    /// Độ sâu lồng tối đa của worker orchestration: coordinator là độ sâu 0,
    /// worker do coordinator giao là 1, worker phụ là 2 (mặc định 2).
    #[serde(default = "default_max_depth")]
    pub max_depth: u32,
    /// Trần worker chạy song song (dùng chung với run nền, tối đa 6; mặc định 6).
    #[serde(default = "default_orch_max_parallel_workers")]
    pub max_parallel_workers: SafeU64,
    /// Dung lượng trống tối thiểu (GB) trước khi cấp slot cho worker; 0 = tắt
    /// kiểm đĩa (mặc định 40).
    #[serde(default = "default_orch_min_free_disk_gb")]
    pub min_free_disk_gb: SafeU64,
    /// Nút tắt Q7 (PH11): coordinator được duyệt quyền cho worker (vẫn qua bộ
    /// phán xét an toàn G7). Mặc định `true`; khi `false` chỉ người duyệt,
    /// coordinator vẫn được từ chối kèm lý do.
    #[serde(default = "default_coordinator_can_approve")]
    pub coordinator_can_approve: bool,
    /// Cho worker nội bộ dùng `desktop_observe`/`desktop_act` (mặc định tắt).
    #[serde(default)]
    pub worker_desktop: bool,
    /// Trigger GitHub poll / webhook cục bộ (PH20); mặc định tắt.
    #[serde(default)]
    pub triggers: TriggerSettings,
    /// Cho phép `orch_start` dùng agent ngoài (codex/claude_code/acp:<name>)
    /// qua phiên ACP (PH13; mặc định true). Tắt → `orch_start` agent ngoài báo
    /// lỗi rõ; worker nội bộ không bị ảnh hưởng.
    #[serde(default = "default_true")]
    pub external_workers_enabled: bool,
}

fn default_coordinator_can_approve() -> bool {
    true
}

impl Default for OrchestrationSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            circuit_breaker_failures: default_circuit_breaker_failures(),
            max_depth: default_max_depth(),
            max_parallel_workers: default_orch_max_parallel_workers(),
            min_free_disk_gb: default_orch_min_free_disk_gb(),
            coordinator_can_approve: default_coordinator_can_approve(),
            triggers: TriggerSettings::default(),
            external_workers_enabled: true,
            worker_desktop: false,
        }
    }
}

/// Git operations with AI assistance (TASK-ORCH-019). Absent in
/// `HostSettings` = defaults (enabled, default model free/local, prompt
/// templates `{basePrompt}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitAiSettings {
    /// Bật các thao tác Git có AI hỗ trợ ("Soạn bằng AI", "Sửa bằng AI",
    /// "Giải bằng AI"). Mặc định bật.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Model cố định cho Git AI; vắng = tự chọn model miễn phí hoặc cục bộ.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub model_ref: Option<ModelRef>,
    /// Mẫu prompt soạn commit; biến `{basePrompt}`, `{branch}`,
    /// `{stagedFiles}`, `{stagedPatch}`, `{linkedIssue}`.
    #[serde(default = "default_git_commit_message_template")]
    pub commit_message_template: String,
    /// Mẫu prompt soạn PR; biến như commit cộng `{baseBranch}`,
    /// `{currentTitle}`, `{currentBody}`, `{commitSummary}`, `{changedFiles}`,
    /// `{patch}`.
    #[serde(default = "default_git_pull_request_template")]
    pub pull_request_template: String,
}

impl Default for GitAiSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            model_ref: None,
            commit_message_template: default_git_commit_message_template(),
            pull_request_template: default_git_pull_request_template(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HostPermissionMode {
    #[default]
    Auto,
    Ask,
    ReadOnly,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SafetyBackend {
    #[default]
    Local,
    Api,
    LocalThenApi,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SafetyJudgeMode {
    #[default]
    Decision,
    Chat,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct SafetyJudgeSettings {
    pub enabled: bool,
    pub backend: SafetyBackend,
    pub model: String,
    pub mode: SafetyJudgeMode,
    /// Xác suất chặn trong [0, 1], dạng chuỗi thập phân.
    pub block_threshold: String,
    pub deadline_ms: SafeU64,
    pub load_timeout_ms: SafeU64,
    pub max_consecutive_blocks: SafeU64,
    /// Model gateway cho backend `api`; `None` thì backend API fail-closed.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub api_model: Option<ModelRef>,
    /// Thời hạn một lời gọi model gateway của bộ phán xét (ms).
    pub api_deadline_ms: SafeU64,
}

impl Default for SafetyJudgeSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            backend: SafetyBackend::Local,
            model: "nimble:9b-q4_K_M".into(),
            mode: SafetyJudgeMode::Decision,
            block_threshold: "0.05".into(),
            deadline_ms: SafeU64::new(1500),
            load_timeout_ms: SafeU64::new(20000),
            max_consecutive_blocks: SafeU64::new(3),
            api_model: None,
            api_deadline_ms: SafeU64::new(8000),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HostSettings {
    /// Chế độ thực thi mặc định khi tạo phiên mới (G7, Q-G7-09). Vắng = máy ảo dùng chung (`vm`).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub default_execution: Option<super::vm::SessionExecution>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub host_permission_mode: Option<HostPermissionMode>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub safety_judge: Option<SafetyJudgeSettings>,
    /// Provider-scoped exclusions. Keep entries in the catalog for re-enabling.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_models: Vec<ModelRef>,
    /// Providers switched off in the Gateway page. Empty means every provider is on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_providers: Vec<ProviderId>,
    /// Explicit opt-ins for paid models and models without known pricing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enabled_paid_models: Vec<ModelRef>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub default_model: Option<ModelRef>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub summary_model: Option<ModelRef>,
    pub max_steps: SafeU64,
    pub command_timeout_s: SafeU64,
    /// Glob patterns over normalised workspace paths the user denies.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deny_path_globs: Vec<String>,
    /// Case-insensitive command prefixes the user denies.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deny_command_prefixes: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub worktree_check_command: Option<String>,
    pub external_agents: Vec<ExternalAgentSetting>,
    pub acp_agents: Vec<AcpAgentConfig>,
    /// Empty means budgets are off.
    #[serde(default)]
    pub budgets: Vec<Budget>,
    /// Legacy manual per-model rate-limit overrides kept for settings.json backwards compatibility.
    /// Runtime rate limits are measured automatically via sliding-window counters and 429 responses.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rate_limits: Vec<ModelRateLimitConfig>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub routing: Option<RoutingSettings>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub auto_model: Option<AutoModelSettings>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub web_search: Option<WebSearchSettings>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub browser: Option<BrowserSettings>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub sandbox: Option<SandboxSettings>,
    /// Cấu hình máy ảo agent mặc định (G6). Vắng = VM tắt theo mặc định phiên.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub vm: Option<super::vm::VmSettings>,
    /// Cấu hình máy ảo dùng chung nhiều agent (G7, ADR-G7-004). Vắng = mặc
    /// định 2 vCPU, 4096 MiB RAM, đĩa 32 GiB.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub agent_vm: Option<AgentVmSettings>,
    /// Persisted Monaco layout; the host caps it at 64 KiB.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub ui_layout: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub skills: Option<SkillsSettings>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub mcp_servers: Option<Vec<McpServerConfig>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub hooks: Option<HooksSettings>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub memory: Option<MemorySettings>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub lsp: Option<LspSettings>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub checkpoints: Option<CheckpointSettings>,
    /// Absent = the Agent has no `code_graph` tool.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub code_graph: Option<CodeGraphSettings>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub background: Option<BackgroundSettings>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub tray: Option<TraySettings>,
    /// Cấu hình ngữ cảnh (M4 CT-2); vắng = mặc định suy từ mode của phiên.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub context: Option<ContextSettings>,
    /// Company tier (Phase 2). Absent = disabled; the host validates
    /// departments/employees against it at `company/start` and upserts.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub company: Option<CompanySettings>,
    /// Orchestration core (DOC-AUTO-005). Absent = mặc định (circuit breaker 3).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub orchestration: Option<OrchestrationSettings>,
    /// Git operations with AI assistance (PH19). Absent = defaults.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub git_ai: Option<GitAiSettings>,
    /// PH21 read-only Look around settings; absent = defaults.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub look_around: Option<LookAroundSettings>,
    /// Voice used to read answers aloud (v4 `setting.voice`). Absent = default voice, not aloud.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub voice: Option<VoiceSettings>,
}

impl HostSettings {
    /// Chế độ thực thi mặc định hiệu lực khi tạo phiên mới (mặc định `vm`, Q-G7-09).
    #[must_use]
    pub fn effective_default_execution(&self) -> super::vm::SessionExecution {
        self.default_execution
            .unwrap_or(super::vm::SessionExecution::Vm)
    }

    /// Orchestration có đang bật không (DES-ORCH-011: mặc định tắt).
    #[must_use]
    pub fn effective_orchestration_enabled(&self) -> bool {
        self.orchestration
            .as_ref()
            .is_some_and(|settings| settings.enabled)
    }

    /// Worker có được điều khiển ứng dụng Windows không: cần cả orchestration
    /// và cờ `worker_desktop` (mặc định tắt).
    #[must_use]
    pub fn effective_worker_desktop_enabled(&self) -> bool {
        self.orchestration
            .as_ref()
            .is_some_and(|settings| settings.enabled && settings.worker_desktop)
    }

    /// Độ sâu lồng tối đa hiệu lực (mặc định 2, DES-ORCH-012).
    #[must_use]
    pub fn effective_orchestration_max_depth(&self) -> u32 {
        self.orchestration
            .as_ref()
            .map_or_else(default_max_depth, |settings| settings.max_depth)
    }

    /// PH21 Look around settings hiệu lực (mặc định theo `LookAroundSettings::default`).
    #[must_use]
    pub fn effective_look_around(&self) -> LookAroundSettings {
        self.look_around.clone().unwrap_or_default()
    }

    /// PH21 memory upkeep settings hiệu lực.
    #[must_use]
    pub fn effective_memory_upkeep(&self) -> MemoryUpkeepSettings {
        self.memory
            .as_ref()
            .map(|memory| memory.upkeep.clone())
            .unwrap_or_default()
    }

    /// Ngưỡng circuit breaker hiệu lực (mặc định 3, DES-ORCH-004).
    #[must_use]
    pub fn effective_circuit_breaker_failures(&self) -> u32 {
        self.orchestration
            .as_ref()
            .map_or_else(default_circuit_breaker_failures, |settings| {
                settings.circuit_breaker_failures
            })
    }

    /// Coordinator được duyệt quyền cho worker không (Q7/PH11): mặc định
    /// `true` kể cả khi `orchestration` vắng.
    #[must_use]
    pub fn effective_coordinator_can_approve(&self) -> bool {
        self.orchestration
            .as_ref()
            .is_none_or(|settings| settings.coordinator_can_approve)
    }

    /// Git AI settings hiệu lực (mặc định bật, template `{basePrompt}`).
    #[must_use]
    pub fn effective_git_ai_settings(&self) -> GitAiSettings {
        self.git_ai.clone().unwrap_or_default()
    }

    /// Trần worker song song hiệu lực (mặc định 6).
    #[must_use]
    pub fn effective_orchestration_max_parallel_workers(&self) -> u64 {
        self.orchestration.as_ref().map_or_else(
            || default_orch_max_parallel_workers().get(),
            |settings| settings.max_parallel_workers.get(),
        )
    }

    /// Ngưỡng dung lượng trống tối thiểu (GB) hiệu lực (mặc định 40; 0 = tắt).
    #[must_use]
    pub fn effective_orchestration_min_free_disk_gb(&self) -> u64 {
        self.orchestration.as_ref().map_or_else(
            || default_orch_min_free_disk_gb().get(),
            |settings| settings.min_free_disk_gb.get(),
        )
    }

    /// Trigger settings hiệu lực (mặc định tắt, bind loopback, port 0).
    #[must_use]
    pub fn effective_trigger_settings(&self) -> TriggerSettings {
        self.orchestration
            .as_ref()
            .map(|settings| settings.triggers.clone())
            .unwrap_or_default()
    }

    /// Both orchestration and the trigger kill switch must be enabled.
    #[must_use]
    pub fn effective_triggers_enabled(&self) -> bool {
        self.effective_orchestration_enabled() && self.effective_trigger_settings().enabled
    }

    /// Cho phép worker ngoài (ACP) hiệu lực (mặc định true, kể cả khi
    /// `orchestration` vắng mặt).
    #[must_use]
    pub fn effective_orchestration_external_workers_enabled(&self) -> bool {
        self.orchestration
            .as_ref()
            .is_none_or(|settings| settings.external_workers_enabled)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SettingsGetParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SettingsGetResult {
    pub settings: HostSettings,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SettingsUpdateParams {
    pub settings: HostSettings,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SettingsUpdateResult {
    pub settings: HostSettings,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const MINIMAL_HOST_SETTINGS: &str = r#"{
        "max_steps": 200,
        "command_timeout_s": 120,
        "external_agents": [],
        "acp_agents": []
    }"#;

    #[test]
    fn host_auto_defaults_and_partial_safety_settings() {
        let mut raw: serde_json::Value = serde_json::from_str(MINIMAL_HOST_SETTINGS).unwrap();
        let settings: HostSettings = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(settings.default_execution, None);
        assert_eq!(
            settings.effective_default_execution(),
            super::super::vm::SessionExecution::Vm
        );
        assert_eq!(
            settings.host_permission_mode.unwrap_or_default(),
            HostPermissionMode::Auto
        );
        assert!(settings.safety_judge.is_none());
        raw["default_execution"] = json!("host");
        raw["safety_judge"] = json!({});
        let settings: HostSettings = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(
            settings.default_execution,
            Some(super::super::vm::SessionExecution::Host)
        );
        assert_eq!(
            settings.effective_default_execution(),
            super::super::vm::SessionExecution::Host
        );
        let judge = settings.safety_judge.unwrap();
        assert!(judge.enabled);
        assert_eq!(judge.backend, SafetyBackend::Local);
        assert_eq!(judge.mode, SafetyJudgeMode::Decision);
        assert_eq!(judge.model, "nimble:9b-q4_K_M");
        assert_eq!(judge.block_threshold, "0.05");
        assert_eq!(judge.deadline_ms.get(), 1500);
        assert_eq!(judge.load_timeout_ms.get(), 20000);
        assert_eq!(judge.max_consecutive_blocks.get(), 3);
        assert_eq!(judge.api_model, None);
        assert_eq!(judge.api_deadline_ms.get(), 8000);
        raw["host_permission_mode"] = json!("ask");
        raw["safety_judge"] = json!({"enabled":false,"mode":"chat","backend":"local_then_api"});
        let settings: HostSettings = serde_json::from_value(raw).unwrap();
        assert_eq!(settings.host_permission_mode, Some(HostPermissionMode::Ask));
        assert_eq!(
            settings.safety_judge,
            Some(SafetyJudgeSettings {
                enabled: false,
                mode: SafetyJudgeMode::Chat,
                backend: SafetyBackend::LocalThenApi,
                ..judge
            })
        );
    }

    #[test]
    fn old_settings_without_company_field_still_load_disabled() {
        let settings: HostSettings =
            serde_json::from_str(MINIMAL_HOST_SETTINGS).expect("old settings load");
        assert_eq!(settings.company, None);
        // Serializing again omits the absent optional group.
        let encoded = serde_json::to_value(&settings).expect("serializes");
        assert!(encoded.get("company").is_none(), "{encoded}");
    }

    #[test]
    fn company_settings_defaults_disabled_but_require_budget() {
        let company: CompanySettings = serde_json::from_value(json!({})).expect("empty loads");
        assert!(!company.enabled);
        assert!(company.require_background_budget);
        assert!(!company.allow_same_model_review);
        assert_eq!(company, CompanySettings::default());

        let enabled: CompanySettings =
            serde_json::from_value(json!({ "enabled": true })).expect("loads");
        assert!(enabled.enabled);
        assert!(enabled.require_background_budget);

        let round_tripped: CompanySettings =
            serde_json::from_value(serde_json::to_value(&enabled).expect("serializes"))
                .expect("round-trips");
        assert_eq!(round_tripped, enabled);
    }

    #[test]
    fn host_settings_with_company_round_trips() {
        let mut value: serde_json::Value =
            serde_json::from_str(MINIMAL_HOST_SETTINGS).expect("loads");
        value
            .as_object_mut()
            .expect("object")
            .insert("company".to_string(), json!({ "enabled": true }));
        let settings: HostSettings = serde_json::from_value(value).expect("loads with company");
        assert_eq!(
            settings.company,
            Some(CompanySettings {
                enabled: true,
                ..CompanySettings::default()
            })
        );
    }

    #[test]
    fn orchestration_settings_default_to_three_and_round_trip() {
        let defaults: HostSettings =
            serde_json::from_str(MINIMAL_HOST_SETTINGS).expect("old settings load");
        assert_eq!(defaults.orchestration, None);
        assert!(!defaults.effective_orchestration_enabled());
        assert_eq!(defaults.effective_circuit_breaker_failures(), 3);
        assert_eq!(defaults.effective_orchestration_max_depth(), 2);
        assert!(defaults.effective_coordinator_can_approve());

        let orchestration: OrchestrationSettings =
            serde_json::from_value(json!({})).expect("empty orchestration settings");
        assert_eq!(orchestration, OrchestrationSettings::default());
        assert!(!orchestration.enabled);
        assert_eq!(orchestration.circuit_breaker_failures, 3);
        assert_eq!(orchestration.max_depth, 2);
        assert_eq!(orchestration.max_parallel_workers.get(), 6);
        assert_eq!(orchestration.min_free_disk_gb.get(), 40);
        assert!(orchestration.coordinator_can_approve);
        assert!(orchestration.external_workers_enabled);
        assert!(defaults.effective_orchestration_external_workers_enabled());

        let custom: OrchestrationSettings =
            serde_json::from_value(json!({ "circuit_breaker_failures": 2, "max_depth": 1 }))
                .expect("custom threshold");
        assert_eq!(custom.circuit_breaker_failures, 2);
        assert_eq!(custom.max_depth, 1);
        assert_eq!(custom.max_parallel_workers.get(), 6);
        assert_eq!(custom.min_free_disk_gb.get(), 40);
        assert!(custom.external_workers_enabled);

        let mut value: serde_json::Value =
            serde_json::from_str(MINIMAL_HOST_SETTINGS).expect("loads");
        value.as_object_mut().expect("object").insert(
            "orchestration".to_string(),
            json!({
                "enabled": true,
                "circuit_breaker_failures": 5,
                "max_depth": 3,
                "max_parallel_workers": 4,
                "min_free_disk_gb": 10
            }),
        );
        let settings: HostSettings =
            serde_json::from_value(value).expect("loads with orchestration");
        assert!(settings.effective_orchestration_enabled());
        assert_eq!(settings.effective_circuit_breaker_failures(), 5);
        assert_eq!(settings.effective_orchestration_max_depth(), 3);
        assert_eq!(settings.effective_orchestration_max_parallel_workers(), 4);
        assert_eq!(settings.effective_orchestration_min_free_disk_gb(), 10);
        assert_eq!(
            settings.orchestration,
            Some(OrchestrationSettings {
                enabled: true,
                circuit_breaker_failures: 5,
                max_depth: 3,
                max_parallel_workers: SafeU64::new(4),
                min_free_disk_gb: SafeU64::new(10),
                coordinator_can_approve: true,
                triggers: TriggerSettings::default(),
                external_workers_enabled: true,
                worker_desktop: false,
            })
        );

        let toggled: OrchestrationSettings =
            serde_json::from_value(json!({ "enabled": true, "coordinator_can_approve": false }))
                .expect("toggle off");
        assert!(!toggled.coordinator_can_approve);
        let encoded = serde_json::to_value(&toggled).expect("encode");
        assert_eq!(encoded["coordinator_can_approve"], false);
        let mut with_off: serde_json::Value =
            serde_json::from_str(MINIMAL_HOST_SETTINGS).expect("loads");
        with_off.as_object_mut().expect("object").insert(
            "orchestration".to_string(),
            json!({ "enabled": true, "coordinator_can_approve": false }),
        );
        let parsed: HostSettings = serde_json::from_value(with_off).expect("loads");
        assert!(!parsed.effective_coordinator_can_approve());

        assert!(serde_json::from_value::<OrchestrationSettings>(json!({ "bogus": 1 })).is_err());
    }

    #[test]
    fn git_ai_settings_default_and_round_trip() {
        let defaults: HostSettings =
            serde_json::from_str(MINIMAL_HOST_SETTINGS).expect("old settings load");
        assert_eq!(defaults.git_ai, None);
        let effective = defaults.effective_git_ai_settings();
        assert!(effective.enabled);
        assert_eq!(effective.model_ref, None);
        assert_eq!(effective.commit_message_template, "{basePrompt}");
        assert_eq!(effective.pull_request_template, "{basePrompt}");
        assert_eq!(effective, GitAiSettings::default());

        let settings: HostSettings = serde_json::from_value(json!({
            "max_steps": 200,
            "command_timeout_s": 120,
            "external_agents": [],
            "acp_agents": [],
            "git_ai": {
                "enabled": true,
                "commit_message_template": "{branch}: {stagedFiles}",
                "pull_request_template": "PR {branch} <- {baseBranch}"
            }
        }))
        .expect("git_ai settings load");
        let git_ai = settings.effective_git_ai_settings();
        assert!(git_ai.enabled);
        assert_eq!(git_ai.commit_message_template, "{branch}: {stagedFiles}");
        assert_eq!(git_ai.pull_request_template, "PR {branch} <- {baseBranch}");
        let encoded = serde_json::to_value(&settings).expect("encode");
        let decoded: HostSettings = serde_json::from_value(encoded).expect("decode");
        assert_eq!(decoded.git_ai, settings.git_ai);
        assert!(serde_json::from_value::<GitAiSettings>(json!({ "bogus": 1 })).is_err());
    }
}
