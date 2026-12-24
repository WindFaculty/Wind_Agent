//! Persisted "always allow" MCP tool approvals keyed by
//! `(server, tool, schema_hash)` at `<profile>/config/mcp-approvals.json`
//! (DES-G5-107, SEC-G5-004).

use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
    sync::Mutex,
};

use serde::{Deserialize, Serialize};
use windagent_extension_api::McpApprovalKey;

const APPROVALS_FILE: &str = "mcp-approvals.json";

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredApproval {
    server: String,
    tool: String,
    schema_hash: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredApprovalsFile {
    #[serde(default)]
    approvals: Vec<StoredApproval>,
}

/// Thread-safe, profile-persisted store of remembered MCP tool approvals.
///
/// Disabling or removing a server does not erase entries (SEC-G5-004); if the
/// server is re-enabled and exposes the same schema hash, the approval remains
/// valid. Any schema change yields a different `schema_hash`, forcing a fresh
/// prompt.
pub struct McpApprovalStore {
    path: PathBuf,
    entries: Mutex<HashSet<McpApprovalKey>>,
}

impl McpApprovalStore {
    /// Opens or creates the approval store under `config_dir/mcp-approvals.json`.
    pub fn open(config_dir: &Path) -> Self {
        let path = config_dir.join(APPROVALS_FILE);
        let entries = load_approvals(&path);
        Self {
            path,
            entries: Mutex::new(entries),
        }
    }

    /// Returns whether `(server, tool, schema_hash)` is remembered.
    #[must_use]
    pub fn is_approved(&self, key: &McpApprovalKey) -> bool {
        self.entries
            .lock()
            .map(|entries| entries.contains(key))
            .unwrap_or(false)
    }

    /// Returns a snapshot of all remembered keys for `Rules::approved_mcp_tools`.
    #[must_use]
    pub fn snapshot(&self) -> HashSet<McpApprovalKey> {
        self.entries
            .lock()
            .map(|entries| entries.clone())
            .unwrap_or_default()
    }

    /// Records a remembered approval and persists it atomically. The lock is
    /// held across the save so concurrent writers cannot persist stale sets.
    pub fn remember(&self, key: McpApprovalKey) -> io::Result<()> {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        entries.insert(key);
        save_approvals(&self.path, &entries)
    }

    /// Removes a specific remembered approval and persists the update.
    pub fn revoke(&self, key: &McpApprovalKey) -> io::Result<bool> {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let removed = entries.remove(key);
        if removed {
            save_approvals(&self.path, &entries)?;
        }
        Ok(removed)
    }
}

fn load_approvals(path: &Path) -> HashSet<McpApprovalKey> {
    let Ok(raw) = fs::read_to_string(path) else {
        return HashSet::new();
    };
    let Ok(parsed) = serde_json::from_str::<StoredApprovalsFile>(&raw) else {
        return HashSet::new();
    };
    parsed
        .approvals
        .into_iter()
        .map(|entry| McpApprovalKey {
            server: entry.server,
            tool: entry.tool,
            schema_hash: entry.schema_hash,
        })
        .collect()
}

fn save_approvals(path: &Path, entries: &HashSet<McpApprovalKey>) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut list: Vec<StoredApproval> = entries
        .iter()
        .map(|entry| StoredApproval {
            server: entry.server.clone(),
            tool: entry.tool.clone(),
            schema_hash: entry.schema_hash.clone(),
        })
        .collect();
    list.sort_by(|a, b| {
        (&a.server, &a.tool, &a.schema_hash).cmp(&(&b.server, &b.tool, &b.schema_hash))
    });
    let payload = serde_json::to_string_pretty(&StoredApprovalsFile { approvals: list })
        .map_err(io::Error::other)?;
    static TMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let unique = TMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("json.{}.{unique}.tmp", std::process::id()));
    fs::write(&tmp, payload)?;
    fs::rename(tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_approvals_and_invalidates_on_schema_change() {
        let temp = tempfile::tempdir().unwrap();
        let store = McpApprovalStore::open(temp.path());
        let key_v1 = McpApprovalKey {
            server: "srv".into(),
            tool: "write_item".into(),
            schema_hash: "hash-v1".into(),
        };
        let key_v2 = McpApprovalKey {
            server: "srv".into(),
            tool: "write_item".into(),
            schema_hash: "hash-v2".into(),
        };

        assert!(!store.is_approved(&key_v1));
        store.remember(key_v1.clone()).unwrap();
        assert!(store.is_approved(&key_v1));
        assert!(!store.is_approved(&key_v2));

        // Reload from disk.
        let reloaded = McpApprovalStore::open(temp.path());
        assert!(reloaded.is_approved(&key_v1));
        assert!(!reloaded.is_approved(&key_v2));

        assert!(reloaded.revoke(&key_v1).unwrap());
        assert!(!reloaded.is_approved(&key_v1));
    }
}
