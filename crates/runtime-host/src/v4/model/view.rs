//! Views of the model catalogue and providers, and the snapshot used to diff
//! the events of topic `model`.

use std::collections::HashSet;

use serde_json::json;
use windagent_api_v4::ns::model::{
    AuthKind, CodexLimitWindow, CredentialStatus, Health, HealthState, Model, ModelPrice,
    ModelTier, Provider, ProviderQuota, ProviderTestError, QuotaWindow, RateLimit, RateLimitSource,
};
use windagent_api_v4::value::{ProviderId, SafeU64};
use windagent_protocol::v3;

use super::super::convert;
use crate::provider_probes::ProviderProbe;
use crate::state::HostState;

/// The model catalogue, providers and keys as one comparable snapshot.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Snapshot {
    pub models: Vec<Model>,
    pub providers: Vec<Provider>,
    pub credentials: Vec<CredentialStatus>,
}

/// One catalogue entry, from the gateway's own list or from v3 `models/list`.
pub(super) struct Entry {
    provider_id: v3::ProviderId,
    model_id: v3::ModelId,
    display_name: String,
    protocol: v3::Protocol,
    context_window: Option<u64>,
    max_output_tokens: Option<u64>,
    supports_tools: bool,
    supports_reasoning: bool,
    free: bool,
    local: bool,
    price: Option<v3::ModelPrice>,
    health: Option<v3::ModelHealth>,
    vram_mib: Option<u64>,
    rate_limit: Option<v3::ModelRateLimit>,
}

impl Entry {
    pub(super) fn from_v3(entry: v3::ModelCatalogEntry) -> Self {
        Self {
            provider_id: entry.provider_id,
            model_id: entry.model_id,
            display_name: entry.display_name,
            protocol: entry.protocol,
            context_window: entry.context_window.map(v3::SafeU64::get),
            max_output_tokens: entry.max_output_tokens.map(v3::SafeU64::get),
            supports_tools: entry.supports_tools,
            supports_reasoning: entry.supports_reasoning,
            free: entry.free,
            local: entry.local,
            price: entry.price,
            health: entry.health,
            vram_mib: entry.vram_mib.map(v3::SafeU64::get),
            rate_limit: entry.rate_limit,
        }
    }

    pub(super) fn from_gateway(entry: windagent_gateway::ModelCatalogEntry) -> Self {
        Self {
            provider_id: entry.provider_id,
            model_id: entry.model_id,
            display_name: entry.display_name,
            protocol: entry.protocol,
            context_window: entry.context_window,
            max_output_tokens: entry.max_output_tokens,
            supports_tools: entry.supports_tools,
            supports_reasoning: entry.supports_reasoning,
            free: entry.free,
            local: entry.local,
            price: entry.price,
            health: entry.health,
            vram_mib: entry.vram_mib,
            rate_limit: entry.rate_limit,
        }
    }
}

/// Fields that make up a provider's revision (not its transient health).
fn provider_revision(base: &ProviderBase, enabled: bool, credential_saved: bool) -> SafeU64 {
    let protocols: Vec<_> = base
        .protocols
        .iter()
        .map(|p| serde_json::to_value(p).unwrap_or_default())
        .collect();
    convert::revision(&json!({
        "id": base.id,
        "name": base.name,
        "protocol": serde_json::to_value(base.protocol).unwrap_or_default(),
        "protocols": protocols,
        "base_url": base.base_url,
        "auth": serde_json::to_value(base.auth).unwrap_or_default(),
        "builtin": base.builtin,
        "enabled": enabled,
        "credential_saved": credential_saved,
    }))
}

#[derive(Default)]
struct TierLookup {
    light: HashSet<(String, String)>,
    standard: HashSet<(String, String)>,
    strong: HashSet<(String, String)>,
}

impl TierLookup {
    fn insert(&mut self, tier: ModelTier, provider: &str, model: &str) {
        let key = (provider.to_string(), model.to_string());
        match tier {
            ModelTier::Light => self.light.insert(key),
            ModelTier::Standard => self.standard.insert(key),
            ModelTier::Strong => self.strong.insert(key),
            ModelTier::Voice => false,
        };
    }

    fn add_routing(&mut self, tier: ModelTier, models: &[windagent_gateway::AutoRoutingModelRef]) {
        for model in models {
            self.insert(tier, &model.provider_id, &model.model_id);
        }
    }

    fn add_v3(&mut self, tier: ModelTier, models: &[v3::ModelRef]) {
        for model in models {
            self.insert(tier, model.provider_id.as_str(), model.model_id.as_str());
        }
    }

    fn of(state: &HostState) -> Self {
        let mut lookup = Self::default();
        if let Some(config) = state.gateway.auto_routing() {
            lookup.add_routing(ModelTier::Light, &config.tiers.light);
            lookup.add_routing(ModelTier::Standard, &config.tiers.standard);
            lookup.add_routing(ModelTier::Strong, &config.tiers.strong);
        } else if let Some(auto) = &state.settings_snapshot().auto_model {
            lookup.add_v3(ModelTier::Light, &auto.tiers.light);
            lookup.add_v3(ModelTier::Standard, &auto.tiers.standard);
            lookup.add_v3(ModelTier::Strong, &auto.tiers.strong);
        }
        lookup
    }

    fn tier(&self, entry: &Entry) -> Option<ModelTier> {
        let key = (
            entry.provider_id.as_str().to_string(),
            entry.model_id.as_str().to_string(),
        );
        if self.light.contains(&key) {
            Some(ModelTier::Light)
        } else if self.standard.contains(&key) {
            Some(ModelTier::Standard)
        } else if self.strong.contains(&key) {
            Some(ModelTier::Strong)
        } else if entry.protocol == v3::Protocol::GeminiLive {
            Some(ModelTier::Voice)
        } else {
            None
        }
    }
}

pub(super) fn snapshot(state: &HostState) -> Snapshot {
    let models = models_from_gateway(state);
    let providers = provider_views(state, &models);
    let credentials = credential_statuses(state);
    Snapshot {
        models,
        providers,
        credentials,
    }
}

pub(super) fn model_views(state: &HostState, entries: Vec<v3::ModelCatalogEntry>) -> Vec<Model> {
    let lookup = TierLookup::of(state);
    entries
        .into_iter()
        .map(|entry| model_view(state, &lookup, Entry::from_v3(entry)))
        .collect()
}

pub(super) fn models_from_gateway(state: &HostState) -> Vec<Model> {
    let lookup = TierLookup::of(state);
    state
        .gateway
        .list()
        .into_iter()
        .map(|entry| model_view(state, &lookup, Entry::from_gateway(entry)))
        .collect()
}

fn model_view(state: &HostState, lookup: &TierLookup, entry: Entry) -> Model {
    let enabled = state
        .gateway
        .is_model_enabled(&entry.provider_id, &entry.model_id);
    let tier = lookup.tier(&entry);
    Model {
        provider_id: entry.provider_id.0.into(),
        model_id: entry.model_id.0.into(),
        display_name: entry.display_name,
        protocol: convert::protocol(entry.protocol),
        context_window: entry.context_window.map(SafeU64::new),
        max_output_tokens: entry.max_output_tokens.map(SafeU64::new),
        supports_tools: entry.supports_tools,
        supports_reasoning: entry.supports_reasoning,
        free: entry.free,
        local: entry.local,
        enabled,
        tier,
        price: entry.price.map(|price| ModelPrice {
            input_usd_per_mtok: price.input_usd_per_mtok,
            output_usd_per_mtok: price.output_usd_per_mtok,
        }),
        health: entry.health.map(|health| Health {
            state: health_state(health.state),
            retry_at_ms: health.retry_at_ms.map(convert::num),
            reason: None,
        }),
        vram_mib: entry.vram_mib.map(SafeU64::new),
        rate_limit: entry.rate_limit.map(rate_limit),
    }
}

fn health_state(state: v3::HealthState) -> HealthState {
    match state {
        v3::HealthState::Healthy => HealthState::Healthy,
        v3::HealthState::Degraded => HealthState::Degraded,
        v3::HealthState::Open => HealthState::Open,
        v3::HealthState::Unknown => HealthState::Unknown,
    }
}

fn rate_limit(limit: v3::ModelRateLimit) -> RateLimit {
    RateLimit {
        rpm_used: convert::num(limit.rpm_used),
        rpm_limit: limit.rpm_limit.map(convert::num),
        tpm_used: convert::num(limit.tpm_used),
        tpm_limit: limit.tpm_limit.map(convert::num),
        rpd_used: convert::num(limit.rpd_used),
        rpd_limit: limit.rpd_limit.map(convert::num),
        tpd_used: convert::num(limit.tpd_used),
        tpd_limit: limit.tpd_limit.map(convert::num),
        rpd_reset_ms: limit.rpd_reset_at_ms.map(convert::num),
        cooldown_until_ms: limit.cooldown_until_ms.map(convert::num),
        daily_exhausted: limit.daily_exhausted,
        tier: limit.tier,
        source: limit.source.map(|source| match source {
            v3::RateLimitSource::Api => RateLimitSource::Api,
            v3::RateLimitSource::Observed | v3::RateLimitSource::Manual => {
                RateLimitSource::Observed
            }
        }),
        last_quota_id: limit.last_quota_id,
    }
}

/// `true` when the provider has what it needs to be called: a key-less
/// provider always does, one that requires a key only when it is saved.
fn has_credential(auth: v3::AuthKind, saved: bool) -> bool {
    auth == v3::AuthKind::None || saved
}

/// Whether a provider view counts as healthy: a key-requiring provider
/// without its key is not healthy, even while its state is unknown.
pub(super) fn provider_is_healthy(provider: &Provider) -> bool {
    (provider.auth == AuthKind::None || provider.credential_saved)
        && !matches!(
            provider.health.state,
            HealthState::Open | HealthState::Degraded
        )
}

/// Providers from the gateway's current list, with latency and quota from the
/// latest probe and the model rate limits.
pub(super) fn provider_views(state: &HostState, models: &[Model]) -> Vec<Provider> {
    let builtins: HashSet<String> = windagent_gateway::Provider::builtins()
        .into_iter()
        .map(|provider| provider.id.as_str().to_string())
        .collect();
    let diagnostics = state.gateway.diagnostics();
    state
        .gateway
        .providers()
        .into_iter()
        .map(|provider| {
            let protocols = provider.supported_protocols();
            let base = ProviderBase {
                id: provider.id.as_str().to_string(),
                name: provider.name,
                protocol: provider.protocol,
                protocols,
                base_url: provider.base_url,
                auth: provider.auth,
                builtin: builtins.contains(provider.id.as_str()),
            };
            provider_view(state, &diagnostics, models, base)
        })
        .collect()
}

struct ProviderBase {
    id: String,
    name: String,
    protocol: v3::Protocol,
    protocols: Vec<v3::Protocol>,
    base_url: String,
    auth: v3::AuthKind,
    builtin: bool,
}

fn provider_view(
    state: &HostState,
    diagnostics: &windagent_gateway::GatewayDiagnostics,
    models: &[Model],
    base: ProviderBase,
) -> Provider {
    let v3_id = v3::ProviderId::from(base.id.as_str());
    let enabled = state.gateway.provider_enabled(&v3_id);
    let credential_saved = has_credential(base.auth, state.credentials.exists(&v3_id));
    let probe = state.provider_probe(&v3_id);
    let health = provider_health(diagnostics, &base.id, probe.as_ref());
    let quota = provider_quota(models, &base.id);
    let rev = provider_revision(&base, enabled, credential_saved);
    Provider {
        provider_id: ProviderId::from(base.id.as_str()),
        name: base.name,
        protocol: convert::protocol(base.protocol),
        protocols: base.protocols.into_iter().map(convert::protocol).collect(),
        base_url: base.base_url,
        auth: auth_kind(base.auth),
        builtin: base.builtin,
        enabled,
        health,
        latency_ms: probe.as_ref().map(|probe| convert::num(probe.latency_ms)),
        credential_saved,
        quota,
        revision: rev,
    }
}

fn auth_kind(kind: v3::AuthKind) -> AuthKind {
    match kind {
        v3::AuthKind::Bearer => AuthKind::Bearer,
        v3::AuthKind::XApiKey => AuthKind::XApiKey,
        v3::AuthKind::XGoogApiKey => AuthKind::XGoogApiKey,
        v3::AuthKind::None => AuthKind::None,
    }
}

fn provider_health(
    diagnostics: &windagent_gateway::GatewayDiagnostics,
    id: &str,
    probe: Option<&ProviderProbe>,
) -> Health {
    if let Some(quarantine) = diagnostics
        .providers
        .iter()
        .find(|entry| entry.provider_id == id && entry.quarantined)
    {
        let retry_at_ms = quarantine.retry_after_ms.map(|remaining| {
            let now = u64::try_from(convert::now_ms()).unwrap_or(0);
            SafeU64::new(now.saturating_add(remaining))
        });
        return Health {
            state: HealthState::Open,
            retry_at_ms,
            reason: Some(match quarantine.error_class.as_deref() {
                Some("auth") => {
                    "Khóa API bị từ chối. Hãy kiểm tra lại khóa của provider.".to_owned()
                }
                Some("quota") | Some("rate_limit") => {
                    "Provider đang giới hạn tốc độ hoặc hết hạn mức. Thử lại sau ít phút."
                        .to_owned()
                }
                _ => "Provider vừa báo lỗi. Host tạm ngưng gọi provider này một lúc.".to_owned(),
            }),
        };
    }
    match probe {
        Some(probe) if probe.ok => Health {
            state: HealthState::Healthy,
            retry_at_ms: None,
            reason: None,
        },
        Some(probe) => Health {
            state: HealthState::Degraded,
            retry_at_ms: None,
            reason: probe.error.clone(),
        },
        None => Health {
            state: HealthState::Unknown,
            retry_at_ms: None,
            reason: None,
        },
    }
}

/// A daily limit one of the provider's models reports, as a provider quota.
fn provider_quota(models: &[Model], provider_id: &str) -> Option<ProviderQuota> {
    models
        .iter()
        .filter(|model| model.provider_id.0 == provider_id)
        .filter_map(|model| model.rate_limit.as_ref())
        .find_map(|limit| {
            let cap = limit.rpd_limit?.get();
            let resets_ms = limit.rpd_reset_ms?;
            if cap == 0 {
                return None;
            }
            Some(ProviderQuota {
                used_ratio: (limit.rpd_used.get() as f64 / cap as f64).clamp(0.0, 1.0),
                window: QuotaWindow::Day,
                resets_ms,
            })
        })
}

pub(super) fn credential_statuses(state: &HostState) -> Vec<CredentialStatus> {
    let mut statuses: Vec<CredentialStatus> = state
        .gateway
        .providers()
        .into_iter()
        .map(|provider| CredentialStatus {
            has_key: provider.auth == v3::AuthKind::None || state.credentials.exists(&provider.id),
            provider_id: provider.id.0.into(),
        })
        .collect();
    for name in crate::rpc::handlers::KEY_ONLY_CREDENTIALS {
        let provider_id = v3::ProviderId::from(name);
        statuses.push(CredentialStatus {
            has_key: state.credentials.exists(&provider_id),
            provider_id: provider_id.0.into(),
        });
    }
    statuses
}

pub(super) fn codex_limit(limit: v3::CodexLimitWindow) -> CodexLimitWindow {
    CodexLimitWindow {
        used_percent: u32::from(limit.used_percent),
        window_minutes: limit.window_minutes,
        resets_at_ms: limit
            .resets_at_s
            .map(|seconds| SafeU64::new(seconds.get().saturating_mul(1000))),
    }
}

pub(super) fn test_error(code: Option<&str>) -> Option<ProviderTestError> {
    Some(match code?.trim().to_ascii_lowercase().as_str() {
        "auth" => ProviderTestError::Auth,
        "rate_limited" | "rate_limit" => ProviderTestError::RateLimited,
        "timeout" => ProviderTestError::Timeout,
        "network" => ProviderTestError::Network,
        "server" => ProviderTestError::Server,
        "unexpected" => ProviderTestError::Unexpected,
        _ => return None,
    })
}

/// Newer provider view after a command, computed directly.
pub(super) fn provider(state: &HostState, provider_id: &str) -> Option<Provider> {
    let models = models_from_gateway(state);
    provider_views(state, &models)
        .into_iter()
        .find(|provider| provider.provider_id.0 == provider_id)
}
