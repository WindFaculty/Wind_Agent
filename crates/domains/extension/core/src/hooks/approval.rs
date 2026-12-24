//! Which workspace hooks the user approved, and with which content.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::{fs, io};

use serde::{Deserialize, Serialize};
use windagent_types::WorkspaceId;

/// Host-owned per-workspace approval store (`<profile>/config/hook-approvals.json`,
/// SEC-G5-003). Never read from or written to workspace configuration.
pub struct HookApprovalStore {
    pub(super) path: PathBuf,
    data: Mutex<HookApprovalsFile>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct HookApprovalsFile {
    #[serde(default)]
    workspaces: BTreeMap<String, BTreeMap<String, String>>,
}

impl HookApprovalStore {
    pub fn open(path: PathBuf) -> Self {
        let data = match fs::read_to_string(&path) {
            Ok(raw) => serde_json::from_str::<HookApprovalsFile>(&raw).unwrap_or_default(),
            Err(_) => HookApprovalsFile::default(),
        };
        Self {
            path,
            data: Mutex::new(data),
        }
    }

    #[must_use]
    pub fn get(&self, workspace_id: &WorkspaceId, hook_id: &str) -> Option<String> {
        let guard = self.data.lock().ok()?;
        guard
            .workspaces
            .get(workspace_id.as_str())
            .and_then(|hooks| hooks.get(hook_id))
            .cloned()
    }

    pub fn set(
        &self,
        workspace_id: &WorkspaceId,
        hook_id: &str,
        approved_hash: &str,
    ) -> io::Result<()> {
        let mut guard = self
            .data
            .lock()
            .map_err(|_| io::Error::other("hook approvals lock poisoned"))?;
        // Apply to a clone and publish only after the rename succeeds, so a
        // failed persist leaves the previous approved values intact.
        let mut next = guard.clone();
        next.workspaces
            .entry(workspace_id.as_str().to_string())
            .or_default()
            .insert(hook_id.to_string(), approved_hash.to_string());
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let encoded = serde_json::to_string_pretty(&next).map_err(io::Error::other)?;
        static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
        let temp = self.path.with_extension(format!(
            "json.tmp-{}-{}",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        fs::write(&temp, encoded)?;
        if let Err(error) = fs::rename(&temp, &self.path) {
            let _ = fs::remove_file(&temp);
            return Err(error);
        }
        *guard = next;
        Ok(())
    }
}
