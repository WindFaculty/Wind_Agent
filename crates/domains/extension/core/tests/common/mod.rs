//! A fake host for extension domain tests: settings in memory, folders on disk
//! and answers to the host questions the domain asks.

#![allow(dead_code)]

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use serde_json::Value;
use windagent_disk::ProfileRoot;
use windagent_extension::mcp::credentials::MemoryMcpCredentialStore;
use windagent_extension::{
    Extension, ExtensionAudit, ExtensionHost, ExtensionParts, McpServersChange, SkillManager,
    SkillSettingChange,
};
use windagent_extension_api::{
    HooksSettings, McpServerConfig, SkillSource, SkillStateEntry, SkillsSettings,
};
use windagent_platform::supervisor::ProcessSupervisor;
use windagent_types::{EmployeeId, ErrorCode, Profile, WorkspaceId};

pub struct FakeHost {
    pub profile_root: ProfileRoot,
    settings: Mutex<Option<SkillsSettings>>,
    pub hooks: Mutex<HooksSettings>,
    pub mcp: Mutex<Vec<McpServerConfig>>,
    pub mcp_refreshes: AtomicUsize,
    workspaces: Mutex<HashMap<WorkspaceId, PathBuf>>,
    pub setting_changes: Mutex<Vec<SkillSettingChange>>,
    pub invalidations: AtomicUsize,
    pub changed_calls: Mutex<Vec<Option<Vec<WorkspaceId>>>>,
    pub notified: Mutex<Vec<WorkspaceId>>,
    pub audits: Mutex<Vec<(ExtensionAudit, Value)>>,
    employees: Mutex<HashSet<String>>,
    passing: Mutex<HashSet<(String, String)>>,
}

impl FakeHost {
    pub fn new(profile_root: ProfileRoot) -> Arc<Self> {
        Arc::new(Self {
            profile_root,
            settings: Mutex::new(None),
            hooks: Mutex::default(),
            mcp: Mutex::default(),
            mcp_refreshes: AtomicUsize::new(0),
            workspaces: Mutex::new(HashMap::new()),
            setting_changes: Mutex::new(Vec::new()),
            invalidations: AtomicUsize::new(0),
            changed_calls: Mutex::new(Vec::new()),
            notified: Mutex::new(Vec::new()),
            audits: Mutex::new(Vec::new()),
            employees: Mutex::new(HashSet::new()),
            passing: Mutex::new(HashSet::new()),
        })
    }

    pub fn open(self: &Arc<Self>) -> Arc<Extension> {
        let db = windagent_db::Db::open(self.profile_root.library_db()).expect("open database");
        Extension::open(ExtensionParts {
            db: Arc::new(db),
            profile: Profile::Dev,
            profile_root: self.profile_root.clone(),
            host: self.clone(),
            skills: SkillManager::new(self.profile_root.clone()),
            supervisor: Arc::new(ProcessSupervisor::new()),
            credentials: Arc::new(MemoryMcpCredentialStore::new()),
            mcp_servers: self.mcp_servers(),
        })
        .expect("open extension")
    }

    pub fn add_workspace(&self, id: &str, root: PathBuf) -> WorkspaceId {
        let id = WorkspaceId::from(id);
        self.workspaces.lock().unwrap().insert(id.clone(), root);
        id
    }

    pub fn add_employee(&self, id: &str) {
        self.employees.lock().unwrap().insert(id.to_string());
    }

    pub fn add_passing_eval(&self, id: &str, version: &str) {
        self.passing
            .lock()
            .unwrap()
            .insert((id.to_string(), version.to_string()));
    }

    pub fn skills_settings(&self) -> Option<SkillsSettings> {
        self.settings.lock().unwrap().clone()
    }

    pub fn set_skills_settings(&self, settings: Option<SkillsSettings>) {
        *self.settings.lock().unwrap() = settings;
    }
}

fn upsert_state(
    states: &mut Vec<SkillStateEntry>,
    name: &str,
    source: SkillSource,
    workspace_id: Option<WorkspaceId>,
    enabled: bool,
) {
    if let Some(existing) = states.iter_mut().find(|entry| {
        entry.name == name && entry.source == source && entry.workspace_id == workspace_id
    }) {
        existing.enabled = enabled;
    } else {
        states.push(SkillStateEntry {
            name: name.to_string(),
            source,
            workspace_id,
            enabled,
        });
    }
}

impl ExtensionHost for FakeHost {
    fn skills_settings(&self) -> Option<SkillsSettings> {
        self.settings.lock().unwrap().clone()
    }

    fn workspace_root(&self, workspace_id: &WorkspaceId) -> Option<PathBuf> {
        self.workspaces.lock().unwrap().get(workspace_id).cloned()
    }

    fn known_workspace_roots(&self) -> Vec<PathBuf> {
        self.workspaces.lock().unwrap().values().cloned().collect()
    }

    fn update_skills_settings<'a>(
        &'a self,
        change: SkillSettingChange,
    ) -> BoxFuture<'a, Result<(), ErrorCode>> {
        Box::pin(async move {
            self.setting_changes.lock().unwrap().push(change.clone());
            let mut guard = self.settings.lock().unwrap();
            let settings = guard.get_or_insert_with(Default::default);
            match change {
                SkillSettingChange::Set {
                    name,
                    source,
                    workspace_id,
                    enabled,
                } => upsert_state(&mut settings.states, &name, source, workspace_id, enabled),
                SkillSettingChange::RemoveProfile { name } => {
                    settings.states.retain(|entry| {
                        !(entry.name == name && entry.source == SkillSource::Profile)
                    });
                }
            }
            Ok(())
        })
    }

    fn invalidate_skills(&self) {
        self.invalidations.fetch_add(1, Ordering::SeqCst);
    }

    fn skills_changed<'a>(&'a self, workspace_ids: Option<&'a [WorkspaceId]>) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.invalidate_skills();
            self.changed_calls
                .lock()
                .unwrap()
                .push(workspace_ids.map(<[WorkspaceId]>::to_vec));
        })
    }

    fn notify_skills_changed<'a>(&'a self, workspace_id: &'a WorkspaceId) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.notified.lock().unwrap().push(workspace_id.clone());
        })
    }

    fn open_workspace_roots(&self) -> Vec<PathBuf> {
        self.known_workspace_roots()
    }

    fn hooks_settings(&self) -> Option<HooksSettings> {
        Some(self.hooks.lock().unwrap().clone())
    }

    fn switch_hook(&self, key: String, enabled: bool) -> BoxFuture<'_, Result<(), ErrorCode>> {
        let mut hooks = self.hooks.lock().unwrap();
        hooks.disabled.retain(|entry| entry != &key);
        if !enabled {
            hooks.disabled.push(key);
        }
        Box::pin(async { Ok(()) })
    }

    fn mcp_servers(&self) -> Vec<McpServerConfig> {
        self.mcp.lock().unwrap().clone()
    }

    fn change_mcp_servers(&self, change: McpServersChange) -> BoxFuture<'_, Result<(), ErrorCode>> {
        let mut servers = self.mcp.lock().unwrap();
        match change {
            McpServersChange::Put(changed) => {
                for server in changed {
                    servers.retain(|known| known.id != server.id);
                    servers.push(server);
                }
            }
            McpServersChange::Remove(id) => servers.retain(|known| known.id != id),
        }
        Box::pin(async { Ok(()) })
    }

    fn refresh_mcp_sessions(&self) -> BoxFuture<'_, ()> {
        self.mcp_refreshes.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {})
    }

    fn audit(&self, kind: ExtensionAudit, data: Value) {
        self.audits.lock().unwrap().push((kind, data));
    }

    fn employee_exists(&self, employee_id: &EmployeeId) -> Result<bool, ErrorCode> {
        Ok(self
            .employees
            .lock()
            .unwrap()
            .contains(employee_id.as_str()))
    }

    fn has_passing_eval_run(
        &self,
        employee_id: &EmployeeId,
        version: &str,
    ) -> Result<bool, ErrorCode> {
        Ok(self
            .passing
            .lock()
            .unwrap()
            .contains(&(employee_id.as_str().to_string(), version.to_string())))
    }
}
