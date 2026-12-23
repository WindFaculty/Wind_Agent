//! Last provider test result, kept across restarts in the profile.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::RwLock;

use serde::{Deserialize, Serialize};
use windagent_protocol::v3::{ProviderId, SafeU64};

/// Outcome of the last `provider.test` for one provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderProbe {
    pub provider_id: ProviderId,
    pub ok: bool,
    /// Round trip of the probe in milliseconds.
    pub latency_ms: SafeU64,
    /// Epoch milliseconds when the probe ran.
    pub tested_at_ms: SafeU64,
    /// Why it failed, in Vietnamese.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Stable error kind, such as `auth`, `rate_limited` or `timeout`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ProbeFile {
    #[serde(default)]
    providers: BTreeMap<String, ProviderProbe>,
}

/// Map of provider id to its last probe result, written to a JSON file after
/// every change. A missing or corrupt file reads as empty.
pub struct ProviderProbeStore {
    path: PathBuf,
    entries: RwLock<BTreeMap<ProviderId, ProviderProbe>>,
}

impl ProviderProbeStore {
    pub fn load(path: PathBuf) -> Self {
        let entries = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<ProbeFile>(&raw).ok())
            .map(|file| {
                file.providers
                    .into_values()
                    .map(|probe| (probe.provider_id.clone(), probe))
                    .collect()
            })
            .unwrap_or_default();
        Self {
            path,
            entries: RwLock::new(entries),
        }
    }

    pub fn get(&self, provider_id: &ProviderId) -> Option<ProviderProbe> {
        self.entries
            .read()
            .ok()
            .and_then(|entries| entries.get(provider_id).cloned())
    }

    pub fn all(&self) -> Vec<ProviderProbe> {
        self.entries
            .read()
            .map(|entries| entries.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Stores one result and writes the file at once.
    pub fn record(&self, probe: ProviderProbe) -> Result<(), String> {
        let mut entries = self
            .entries
            .write()
            .map_err(|_| "provider probe store poisoned".to_string())?;
        entries.insert(probe.provider_id.clone(), probe);
        self.save(&entries)
    }

    /// Forgets the probe result of a removed provider.
    pub fn remove(&self, provider_id: &ProviderId) {
        let Ok(mut entries) = self.entries.write() else {
            return;
        };
        if entries.remove(provider_id).is_some() {
            let _ = self.save(&entries);
        }
    }

    fn save(&self, entries: &BTreeMap<ProviderId, ProviderProbe>) -> Result<(), String> {
        let file = ProbeFile {
            providers: entries
                .iter()
                .map(|(id, probe)| (id.0.clone(), probe.clone()))
                .collect(),
        };
        let encoded = serde_json::to_string_pretty(&file).map_err(|error| error.to_string())?;
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let temp = self.path.with_extension("json.tmp");
        fs::write(&temp, encoded).map_err(|error| error.to_string())?;
        fs::rename(&temp, &self.path).map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe(provider: &str, ok: bool, latency: u64, error: Option<&str>) -> ProviderProbe {
        ProviderProbe {
            provider_id: ProviderId::from(provider),
            ok,
            latency_ms: SafeU64::new(latency),
            tested_at_ms: SafeU64::new(1_700_000_000_000),
            error: error.map(str::to_string),
            error_code: error.map(|_| "auth".to_string()),
        }
    }

    #[test]
    fn probe_results_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("provider_probes.json");
        let store = ProviderProbeStore::load(path.clone());
        assert!(store.all().is_empty());
        store.record(probe("openrouter", true, 820, None)).unwrap();
        store
            .record(probe(
                "gemini",
                false,
                2_310,
                Some("Khóa API không hợp lệ."),
            ))
            .unwrap();

        let reloaded = ProviderProbeStore::load(path);
        let openrouter = reloaded.get(&ProviderId::from("openrouter")).unwrap();
        assert!(openrouter.ok);
        assert_eq!(openrouter.latency_ms.get(), 820);
        assert_eq!(openrouter.tested_at_ms.get(), 1_700_000_000_000);
        assert_eq!(openrouter.error, None);
        let gemini = reloaded.get(&ProviderId::from("gemini")).unwrap();
        assert!(!gemini.ok);
        assert_eq!(gemini.latency_ms.get(), 2_310);
        assert_eq!(gemini.error.as_deref(), Some("Khóa API không hợp lệ."));
        assert_eq!(gemini.error_code.as_deref(), Some("auth"));
    }

    #[test]
    fn corrupt_or_missing_file_reads_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("provider_probes.json");
        assert!(ProviderProbeStore::load(path.clone()).all().is_empty());
        fs::write(&path, "{not json").unwrap();
        assert!(ProviderProbeStore::load(path).all().is_empty());
    }

    #[test]
    fn removing_a_provider_forgets_its_probe() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("provider_probes.json");
        let store = ProviderProbeStore::load(path.clone());
        store.record(probe("custom", true, 100, None)).unwrap();
        store.remove(&ProviderId::from("custom"));
        assert!(store.get(&ProviderId::from("custom")).is_none());
        assert!(ProviderProbeStore::load(path).all().is_empty());
    }
}
