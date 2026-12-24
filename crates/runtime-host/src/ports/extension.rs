//! The host side of the extension domain: answers its trait with the host's
//! settings, workspaces, sessions, audit, work store and notifications.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock, Weak};

use futures_util::future::BoxFuture;
use serde_json::Value;
use windagent_audit::{AuditKind, AuditRecord};
use windagent_extension::{ExtensionAudit, ExtensionHost, McpServersChange, SkillSettingChange};
use windagent_extension_api::{
    HooksSettings, McpServerConfig, SkillSource, SkillStateEntry, SkillsChangedNotification,
    SkillsSettings,
};
use windagent_setting_api::HostSettings;
use windagent_types::{EmployeeId, ErrorCode, WorkspaceId};

use crate::sessions::Sessions;

/// Sessions hold the extension domain, so the way back is weak and is filled in
/// once they exist. Without them there is nothing to answer about.
#[derive(Default)]
pub(crate) struct ExtensionPort(OnceLock<Weak<Sessions>>);

impl ExtensionPort {
    pub(crate) fn attach(&self, sessions: &Arc<Sessions>) {
        let _ = self.0.set(Arc::downgrade(sessions));
    }

    fn sessions(&self) -> Option<Arc<Sessions>> {
        self.0.get()?.upgrade()
    }

    fn require(&self) -> Result<Arc<Sessions>, ErrorCode> {
        self.sessions().ok_or(ErrorCode::Internal)
    }
}

impl ExtensionHost for ExtensionPort {
    fn skills_settings(&self) -> Option<SkillsSettings> {
        self.sessions()?.settings_snapshot().skills
    }

    fn workspace_root(&self, workspace_id: &WorkspaceId) -> Option<PathBuf> {
        let state = self.sessions()?;
        if let Some(actor) = state.workspace(workspace_id) {
            return Some(actor.workspace.display_root().to_path_buf());
        }
        state
            .record(workspace_id)
            .map(|record| PathBuf::from(record.root))
    }

    fn known_workspace_roots(&self) -> Vec<PathBuf> {
        let Some(state) = self.sessions() else {
            return Vec::new();
        };
        let mut roots = open_roots(&state);
        for record in state.records() {
            let path = PathBuf::from(record.root);
            if !roots.contains(&path) {
                roots.push(path);
            }
        }
        roots
    }

    fn update_skills_settings<'a>(
        &'a self,
        change: SkillSettingChange,
    ) -> BoxFuture<'a, Result<(), ErrorCode>> {
        Box::pin(async move {
            let state = &self.require()?;
            let _guard = state.settings_lock.lock().await;
            let mut settings = state.settings_snapshot();
            match change {
                SkillSettingChange::Set {
                    name,
                    source,
                    workspace_id,
                    enabled,
                } => {
                    let skills_settings = settings.skills.get_or_insert_with(Default::default);
                    upsert_skill_state(
                        &mut skills_settings.states,
                        &name,
                        source,
                        workspace_id,
                        enabled,
                    );
                    save(state, settings.clone())?;
                }
                SkillSettingChange::RemoveProfile { name } => {
                    if let Some(skills_settings) = settings.skills.as_mut() {
                        let before = skills_settings.states.len();
                        skills_settings.states.retain(|entry| {
                            !(entry.name == name && entry.source == SkillSource::Profile)
                        });
                        if skills_settings.states.len() != before {
                            save(state, settings.clone())?;
                        }
                    }
                }
            }
            sync_session_skills(state, settings.skills.clone());
            Ok(())
        })
    }

    fn invalidate_skills(&self) {
        if let Some(state) = self.sessions() {
            invalidate_all_session_skills(&state);
        }
    }

    fn skills_changed<'a>(&'a self, workspace_ids: Option<&'a [WorkspaceId]>) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let Some(state) = &self.sessions() else {
                return;
            };
            match workspace_ids {
                Some(ids) => notify_skills_changed_for(state, ids).await,
                None => notify_all_workspaces_skills_changed(state).await,
            }
        })
    }

    fn notify_skills_changed<'a>(&'a self, workspace_id: &'a WorkspaceId) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Some(state) = self.sessions() {
                state
                    .events
                    .emit(SkillsChangedNotification {
                        workspace_id: workspace_id.clone(),
                    })
                    .await;
            }
        })
    }

    fn open_workspace_roots(&self) -> Vec<PathBuf> {
        self.sessions()
            .map(|state| open_roots(&state))
            .unwrap_or_default()
    }

    fn hooks_settings(&self) -> Option<HooksSettings> {
        self.sessions()?.settings_snapshot().hooks
    }

    fn switch_hook(&self, key: String, enabled: bool) -> BoxFuture<'_, Result<(), ErrorCode>> {
        Box::pin(async move {
            let state = self.require()?;
            let _guard = state.settings_lock.lock().await;
            let mut settings = state.settings_snapshot();
            let hooks = settings.hooks.get_or_insert_with(Default::default);
            hooks.disabled.retain(|entry| entry != &key);
            if !enabled {
                hooks.disabled.push(key);
            }
            save(&state, settings)
        })
    }

    fn mcp_servers(&self) -> Vec<McpServerConfig> {
        self.sessions()
            .and_then(|state| state.settings_snapshot().mcp_servers)
            .unwrap_or_default()
    }

    fn change_mcp_servers(&self, change: McpServersChange) -> BoxFuture<'_, Result<(), ErrorCode>> {
        Box::pin(async move {
            let state = self.require()?;
            let _guard = state.settings_lock.lock().await;
            let mut settings = state.settings_snapshot();
            let servers = settings.mcp_servers.get_or_insert_with(Vec::new);
            match change {
                McpServersChange::Remove(id) => servers.retain(|server| server.id != id),
                McpServersChange::Put(changed) => {
                    for server in changed {
                        match servers.iter_mut().find(|known| known.id == server.id) {
                            Some(known) => *known = server,
                            None => servers.push(server),
                        }
                    }
                    crate::settings_check::validate_settings(&settings)
                        .map_err(|_| ErrorCode::InvalidParams)?;
                }
            }
            let servers = settings.mcp_servers.clone().unwrap_or_default();
            save(&state, settings)?;
            state.extension.mcp().sync_configs(&servers).await;
            state.refresh_sessions_mcp().await;
            Ok(())
        })
    }

    fn refresh_mcp_sessions(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if let Some(state) = self.sessions() {
                state.refresh_sessions_mcp().await;
            }
        })
    }

    fn audit(&self, kind: ExtensionAudit, data: Value) {
        let Some(state) = self.sessions() else {
            return;
        };
        let kind = match kind {
            ExtensionAudit::Skill => AuditKind::Skill,
            ExtensionAudit::Hook => AuditKind::Hook,
            ExtensionAudit::Process => AuditKind::Process,
        };
        let _ = state.audit.append(AuditRecord::new(kind, data));
    }

    fn employee_exists(&self, employee_id: &EmployeeId) -> Result<bool, ErrorCode> {
        self.require()?
            .work
            .company()
            .get_employee(employee_id)
            .map(|employee| employee.is_some())
            .map_err(|_| ErrorCode::Internal)
    }

    fn has_passing_eval_run(
        &self,
        employee_id: &EmployeeId,
        version: &str,
    ) -> Result<bool, ErrorCode> {
        self.require()?
            .work
            .company()
            .has_passing_eval_run(employee_id, version)
            .map_err(|_| ErrorCode::Internal)
    }
}

fn open_roots(state: &Sessions) -> Vec<PathBuf> {
    state
        .workspaces
        .read()
        .map(|map| {
            map.values()
                .map(|actor| actor.workspace.display_root().to_path_buf())
                .collect()
        })
        .unwrap_or_default()
}

/// Writes the settings and puts them in force. The caller holds the lock.
fn save(state: &Sessions, settings: HostSettings) -> Result<(), ErrorCode> {
    crate::base::settings::save_settings(&state.profile_root, &settings)
        .map_err(|_| ErrorCode::Internal)?;
    if let Ok(mut slot) = state.settings.write() {
        *slot = settings;
    }
    Ok(())
}

fn upsert_skill_state(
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

pub(crate) fn sync_session_skills(state: &Sessions, skills: Option<SkillsSettings>) {
    let sessions: Vec<Arc<crate::sessions::SessionActor>> = state
        .sessions
        .read()
        .map(|map| map.values().cloned().collect())
        .unwrap_or_default();
    for actor in sessions {
        actor.session.set_skills_settings(skills.clone());
    }
}

pub(crate) fn invalidate_all_session_skills(state: &Sessions) {
    let sessions: Vec<Arc<crate::sessions::SessionActor>> = state
        .sessions
        .read()
        .map(|map| map.values().cloned().collect())
        .unwrap_or_default();
    for actor in sessions {
        actor.session.invalidate_skills();
    }
}

pub(crate) async fn notify_skills_changed_for(state: &Sessions, workspace_ids: &[WorkspaceId]) {
    invalidate_all_session_skills(state);
    for workspace_id in workspace_ids {
        state
            .events
            .emit(SkillsChangedNotification {
                workspace_id: workspace_id.clone(),
            })
            .await;
    }
}

pub(crate) async fn notify_all_workspaces_skills_changed(state: &Sessions) {
    let workspace_ids: Vec<WorkspaceId> = state
        .workspaces
        .read()
        .map(|map| map.keys().cloned().collect())
        .unwrap_or_default();
    notify_skills_changed_for(state, &workspace_ids).await;
}
