//! Gateway configuration: provider instances (protocol, endpoint, credential
//! reference) and hard limits. No plaintext credential is accepted here; only
//! a [`CredentialReference`]. Moved from `wind-model-gateway` at P05.

use crate::catalog::ProviderProtocol;
use crate::domain::{CredentialReference, ProviderInstanceId, RequestTimeouts};
use crate::routing::{ModelAccessPolicy, ReliabilityPolicy, RoutingBudgetPolicy};
use std::collections::BTreeMap;

/// One configured provider instance. Multiple instances of the same provider
/// may target different accounts/endpoints/credentials.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderInstanceConfig {
    pub instance_id: ProviderInstanceId,
    pub provider_id: String,
    pub protocol: ProviderProtocol,
    pub endpoint: Option<String>,
    /// `secret://name` or `env://VAR`; never plaintext.
    pub credential_ref: Option<CredentialReference>,
    /// Pinned catalog model id or alias for this instance.
    pub model_id: String,
    /// Ordered fallback candidates (catalog model ids/aliases).
    pub fallback_model_ids: Vec<String>,
    pub timeouts: RequestTimeouts,
    pub max_output_tokens: Option<u32>,
}

/// Hard limits applied before any network call (G03 §76/§77).
#[derive(Debug, Clone, PartialEq)]
pub struct GatewayLimits {
    pub max_input_tokens: Option<u64>,
    pub max_output_tokens: Option<u64>,
    pub max_request_duration_ms: u64,
    pub max_concurrent_requests: usize,
    pub acquire_timeout_ms: u64,
    pub max_estimated_cost_usd: Option<f64>,
}

impl Default for GatewayLimits {
    fn default() -> Self {
        Self {
            max_input_tokens: Some(100_000),
            max_output_tokens: Some(16_384),
            max_request_duration_ms: 120_000,
            max_concurrent_requests: 2,
            acquire_timeout_ms: 5_000,
            max_estimated_cost_usd: None,
        }
    }
}

/// Bounded same-route retry policy. Only failures whose canonical kind permits
/// a same-route retry (and which are marked retryable) are retried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Maximum physical attempts on one route (1 = no same-route retry). This
    /// replaces the old "retry every retryable error on the same candidate"
    /// behavior: the attempt ceiling is unchanged, but which failures consume
    /// it is now driven by the canonical failure kind.
    pub max_attempts: u32,
    pub base_backoff_ms: u64,
    pub max_backoff_ms: u64,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 2,
            base_backoff_ms: 25,
            max_backoff_ms: 250,
        }
    }
}

/// Full gateway configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct GatewayConfig {
    pub instances: Vec<ProviderInstanceConfig>,
    pub default_instance_id: Option<String>,
    pub limits: GatewayLimits,
    pub retry: RetryPolicy,
    pub fallback_enabled: bool,
    /// Bounded adapter->gateway channel capacity (events).
    pub buffer_events: usize,
    /// Provider health, circuit breaker and per-request routing budget.
    pub reliability: ReliabilityPolicy,
    /// P36 cost/access policy: which models may enter the candidate list.
    /// The reliability loop never bypasses it.
    pub access: ModelAccessPolicy,
}

impl GatewayConfig {
    pub fn instances_by_id(&self) -> BTreeMap<String, ProviderInstanceConfig> {
        self.instances
            .iter()
            .map(|instance| (instance.instance_id.to_string(), instance.clone()))
            .collect()
    }

    /// Routing budget policy with a single source of truth: the same-route
    /// attempt cap always comes from `retry.max_attempts`; the router budget
    /// comes from `reliability.budget`.
    pub fn routing_budget(&self) -> RoutingBudgetPolicy {
        self.reliability.budget
    }
}
