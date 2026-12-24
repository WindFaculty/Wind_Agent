//! The host side of the extension domain: answers its trait with the host's
//! settings, workspaces, sessions, audit, work store and notifications.

use std::path::PathBuf;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::Value;
use windagent_extension::{ExtensionAudit, ExtensionHost, SkillSettingChange};
use windagent_extension_api::{SkillSource, SkillStateEntry, SkillsSettings};
use windagent_protocol::v3::SkillsChangedNotification;
use windagent_store::{AuditKind, AuditRecord};
use windagent_types::{EmployeeId, ErrorCode, WorkspaceId};

use crate::sessions::Sessions;
use crate::vm::Machines;

pub(crate) struct ExtensionPort(pub(crate) Arc<Machines>);

impl ExtensionHost for ExtensionPort {
    fn skills_settings(&self) -> Option<SkillsSettings> {
        self.0.settings_snapshot().skills
    }

    fn workspace_root(&self, workspace_id: &WorkspaceId) -> Option<PathBuf> {
        if let Some(actor) = self.0.workspace(workspace_id) {
            return Some(actor.workspace.display_root().to_path_buf());
        }
        self.0
            .record(workspace_id)
            .map(|record| PathBuf::from(record.root))
    }

    fn known_workspace_roots(&self) -> Vec<PathBuf> {
        let mut roots: Vec<PathBuf> = self
            .0
            .workspaces
            .read()
            .map(|map| {
                map.values()
                    .map(|actor| actor.workspace.display_root().to_path_buf())
                    .collect()
            })
            .unwrap_or_default();
        for record in self.0.records() {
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
            let state = &self.0;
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
                    crate::base::settings::save_settings(&state.profile_root, &settings)
                        .map_err(|_| ErrorCode::Internal)?;
                    if let Ok(mut slot) = state.settings.write() {
                        *slot = settings.clone();
                    }
                }
                SkillSettingChange::RemoveProfile { name } => {
                    if let Some(skills_settings) = settings.skills.as_mut() {
                        let before = skills_settings.states.len();
                        skills_settings.states.retain(|entry| {
                            !(entry.name == name && entry.source == SkillSource::Profile)
                        });
                        if skills_settings.states.len() != before {
                            crate::base::settings::save_settings(&state.profile_root, &settings)
                                .map_err(|_| ErrorCode::Internal)?;
                            if let Ok(mut slot) = state.settings.write() {
                                *slot = settings.clone();
                            }
                        }
                    }
                }
            }
            sync_session_skills(state, settings.skills.clone());
            Ok(())
        })
    }

    fn invalidate_skills(&self) {
        invalidate_all_session_skills(&self.0);
    }

    fn skills_changed<'a>(&'a self, workspace_ids: Option<&'a [WorkspaceId]>) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let state = &self.0;
            match workspace_ids {
                Some(ids) => notify_skills_changed_for(state, ids).await,
                None => notify_all_workspaces_skills_changed(state).await,
            }
        })
    }

    fn notify_skills_changed<'a>(&'a self, workspace_id: &'a WorkspaceId) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Some(notifier) = self.0.notifier() {
                notifier
                    .notify_skills_changed(SkillsChangedNotification {
                        workspace_id: workspace_id.clone(),
                    })
                    .await;
            }
        })
    }

    fn audit(&self, kind: ExtensionAudit, data: Value) {
        let kind = match kind {
            ExtensionAudit::Skill => AuditKind::Skill,
            ExtensionAudit::Hook => AuditKind::Hook,
            ExtensionAudit::Process => AuditKind::Process,
        };
        let _ = self.0.audit.append(AuditRecord::new(kind, data));
    }

    fn employee_exists(&self, employee_id: &EmployeeId) -> Result<bool, ErrorCode> {
        self.0
            .work
            .get_employee(employee_id)
            .map(|employee| employee.is_some())
            .map_err(|_| ErrorCode::Internal)
    }

    fn has_passing_eval_run(
        &self,
        employee_id: &EmployeeId,
        version: &str,
    ) -> Result<bool, ErrorCode> {
        self.0
            .work
            .has_passing_eval_run(employee_id, version)
            .map_err(|_| ErrorCode::Internal)
    }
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
    let Some(notifier) = state.notifier() else {
        return;
    };
    for workspace_id in workspace_ids {
        notifier
            .notify_skills_changed(SkillsChangedNotification {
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
