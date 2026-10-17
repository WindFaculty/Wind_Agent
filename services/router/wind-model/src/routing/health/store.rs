//! Provider health persistence: records, the shared store abstraction and the
//! process-local default (P37).
//!
//! Records are keyed by [`provider_health_key`] — provider identity plus the
//! credential/account identity when the instance has one — and store
//! wall-clock milliseconds (never `Instant`), so the same record is meaningful
//! to another process. No credential value is ever stored or hashed.

use super::HealthState;
use crate::application::config::ProviderInstanceConfig;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

/// Current wall-clock time in Unix milliseconds. Wall-clock (not `Instant`)
/// because provider health is shared across processes.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// Stable, non-secret health identity for one provider instance: provider
/// identity plus the credential/account identity when configured. Two worker
/// processes that share `provider + credential_ref` therefore share one health
/// record even when their instance ids differ.
pub fn provider_health_key(instance: &ProviderInstanceConfig) -> String {
    match instance.credential_ref.as_ref() {
        Some(reference) => format!("{}|credential:{}", instance.provider_id, reference.name()),
        None => format!("{}|instance:{}", instance.provider_id, instance.instance_id),
    }
}

/// One persisted health record. Pure data: safe to write to a shared local
/// store, never contains credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthRecord {
    pub state: HealthState,
    pub consecutive_failures: u32,
    pub window_started_ms: Option<u64>,
    pub last_failure_at_ms: Option<u64>,
    pub cooldown_until_ms: Option<u64>,
    pub probes_in_flight: u32,
    /// Consecutive rate limits observed without a provider `Retry-After` hint;
    /// drives the adaptive cooldown escalation (P37).
    pub rate_limit_streak: u32,
}

impl HealthRecord {
    pub const fn healthy() -> Self {
        Self {
            state: HealthState::Healthy,
            consecutive_failures: 0,
            window_started_ms: None,
            last_failure_at_ms: None,
            cooldown_until_ms: None,
            probes_in_flight: 0,
            rate_limit_streak: 0,
        }
    }
}

impl Default for HealthRecord {
    fn default() -> Self {
        Self::healthy()
    }
}

/// Durable/shared storage for provider health records.
///
/// Implementations must make [`ProviderHealthStore::update`] atomic: two
/// workers must never both acquire the single half-open probe of a cooling
/// provider. The default implementation is a non-atomic load/store pair for
/// simple foreign stores; [`InMemoryProviderHealthStore`] and the SQLite store
/// override it with their own synchronization.
pub trait ProviderHealthStore: Send + Sync + std::fmt::Debug {
    fn load(&self, key: &str) -> Option<HealthRecord>;
    fn store(&self, key: &str, record: &HealthRecord);
    fn remove(&self, key: &str);
    fn keys(&self) -> Vec<String>;

    /// Unix milliseconds of the last write to `key`, when the store records it.
    ///
    /// `None` means the store cannot date the record -- a reader must not
    /// substitute a clock reading and present it as an observation time.
    fn updated_at(&self, _key: &str) -> Option<u64> {
        None
    }

    /// Read-modify-write one record. The closure returns the replacement
    /// record, or `None` to delete the key.
    fn update(
        &self,
        key: &str,
        apply: &mut dyn FnMut(Option<&HealthRecord>) -> Option<HealthRecord>,
    ) -> Option<HealthRecord> {
        let current = self.load(key);
        match apply(current.as_ref()) {
            Some(record) => {
                self.store(key, &record);
                Some(record)
            }
            None => {
                self.remove(key);
                None
            }
        }
    }
}

/// Process-local store; the default when no shared store is injected.
#[derive(Debug, Default)]
pub struct InMemoryProviderHealthStore {
    entries: Mutex<BTreeMap<String, HealthRecord>>,
}

impl InMemoryProviderHealthStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, HealthRecord>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl ProviderHealthStore for InMemoryProviderHealthStore {
    fn load(&self, key: &str) -> Option<HealthRecord> {
        self.lock().get(key).copied()
    }

    fn store(&self, key: &str, record: &HealthRecord) {
        self.lock().insert(key.to_string(), *record);
    }

    fn remove(&self, key: &str) {
        self.lock().remove(key);
    }

    fn keys(&self) -> Vec<String> {
        self.lock().keys().cloned().collect()
    }

    fn update(
        &self,
        key: &str,
        apply: &mut dyn FnMut(Option<&HealthRecord>) -> Option<HealthRecord>,
    ) -> Option<HealthRecord> {
        let mut entries = self.lock();
        let next = apply(entries.get(key));
        match next {
            Some(record) => {
                entries.insert(key.to_string(), record);
                Some(record)
            }
            None => {
                entries.remove(key);
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{CredentialReference, ProviderInstanceId};

    fn instance(id: &str, provider: &str, credential_ref: Option<&str>) -> ProviderInstanceConfig {
        ProviderInstanceConfig {
            instance_id: ProviderInstanceId::new(id),
            provider_id: provider.to_string(),
            protocol: crate::catalog::ProviderProtocol::Scripted,
            endpoint: None,
            credential_ref: credential_ref
                .map(CredentialReference::parse)
                .transpose()
                .unwrap(),
            model_id: "m".to_string(),
            fallback_model_ids: Vec::new(),
            timeouts: crate::domain::RequestTimeouts::default(),
            max_output_tokens: None,
        }
    }

    #[test]
    fn health_key_is_provider_plus_account_and_never_a_secret() {
        let key = provider_health_key(&instance(
            "worker-a",
            "openrouter",
            Some("env://OPENROUTER_API_KEY"),
        ));
        assert_eq!(key, "openrouter|credential:OPENROUTER_API_KEY");
        // Two different instance ids sharing one credential share one key.
        let same_account = provider_health_key(&instance(
            "worker-b",
            "openrouter",
            Some("env://OPENROUTER_API_KEY"),
        ));
        assert_eq!(key, same_account);
        // A different provider or a different account never shares state.
        assert_ne!(
            key,
            provider_health_key(&instance("worker-c", "openrouter", Some("env://OTHER_KEY")))
        );
        assert_ne!(
            key,
            provider_health_key(&instance(
                "worker-d",
                "kira",
                Some("env://OPENROUTER_API_KEY")
            ))
        );
        // No credential: the instance identity is the account identity.
        assert_eq!(
            provider_health_key(&instance("solo", "scripted", None)),
            "scripted|instance:solo"
        );
    }

    #[test]
    fn record_roundtrips_through_serde() {
        let record = HealthRecord {
            state: HealthState::RateLimited,
            consecutive_failures: 2,
            window_started_ms: Some(1_000),
            last_failure_at_ms: Some(1_500),
            cooldown_until_ms: Some(2_000),
            probes_in_flight: 1,
            rate_limit_streak: 3,
        };
        let raw = serde_json::to_string(&record).unwrap();
        let parsed: HealthRecord = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed, record);
        assert!(raw.contains("\"rate_limited\""));
    }
}
