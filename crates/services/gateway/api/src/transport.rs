//! Owned messages for the Gateway service and its callbacks to the host.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use windagent_service::{CallError, service};
use windagent_types::{Failure, ModelId, ModelRef, ProviderId, SessionId, TurnId};

use crate::*;

pub const OLLAMA_PROVIDER_ID: &str = "ollama";
pub const OLLAMA_DEFAULT_BASE_URL: &str = "http://127.0.0.1:11434";
pub const KEY_ONLY_CREDENTIALS: [&str; 1] = ["exa"];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GatewaySettings {
    pub routing: Option<RoutingSettings>,
    pub budgets: Vec<Budget>,
    pub auto_model: Option<AutoModelSettings>,
    pub auto_routing: Option<auto_config::Config>,
    pub disabled_providers: Vec<ProviderId>,
    pub disabled_models: Vec<ModelRef>,
    pub enabled_paid_models: Vec<ModelRef>,
    pub rate_limits: Vec<ModelRateLimitConfig>,
    pub web_search: Option<WebSearchSettings>,
    pub browser_driver: Option<DecisionBackendRef>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CatalogRow {
    pub model: CatalogEntry,
    pub chat: bool,
    pub switched_on: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GatewaySnapshot {
    /// Identifies the Gateway instance that took this snapshot.
    pub instance: u64,
    /// Monotonic within a service instance.
    pub revision: u64,
    pub taken_at_ms: u64,
    pub diagnostics: GatewayDiagnostics,
    pub providers: Vec<Provider>,
    pub credentials: Vec<CredentialStatus>,
    pub stored_keys: Vec<ProviderId>,
    pub catalog: Vec<CatalogRow>,
    pub disabled_providers: Vec<ProviderId>,
    pub codex_connected: Option<bool>,
    pub ollama_fresh_until_ms: Option<u64>,
    pub ollama_status: Option<OllamaStatusResult>,
    pub auto_routing: Option<auto_config::Config>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct CredentialValue(pub String);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptOutcome {
    pub stored: bool,
    pub error_code: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CredentialPromptResult {
    pub outcome: PromptOutcome,
    pub state: CredentialPromptState,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum CredentialPromptState {
    Stored,
    Cancelled,
    Rejected,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct LoopbackAddress {
    pub port: u16,
    pub token: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct LoopbackRegistration {
    pub id: String,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub model: ModelRef,
    /// Set when replaying the registration of a still-live lease in introduce.
    pub resume: Option<LoopbackAddress>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum LiveFrame {
    Opened,
    Event(LiveEvent),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyUsageSeed {
    pub day: String,
    pub models: Vec<(ProviderId, ModelId, u64, u64)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum GatewayEvent {
    Snapshot(Box<GatewaySnapshot>),
    CatalogChanged,
    /// The service has read a key. The host masks it in what it writes down.
    Secret(windagent_redaction::SecretPrint),
    Usage {
        record: UsageRecord,
        cost_usd: Option<String>,
        is_final: bool,
    },
    Diagnostic(DiagnosticEvent),
}

impl From<CallError> for CatalogError {
    fn from(error: CallError) -> Self {
        Self::Provider(error.into())
    }
}

impl From<CallError> for DecisionError {
    fn from(error: CallError) -> Self {
        Self::Network(error.to_string())
    }
}

impl From<CallError> for SearchError {
    fn from(_: CallError) -> Self {
        Self::Service
    }
}

impl From<CallError> for BrowserSearchError {
    fn from(error: CallError) -> Self {
        Self::failed(error.to_string())
    }
}

impl From<CallError> for LiveError {
    fn from(_: CallError) -> Self {
        Self::Refused("Dịch vụ gọi model gián đoạn. Hãy thử lại.".into())
    }
}

service! {
    pub trait GatewayService, client GatewayClient, handler GatewayHandler {
        calls {
            fn configure(&self, settings: GatewaySettings) -> Result<GatewaySnapshot, Failure>;
            fn configure_selection(&self, disabled_providers: Vec<ProviderId>, disabled_models: Vec<ModelRef>, paid: Vec<ModelRef>) -> Result<GatewaySnapshot, Failure>;
            fn configure_auto_routing(&self, config: Option<auto_config::Config>) -> Result<GatewaySnapshot, Failure>;
            fn snapshot(&self) -> Result<GatewaySnapshot, Failure>;
            fn discover(&self, ollama: bool, codex: bool, notify: bool) -> Result<GatewaySnapshot, Failure>;
            fn ollama_status(&self) -> Result<OllamaStatusResult, Failure>;
            fn refresh_prices(&self, force: bool) -> Result<bool, GatewayError>;
            fn refresh(&self, provider: ProviderId) -> Result<(u64, GatewaySnapshot), CatalogError>;
            fn upsert_provider(&self, provider: Provider) -> Result<GatewaySnapshot, CatalogError>;
            fn upsert_model(&self, model: CatalogModel) -> Result<GatewaySnapshot, CatalogError>;
            fn remove_provider(&self, provider: ProviderId) -> Result<(bool, Option<String>, GatewaySnapshot), CatalogError>;
            fn test_provider(&self, provider: ProviderId) -> Result<(ProvidersTestResult, Option<String>), Failure>;
            fn prompt_credential(&self, provider: ProviderId, hwnd: u64) -> Result<(CredentialPromptResult, GatewaySnapshot), Failure>;
            fn delete_credential(&self, provider: ProviderId) -> Result<GatewaySnapshot, Failure>;
            fn set_credential(&self, provider: ProviderId, value: CredentialValue, test: bool) -> Result<GatewaySnapshot, Failure>;
            fn clear_quarantine(&self, provider: ProviderId) -> Result<GatewaySnapshot, Failure>;
            fn budget_status(&self) -> Result<Vec<BudgetStatus>, Failure>;
            fn model_cost(&self, model: ModelRef, input: u64, output: u64) -> Result<Option<String>, Failure>;
            fn diagnostics(&self) -> Result<GatewayDiagnostics, Failure>;
            fn resolve_auto(&self, input: AutoResolveInput) -> Result<AutoResolution, GatewayError>;
            fn browser_decider(&self, configured: Option<DecisionBackendRef>) -> Result<DecisionBackendRef, String>;
            fn decide(&self, backend: DecisionBackendRef, browser: bool, request: DecisionRequest) -> Result<DecisionResult, DecisionError>;
            fn judge(&self, settings: SafetyJudgeSettings, base_url: String, request: JudgeRequest) -> Result<SafetyVerdict, Failure>;
            fn transcribe(&self, model: String, wav_base64: String) -> Result<String, String>;
            fn search(&self, request: SearchRequest, settings: Option<WebSearchSettings>) -> Result<SearchOutput, SearchError>;
            fn live_send(&self, id: String, message: Value) -> Result<(), LiveError>;
            fn loopback_acquire(&self, registration: LoopbackRegistration) -> Result<LoopbackAddress, Failure>;
            fn loopback_release(&self, id: String) -> Result<(), Failure>;
            fn loopback_shutdown(&self) -> Result<(), Failure>;
        }
        streams {
            fn model_stream(&self, request: ModelRequest, meta: CallMeta) -> Result<ModelEvent, GatewayError>;
            fn ollama_pull(&self, model: String) -> Result<OllamaPull, GatewayError>;
            /// First item acknowledges setup. Dropping this stream closes the conversation.
            fn live(&self, id: String, setup: Value) -> Result<LiveFrame, LiveError>;
        }
        posts {
            fn seed_daily_usage(&self, seed: DailyUsageSeed);
            fn loopback_revoke(&self, id: String);
        }
    }
}

service! {
    pub trait GatewayHost, client GatewayHostClient, handler GatewayHostHandler {
        calls {
            fn browser_search(&self, request: SearchRequest, limit: usize) -> Result<Vec<SearchEntry>, BrowserSearchError>;
            fn open_codex_login(&self, url: String) -> Result<(), String>;
        }
        posts {
            /// Send via the same ordered connection as the model stream frames.
            fn event(&self, event: GatewayEvent);
        }
    }
}
