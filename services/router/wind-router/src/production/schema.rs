//! Declarative router configuration vocabulary (`WIND_ROUTER_CONFIG`).
//!
//! Split from [`super`] so the operator-facing contract — every section, every
//! field name and every "this value starts but breaks every request" rule — is
//! readable on its own, and so the composition helpers beside it have room to
//! grow without pushing the file past the size ceiling.
//!
//! Every layer is `deny_unknown_fields`: a misspelled key is a startup error
//! naming the field, never a setting that parses and does nothing. Every layer
//! is also `default`, so an absent section means "the documented default"
//! rather than a required field.

use std::collections::BTreeMap;

use serde::Deserialize;
use wind_model::catalog::ProviderProtocol;
use wind_model::domain::PaidModelAuthorization;

/// Declarative production configuration (`WIND_ROUTER_CONFIG`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RouterConfig {
    pub service: ServiceLayer,
    pub providers: Vec<ProviderLayer>,
    pub credentials: Vec<CredentialLayer>,
    pub quota: QuotaLayer,
    /// Declared quota windows, keyed by quota group (Phase 5 §6.4). A group
    /// absent from this map has no window and is never excluded on one.
    pub quota_groups: BTreeMap<String, QuotaWindowLayer>,
    pub access: AccessLayer,
    pub gateway: GatewayLayer,
    pub budget: BudgetLayer,
}

/// One group's declared quota window: a ceiling the router can act on *before*
/// it spends an attempt, as opposed to a cooldown which only exists after a 429.
///
/// ```json
/// "quota_groups": {
///   "kira:acct_01": {
///     "window_seconds": 18000,
///     "token_ceiling": 400000,
///     "resets_at_utc": "2026-09-26T18:00:00Z"
///   }
/// }
/// ```
///
/// All three fields are required once a group is declared. `window_seconds` is
/// the length of one window (18000 = the 5h Claude-subscription style), and the
/// *next* boundary is that far after `resets_at_utc`, so a restart never moves a
/// boundary the operator declared. `used_tokens`/`used_usd` are deliberately
/// absent: they are observation, not configuration, and the router owns them
/// (they are overlaid from `router_quota_windows` at startup and reported back
/// through the admin window endpoints).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuotaWindowLayer {
    pub window_seconds: u64,
    pub token_ceiling: u64,
    pub resets_at_utc: String,
}

/// Service-level knobs: token, retention, timeout and dispatch profiles.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ServiceLayer {
    /// Local auth token. `WIND_ROUTER_TOKEN` overrides it when set.
    pub token: Option<String>,
    pub retention: Option<RetentionLayer>,
    pub timeouts: TimeoutLayer,
    pub dispatch: DispatchLayer,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RetentionLayer {
    pub terminal_retention_ms: Option<u64>,
    pub max_terminal_requests: Option<usize>,
    pub prune_interval_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct TimeoutLayer {
    pub attempt_timeout_ms: Option<u64>,
    /// Wait for the first *visible* output (text or tool) before giving up.
    /// Reasoning deltas do not satisfy it.
    ///
    /// The serialized key keeps its historical `first_meaningful_event_timeout_ms`
    /// spelling because deployed configs (and the live-smoke fixture) already
    /// use it and `deny_unknown_fields` would reject them otherwise; the honest
    /// name is accepted as an alias so a config can be spelled either way.
    #[serde(
        rename = "first_meaningful_event_timeout_ms",
        alias = "first_visible_output_timeout_ms"
    )]
    pub first_visible_output_timeout_ms: Option<u64>,
    pub stream_idle_timeout_ms: Option<u64>,
    pub transport_cleanup_grace_ms: Option<u64>,
    pub min_viable_attempt_budget_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DispatchLayer {
    pub max_total_attempts: Option<u32>,
    pub max_attempts_per_key: Option<u32>,
    pub alternate_stream_on_transient: Option<bool>,
    pub max_transport_slots: Option<usize>,
    pub max_pending_requests: Option<usize>,
    pub retry_max_attempts: Option<u32>,
    pub retry_base_backoff_ms: Option<u64>,
    pub retry_max_backoff_ms: Option<u64>,
}

/// One provider instance, mirroring the in-process gateway vocabulary.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderLayer {
    pub id: String,
    pub provider: String,
    #[serde(default)]
    pub protocol: Option<String>,
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub credential_ref: Option<String>,
    pub model: String,
    #[serde(default)]
    pub scenario: Option<String>,
    #[serde(default)]
    pub fallback_models: Vec<String>,
    #[serde(default)]
    pub connect_timeout_ms: Option<u64>,
    #[serde(default)]
    pub first_token_timeout_ms: Option<u64>,
    #[serde(default)]
    pub idle_timeout_ms: Option<u64>,
    #[serde(default)]
    pub overall_timeout_ms: Option<u64>,
    #[serde(default)]
    pub max_output_tokens: Option<u32>,
}

/// One pool credential: identity, secret reference and quota scope.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialLayer {
    pub credential_id: String,
    pub secret_ref: String,
    pub provider_id: String,
    /// Must name a key of `quota_groups` when that section is present, so a
    /// window can never be declared for a scope no key shares.
    pub quota_group: String,
    #[serde(default)]
    pub priority: Option<u32>,
    #[serde(default)]
    pub concurrency_limit: Option<u32>,
    #[serde(default)]
    pub allowed_models: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct QuotaLayer {
    pub default_rate_limit_cooldown_ms: Option<u64>,
    pub max_rate_limit_cooldown_ms: Option<u64>,
    pub auth_quarantine_ms: Option<u64>,
    pub probe_lease_ms: Option<u64>,
}

/// WP02 cost/budget knobs. Defaults to the $20 cap and 2 in-flight requests.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct BudgetLayer {
    pub cap_usd: Option<f64>,
    pub max_inflight: Option<usize>,
    /// Optional shared durable ledger path (P02 item 5/A07). Stable and beta
    /// point at the same file so one cap authority covers both channels.
    ///
    /// Absent, the journal gets **its own file** next to the request store — a
    /// sibling `<name>.budget.db`, e.g. `.wind/router.budget.db` — created with
    /// the same WAL pragmas the journal always sets. `reserve()` opens a write
    /// transaction from async context, so sharing one SQLite file with the
    /// request store let a long write transaction there hold budget reservation
    /// for the journal's 5s busy timeout (Phase 4 H3).
    ///
    /// **Upgrading from the shared-file default?** Nothing to do: while the new
    /// file is still empty the reservations in the request store are carried over
    /// once at startup (over-counting, never under-counting) and a `tracing`
    /// warning reports the move. Stop every old process first.
    pub shared_ledger_path: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AccessLayer {
    pub mode: Option<String>,
    pub unknown_model_policy: Option<String>,
    pub pricing_ttl_ms: Option<u64>,
    #[serde(default)]
    pub authorized_paid_models: Vec<PaidModelLayer>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct PaidModelLayer {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub enabled: Option<bool>,
}

/// Gateway limits/retry/reliability knobs.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct GatewayLayer {
    pub max_input_tokens: Option<u64>,
    pub max_output_tokens: Option<u64>,
    pub max_request_duration_ms: Option<u64>,
    pub max_concurrent_requests: Option<usize>,
    pub acquire_timeout_ms: Option<u64>,
    pub max_estimated_cost_usd: Option<f64>,
    pub retry_max_attempts: Option<u32>,
    pub retry_base_backoff_ms: Option<u64>,
    pub retry_max_backoff_ms: Option<u64>,
    pub fallback_enabled: Option<bool>,
    pub buffer_events: Option<usize>,
    pub router_max_total_attempts: Option<u32>,
    pub router_max_provider_switches: Option<u32>,
    pub router_max_model_switches: Option<u32>,
    pub circuit_breaker_enabled: Option<bool>,
    pub circuit_breaker_failure_threshold: Option<u32>,
    pub circuit_breaker_window_ms: Option<u64>,
    pub circuit_breaker_cooldown_ms: Option<u64>,
    pub rate_limit_cooldown_ms: Option<u64>,
}

impl QuotaWindowLayer {
    /// The parsed window, or the validation error that explains which field is
    /// unusable. Never a default: a window that silently became "unlimited"
    /// because a field did not parse is the exact failure this gate exists to
    /// prevent.
    pub fn to_window(&self, group_id: &str) -> Result<crate::pool::QuotaWindow, String> {
        if self.window_seconds == 0 {
            return Err(format!(
                "quota_groups.{group_id}.window_seconds must be greater than 0: \
                 a zero-length window has no instant a request could ever be inside"
            ));
        }
        if self.token_ceiling == 0 {
            return Err(format!(
                "quota_groups.{group_id}.token_ceiling must be greater than 0: \
                 0 means no tokens at all, which is not a usable ceiling"
            ));
        }
        let resets_at_utc = wind_model::domain::Timestamp::parse(&self.resets_at_utc).map_err(
            |error| {
                format!(
                    "quota_groups.{group_id}.resets_at_utc {:?} is not an RFC3339 UTC instant: {error}",
                    self.resets_at_utc
                )
            },
        )?;
        Ok(crate::pool::QuotaWindow::new(
            group_id,
            self.window_seconds,
            self.token_ceiling,
            resets_at_utc,
        ))
    }
}

/// Parsed protocol of one provider instance, defaulting to the openrouter wire.
pub fn protocol_of(provider: &ProviderLayer) -> Result<ProviderProtocol, super::ProductionError> {
    let raw = provider
        .protocol
        .clone()
        .unwrap_or_else(|| "openrouter".to_string());
    ProviderProtocol::from_str(&raw).ok_or_else(|| {
        super::ProductionError::Validation(format!(
            "provider instance {} has unknown protocol {raw:?}",
            provider.id
        ))
    })
}

/// Paid-model authorizations declared in the access layer.
pub fn paid_authorizations(layer: &AccessLayer) -> Vec<PaidModelAuthorization> {
    layer
        .authorized_paid_models
        .iter()
        .filter_map(|entry| {
            Some(PaidModelAuthorization {
                provider: entry.provider.clone()?,
                model: entry.model.clone()?,
                enabled: entry.enabled.unwrap_or(true),
            })
        })
        .collect()
}
