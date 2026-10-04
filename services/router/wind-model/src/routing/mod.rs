//! Model routing policy: provider-instance selection, route candidates,
//! provider health/circuit breaking, routing budget and bounded retry backoff.
//!
//! P36 adds the cost/access layer ([`access`]): it decides *which* routes may
//! be used, while the dispatch loop decides *how* eligible routes retry and
//! fall back.

pub mod access;
pub mod backoff;
pub mod budget;
pub mod candidate;
pub mod health;
pub mod instance;
pub mod model_profile;
pub mod options;
pub mod timeouts;

pub use access::{
    ModelAccessPolicy, ModelAccessPolicyHandle, PolicySnapshot, INITIAL_POLICY_REVISION,
};
pub use backoff::{backoff_sleep, backoff_sleep_for, retry_delay_ms};
pub use budget::{AttemptLedger, BudgetRejection, RouteKey, RoutingBudgetPolicy};
pub use candidate::{CandidateAccess, RouteCandidate};
pub use health::{
    now_ms, provider_health_key, HealthEvent, HealthPolicy, HealthRecord, HealthSnapshot,
    HealthState, InMemoryProviderHealthStore, ProviderHealthStore, ProviderHealthTracker,
    RouteAvailability,
};
pub use instance::select_instance;
pub use options::provider_options_protocol;
pub use timeouts::effective_timeouts;

/// Complete routing reliability policy: health/circuit breaking plus the
/// per-request fallback budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReliabilityPolicy {
    pub health: HealthPolicy,
    pub budget: RoutingBudgetPolicy,
}
