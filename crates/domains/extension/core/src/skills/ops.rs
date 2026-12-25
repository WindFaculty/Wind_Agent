//! Skill operations behind `skills/*` (v3) and `skill.*` (v4): discovery,
//! staged install, authored skills, versions, restore and employee bindings.

use std::path::Path;

use serde_json::json;
use windagent_clock::now_ms;
use windagent_extension_api::{
    SkillBinding, SkillInstallPreview, SkillSource, SkillSummary, SkillVersion,
};
use windagent_types::{EmployeeId, ErrorCode, Failure, WorkspaceId};

use super::store::SkillRestoreOutcome;
use crate::Extension;
use crate::host::{ExtensionAudit, SkillSettingChange};
use windagent_skill::discover_skills;
use windagent_skill::{SKILL_FILE_NAME, validate_skill_name};
use windagent_text::sha256_hex;

impl Extension {
    /// A session is being wired to a workspace; tells listeners once when its
    /// skill folders changed since the last observation.
    pub async fn workspace_skills_changed(
        &self,
        workspace_id: &WorkspaceId,
        workspace_root: &Path,
    ) {
        if self
            .skills
            .check_workspace_changed(workspace_id, workspace_root)
        {
            self.host.notify_skills_changed(workspace_id).await;
        }
    }

    /// Skills visible from one workspace, in discovery order.
    pub async fn list_skills(&self, workspace_id: &WorkspaceId) -> Vec<SkillSummary> {
        let workspace_root = self.host.workspace_root(workspace_id);
        if let Some(root) = &workspace_root
            && self.skills.check_workspace_changed(workspace_id, root)
        {
            let ids = [workspace_id.clone()];
            self.host.skills_changed(Some(&ids)).await;
        }

        let settings = self.host.skills_settings();
        let discovery = discover_skills(
            workspace_root.as_deref(),
            Some(workspace_id),
            &self.profile_root,
            settings.as_ref(),
        );

        for shadowed in discovery.shadowed_entries() {
            self.host.audit(
                ExtensionAudit::Skill,
                json!({
                    "action": "shadowed",
                    "name": shadowed.name,
                    "source": format!("{:?}", shadowed.source),
                    "path": shadowed.path,
                }),
            );
        }
        for invalid in &discovery.invalid {
            self.host.audit(
                ExtensionAudit::Skill,
                json!({
                    "action": "invalid",
                    "name": invalid.name,
                    "source": format!("{:?}", invalid.source),
                    "path": invalid.path,
                    "error": invalid.error,
                }),
            );
        }

        discovery.to_summaries()
    }

    pub fn accepts_skill_source(&self, source_url: &str) -> bool {
        self.skills.accepts_source_url(source_url)
    }

    pub async fn preview_skill_install(
        &self,
        source_url: &str,
    ) -> Result<SkillInstallPreview, ErrorCode> {
        let preview = self.skills.install_preview(source_url).await?;
        self.host.audit(
            ExtensionAudit::Skill,
            json!({
                "action": "install_preview",
                "name": preview.name,
                "source_url": source_url,
                "file_count": preview.files.len(),
                "script_count": preview.files.iter().filter(|f| f.script).count(),
                "existing": preview.existing,
            }),
        );
        Ok(preview)
    }

    pub async fn confirm_skill_install(
        &self,
        staging_id: &str,
        replace: bool,
    ) -> Result<(), Failure> {
        let confirmed = match self.skills.confirm_install(staging_id, replace) {
            Ok(confirmed) => confirmed,
            Err(ErrorCode::InvalidParams) => {
                if let Some(name) = self
                    .skills
                    .staged_skill_name(staging_id)
                    .filter(|name| self.skills.authored_skill_exists(name))
                {
                    return Err(Failure::new(
                        ErrorCode::InvalidParams,
                        format!(
                            "Đã có skill tự viết cùng tên '{name}'; hãy xóa skill đó trước khi cài."
                        ),
                    ));
                }
                return Err(Failure::from(ErrorCode::InvalidParams));
            }
            Err(error) => return Err(Failure::from(error)),
        };

        // Record the installed SKILL.md as an immutable skill version snapshot.
        {
            let skill_md = self
                .profile_root
                .skills_installed_dir()
                .join(&confirmed.name)
                .join(SKILL_FILE_NAME);
            let content = std::fs::read_to_string(&skill_md)
                .map_err(|_| Failure::from(ErrorCode::Internal))?;
            let version = sha256_hex(content.as_bytes());
            self.store
                .record_skill_version(&confirmed.name, &version, &content, "install", now_ms())
                .map_err(|_| Failure::from(ErrorCode::Internal))?;
        }

        // Enable the newly installed profile skill in HostSettings.skills.
        self.host
            .update_skills_settings(SkillSettingChange::Set {
                name: confirmed.name.clone(),
                source: SkillSource::Profile,
                workspace_id: None,
                enabled: true,
            })
            .await
            .map_err(Failure::from)?;

        self.host.audit(
            ExtensionAudit::Skill,
            json!({
                "action": "confirm_install",
                "name": confirmed.name,
                "source_url": confirmed.source_url,
                "replaced": confirmed.replaced,
            }),
        );
        self.host.skills_changed(None).await;
        Ok(())
    }

    pub async fn upsert_skill(
        &self,
        name: &str,
        description: &str,
        body: &str,
    ) -> Result<(), ErrorCode> {
        self.skills
            .upsert_authored_with(name, description, body, |content| {
                let version = sha256_hex(content.as_bytes());
                self.store
                    .record_skill_version(name, &version, content, "upsert", now_ms())
                    .map_err(|_| ErrorCode::Internal)
            })?;
        self.host.invalidate_skills();
        self.host.audit(
            ExtensionAudit::Skill,
            json!({
                "action": "upsert",
                "name": name,
            }),
        );
        self.host.skills_changed(None).await;
        Ok(())
    }

    pub async fn remove_skill(&self, name: &str) -> Result<(), ErrorCode> {
        let workspace_roots = self.host.known_workspace_roots();
        // A bundled-only skill cannot be removed via RPC (it is not on disk);
        // `NotFound` from the profile store becomes `InvalidParams` for it. A
        // profile skill shadowing a bundled one is removed normally.
        match self.skills.remove_profile_skill(name, &workspace_roots) {
            Ok(()) => {}
            Err(ErrorCode::NotFound) if windagent_skill::bundled_skill_markdown(name).is_some() => {
                return Err(ErrorCode::InvalidParams);
            }
            Err(error) => return Err(error),
        }

        self.host
            .update_skills_settings(SkillSettingChange::RemoveProfile {
                name: name.to_string(),
            })
            .await?;

        self.host.audit(
            ExtensionAudit::Skill,
            json!({
                "action": "remove",
                "name": name,
            }),
        );
        self.host.skills_changed(None).await;
        Ok(())
    }

    pub async fn set_skill_enabled(
        &self,
        name: &str,
        source: SkillSource,
        workspace_id: Option<WorkspaceId>,
        enabled: bool,
    ) -> Result<String, ErrorCode> {
        let name = name.trim();
        if name.is_empty() {
            return Err(ErrorCode::InvalidParams);
        }

        let workspace_root = match source {
            SkillSource::WorkspaceAgents | SkillSource::WorkspaceClaude => {
                let ws_id = workspace_id.as_ref().ok_or(ErrorCode::InvalidParams)?;
                let root = self.host.workspace_root(ws_id).ok_or(ErrorCode::NotFound)?;
                Some(root)
            }
            SkillSource::Profile | SkillSource::Bundled => workspace_id
                .as_ref()
                .and_then(|ws_id| self.host.workspace_root(ws_id)),
        };

        let current_settings = self.host.skills_settings();
        let discovery = discover_skills(
            workspace_root.as_deref(),
            workspace_id.as_ref(),
            &self.profile_root,
            current_settings.as_ref(),
        );
        let exists_valid = discovery
            .entries
            .iter()
            .any(|entry| entry.name == name && entry.source == source);
        if !exists_valid {
            let is_invalid = discovery
                .invalid
                .iter()
                .any(|bad| bad.name == name && bad.source == source);
            return Err(if is_invalid {
                ErrorCode::InvalidParams
            } else {
                ErrorCode::NotFound
            });
        }

        self.host
            .update_skills_settings(SkillSettingChange::Set {
                name: name.to_string(),
                source,
                workspace_id: workspace_id.clone(),
                enabled,
            })
            .await?;

        if let Some(ws_id) = workspace_id {
            let ids = [ws_id];
            self.host.skills_changed(Some(&ids)).await;
        } else {
            self.host.skills_changed(None).await;
        }

        Ok(name.to_string())
    }

    pub fn skill_versions(&self, name: &str) -> Result<Vec<SkillVersion>, ErrorCode> {
        if name.trim().is_empty() {
            return Err(ErrorCode::InvalidParams);
        }
        self.store
            .list_skill_versions(name)
            .map_err(|_| ErrorCode::Internal)
    }

    pub fn skill_head(&self, name: &str) -> Result<Option<String>, ErrorCode> {
        self.store
            .get_skill_head(name)
            .map_err(|_| ErrorCode::Internal)
    }

    pub fn staged_skill_name(&self, staging_id: &str) -> Option<String> {
        self.skills.staged_skill_name(staging_id)
    }

    pub async fn restore_skill(
        &self,
        name: &str,
        version: &str,
        expected_head_version: &str,
    ) -> Result<SkillVersion, Failure> {
        if validate_skill_name(name).is_err() {
            return Err(Failure::from(ErrorCode::InvalidParams));
        }
        let Some((_, body)) = self
            .store
            .get_skill_version(name, version)
            .map_err(|_| Failure::from(ErrorCode::Internal))?
        else {
            return Err(Failure::from(ErrorCode::NotFound));
        };
        let outcome = self
            .skills
            .restore_content_with(
                name,
                &body,
                || {
                    self.store
                        .restore_skill_head(name, version, expected_head_version, now_ms())
                        .map_err(|_| ErrorCode::Internal)
                },
                |outcome| matches!(outcome, SkillRestoreOutcome::Restored { .. }),
            )
            .map_err(Failure::from)?;
        match outcome {
            SkillRestoreOutcome::NotFound => Err(Failure::from(ErrorCode::NotFound)),
            SkillRestoreOutcome::StaleHead { head } => {
                let message = match head {
                    Some(head) => format!(
                        "Phiên bản đầu hiện tại của skill '{name}' là {head}, không khớp expected_head_version {expected_head_version} (CAS thất bại)."
                    ),
                    None => format!("Skill '{name}' chưa có phiên bản đầu; không thể khôi phục."),
                };
                Err(Failure::new(ErrorCode::InvalidParams, message))
            }
            SkillRestoreOutcome::Restored { version, .. } => {
                self.host.audit(
                    ExtensionAudit::Skill,
                    json!({
                        "action": "restore",
                        "name": name,
                        "version": version.version,
                        "expected_head_version": expected_head_version,
                    }),
                );
                self.host.skills_changed(None).await;
                Ok(version)
            }
        }
    }

    pub fn set_skill_binding(
        &self,
        employee_id: &EmployeeId,
        skill: &str,
        version: &str,
        override_reason: &str,
    ) -> Result<SkillBinding, Failure> {
        if validate_skill_name(skill).is_err() {
            return Err(Failure::from(ErrorCode::InvalidParams));
        }
        if !self.host.employee_exists(employee_id)? {
            return Err(Failure::from(ErrorCode::NotFound));
        }
        let version_exists = self
            .store
            .get_skill_version(skill, version)
            .map_err(|_| Failure::from(ErrorCode::Internal))?
            .is_some();
        if !version_exists {
            return Err(Failure::from(ErrorCode::NotFound));
        }
        let gate_passed = self.host.has_passing_eval_run(employee_id, version)?;
        let override_reason = if gate_passed {
            String::new()
        } else if !override_reason.trim().is_empty() {
            override_reason.to_string()
        } else {
            return Err(Failure::new(
                ErrorCode::InvalidParams,
                format!(
                    "Skill '{skill}' phiên bản {version} chưa có eval run đạt cho nhân viên {employee_id}; hãy chạy company/eval/run tới khi mọi case pass hoặc ghi override_reason."
                ),
            ));
        };
        let binding = SkillBinding {
            employee_id: employee_id.clone(),
            skill: skill.to_string(),
            version: version.to_string(),
            override_reason,
        };
        self.store
            .upsert_skill_binding(&binding)
            .map_err(|_| Failure::from(ErrorCode::Internal))?;
        self.host.audit(
            ExtensionAudit::Skill,
            json!({
                "action": "set_binding",
                "employee_id": binding.employee_id.as_str(),
                "skill": binding.skill,
                "version": binding.version,
                "override_reason": binding.override_reason,
            }),
        );
        Ok(binding)
    }
}
