//! `skill.*`: skills seen from a workspace, their versions, installation and
//! per-workspace switches.

use windagent_agent::skills::discover_skills;
use windagent_api_v4::error::{ApiError, ErrorCode};
use windagent_api_v4::ns::extension::{
    ExtensionEvent, ExtensionTopic, Skill, SkillBinding, SkillBindingSet, SkillBindingSetParams,
    SkillEnabledSet, SkillEnabledSetParams, SkillInstallConfirm, SkillInstallConfirmParams,
    SkillInstallPreview, SkillInstallStart, SkillInstallStartParams, SkillList, SkillListParams,
    SkillListResult, SkillPreviewFile, SkillRemove, SkillRemoveParams, SkillSource, SkillUpsert,
    SkillUpsertParams, SkillVersion, SkillVersionList, SkillVersionListParams,
    SkillVersionListResult, SkillVersionRestore, SkillVersionRestoreParams,
};
use windagent_api_v4::value::{Empty, JobAccepted, WorkspaceId};
use windagent_protocol::v3;
use windagent_rpc::Router;

use super::super::{Bridge, Result, convert, error};
use super::{known_workspaces, publish, workspace_root};
use crate::state::HostState;

/// Shown when `source_url` is not an https Git address.
const SOURCE_URL_HINT: &str = "Địa chỉ skill phải là liên kết https:// trỏ tới kho Git (ví dụ https://github.com/to-chuc/skill.git).";
/// Network or 404 failure while fetching the skill.
const DOWNLOAD_FAILED_MESSAGE: &str = "Không tải được skill từ địa chỉ này.";

pub(super) fn register(router: &mut Router<Bridge>) {
    router.handle::<SkillList, _, _>(|b, p| async move { list(&b, p).await });
    router.handle::<SkillInstallStart, _, _>(|b, p| async move { install_start(b, p) });
    router.handle::<SkillInstallConfirm, _, _>(|b, p| async move { confirm(&b, p).await });
    router.handle::<SkillUpsert, _, _>(|b, p| async move { upsert(&b, p).await });
    router.handle::<SkillRemove, _, _>(|b, p| async move { remove(&b, p).await });
    router.handle::<SkillEnabledSet, _, _>(|b, p| async move { set_enabled(&b, p).await });
    router.handle::<SkillVersionList, _, _>(|b, p| async move { version_list(&b, p).await });
    router.handle::<SkillVersionRestore, _, _>(|b, p| async move { restore(&b, p).await });
    router.handle::<SkillBindingSet, _, _>(|b, p| async move { set_binding(&b, p).await });
}

/// Skills as seen from one workspace (or without one: profile and bundled only).
fn skill_views(state: &HostState, workspace_id: Option<&v3::WorkspaceId>) -> Vec<Skill> {
    let settings = state.settings_snapshot();
    let root = workspace_id.and_then(|id| workspace_root(state, id));
    let discovery = discover_skills(
        root.as_deref(),
        workspace_id,
        &state.profile_root,
        settings.skills.as_ref(),
    );
    discovery
        .to_summaries()
        .into_iter()
        .map(|summary| Skill {
            name: summary.name,
            description: summary.description,
            source: convert::skill_source(summary.source),
            path: summary.path,
            enabled: summary.enabled,
            shadowed: summary.shadowed,
        })
        .collect()
}

/// Brings the published skills of one workspace up to date, publishing one
/// event per added, changed or removed skill. The first snapshot of a
/// workspace is recorded without events: nobody was told it before.
pub(super) fn sync_workspace(bridge: &Bridge, workspace_id: &v3::WorkspaceId) -> Vec<Skill> {
    let mut guard = bridge.extensions.skills();
    let current = skill_views(&bridge.state, Some(workspace_id));
    let Some(previous) = guard.get(workspace_id.as_str()).cloned() else {
        guard.insert(workspace_id.as_str().to_string(), current.clone());
        return current;
    };
    let ws_v4 = WorkspaceId::from(workspace_id.as_str());
    for skill in &current {
        let old = previous
            .iter()
            .find(|old| old.name == skill.name && old.source == skill.source);
        if old != Some(skill) {
            publish(
                bridge,
                &ExtensionEvent::SkillUpdated {
                    workspace_id: ws_v4.clone(),
                    skill: skill.clone(),
                },
            );
        }
    }
    for old in &previous {
        if !current
            .iter()
            .any(|skill| skill.name == old.name && skill.source == old.source)
        {
            publish(
                bridge,
                &ExtensionEvent::SkillRemoved {
                    workspace_id: ws_v4.clone(),
                    name: old.name.clone(),
                    source: old.source,
                },
            );
        }
    }
    guard.insert(workspace_id.as_str().to_string(), current.clone());
    current
}

/// Records the current skills as published for workspaces not seen yet, so a
/// mutation right after turns into exact diffs.
fn ensure_targets(bridge: &Bridge, targets: &[v3::WorkspaceId]) {
    let mut guard = bridge.extensions.skills();
    for workspace_id in targets {
        if !guard.contains_key(workspace_id.as_str()) {
            let current = skill_views(&bridge.state, Some(workspace_id));
            guard.insert(workspace_id.as_str().to_string(), current);
        }
    }
}

fn sync_targets(
    bridge: &Bridge,
    targets: &[v3::WorkspaceId],
) -> Vec<(v3::WorkspaceId, Vec<Skill>)> {
    targets
        .iter()
        .map(|workspace_id| (workspace_id.clone(), sync_workspace(bridge, workspace_id)))
        .collect()
}

fn find_skill(
    state: &HostState,
    views: &[(v3::WorkspaceId, Vec<Skill>)],
    workspace_id: Option<&v3::WorkspaceId>,
    name: &str,
    source: &SkillSource,
) -> Option<Skill> {
    let matches = |skill: &Skill| skill.name == name && &skill.source == source;
    for (ws, items) in views {
        if workspace_id.is_some_and(|wanted| wanted != ws) {
            continue;
        }
        if let Some(skill) = items.iter().find(|skill| matches(skill)) {
            return Some(skill.clone());
        }
    }
    skill_views(state, workspace_id)
        .into_iter()
        .find(|skill| matches(skill))
}

async fn list(bridge: &Bridge, params: SkillListParams) -> Result<SkillListResult> {
    let workspace_id = v3::WorkspaceId::from(params.workspace_id.0);
    let _: v3::SkillsListResult = bridge
        .v3(
            "skills/list",
            &v3::SkillsListParams {
                workspace_id: workspace_id.clone(),
            },
        )
        .await?;
    bridge.settled().await;
    let items = sync_workspace(bridge, &workspace_id);
    let watermark = bridge.hub.watermark::<ExtensionTopic>(None);
    Ok(SkillListResult { items, watermark })
}

fn install_start(
    bridge: std::sync::Arc<Bridge>,
    params: SkillInstallStartParams,
) -> Result<JobAccepted> {
    if crate::skills::SkillManager::validate_source_url(&params.source_url, false).is_err() {
        return Err(error::invalid("source_url", SOURCE_URL_HINT));
    }
    let host = std::sync::Arc::clone(&bridge);
    Ok(bridge
        .jobs
        .start::<SkillInstallStart, _, _>("Tải skill", move |_| async move {
            let request = v3::SkillsInstallParams {
                source_url: params.source_url.clone(),
            };
            let preview = host
                .v3::<_, v3::SkillInstallPreview>("skills/install", &request)
                .await
                .map_err(|failure| match failure.code {
                    ErrorCode::DownloadFailed | ErrorCode::Timeout => {
                        ApiError::new(failure.code, DOWNLOAD_FAILED_MESSAGE)
                    }
                    _ => failure,
                })?;
            Ok(preview_view(preview))
        }))
}

fn preview_view(preview: v3::SkillInstallPreview) -> SkillInstallPreview {
    SkillInstallPreview {
        staging_id: preview.staging_id,
        name: preview.name,
        description: preview.description,
        existing: preview.existing,
        files: preview
            .files
            .into_iter()
            .map(|file| SkillPreviewFile {
                path: file.path,
                size: convert::num(file.size),
                binary: file.binary,
                script: file.script,
                content: file.content,
            })
            .collect(),
    }
}

async fn confirm(bridge: &Bridge, params: SkillInstallConfirmParams) -> Result<Skill> {
    let name = bridge.state.skills.staged_skill_name(&params.staging_id);
    let targets = known_workspaces(&bridge.state);
    ensure_targets(bridge, &targets);
    let request = v3::SkillsConfirmInstallParams {
        staging_id: params.staging_id,
        replace: params.replace,
    };
    let _: v3::SkillsConfirmInstallResult = bridge.v3("skills/confirm_install", &request).await?;
    bridge.settled().await;
    let views = sync_targets(bridge, &targets);
    let Some(name) = name else {
        return Err(error::internal("confirmed skill has no staged name"));
    };
    find_skill(&bridge.state, &views, None, &name, &SkillSource::Profile)
        .ok_or_else(|| error::internal(format!("installed skill '{name}' has no view")))
}

async fn versions_of(bridge: &Bridge, name: &str) -> Result<Vec<v3::SkillVersion>> {
    let result: v3::SkillsVersionsResult = bridge
        .v3(
            "skills/versions",
            &v3::SkillsVersionsParams {
                name: name.to_string(),
            },
        )
        .await?;
    Ok(result.versions)
}

fn version_view(version: v3::SkillVersion) -> SkillVersion {
    let note = version.note.trim();
    SkillVersion {
        name: version.name,
        version: version.version,
        created_ms: convert::num(version.created_ms),
        note: (!note.is_empty()).then(|| note.to_string()),
    }
}

async fn upsert(bridge: &Bridge, params: SkillUpsertParams) -> Result<SkillVersion> {
    let targets = known_workspaces(&bridge.state);
    ensure_targets(bridge, &targets);
    let request = v3::SkillsUpsertParams {
        name: params.name.clone(),
        description: params.description,
        body: params.body,
    };
    let _: v3::SkillsUpsertResult = bridge.v3("skills/upsert", &request).await?;
    bridge.settled().await;
    let _ = sync_targets(bridge, &targets);
    let latest = versions_of(bridge, &params.name)
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| error::internal("skill version missing right after upsert"))?;
    Ok(version_view(latest))
}

async fn remove(bridge: &Bridge, params: SkillRemoveParams) -> Result<Empty> {
    let targets = known_workspaces(&bridge.state);
    ensure_targets(bridge, &targets);
    let request = v3::SkillsRemoveParams { name: params.name };
    let _: v3::SkillsRemoveResult = bridge.v3("skills/remove", &request).await?;
    bridge.settled().await;
    let _ = sync_targets(bridge, &targets);
    Ok(Empty {})
}

async fn set_enabled(bridge: &Bridge, params: SkillEnabledSetParams) -> Result<Skill> {
    let requested = params
        .workspace_id
        .as_ref()
        .map(|id| v3::WorkspaceId::from(id.0.clone()));
    let targets = match &requested {
        Some(workspace_id) => vec![workspace_id.clone()],
        None => known_workspaces(&bridge.state),
    };
    ensure_targets(bridge, &targets);
    let source = params.source;
    let request = v3::SkillsSetEnabledParams {
        name: params.name.clone(),
        source: convert::v3_skill_source(source),
        workspace_id: requested.clone(),
        enabled: params.enabled,
    };
    let result: v3::SkillsSetEnabledResult = bridge.v3("skills/set_enabled", &request).await?;
    bridge.settled().await;
    let views = sync_targets(bridge, &targets);
    find_skill(
        &bridge.state,
        &views,
        requested.as_ref(),
        &result.name,
        &source,
    )
    .ok_or_else(|| error::internal("skill has no view after switching it"))
}

async fn version_list(
    bridge: &Bridge,
    params: SkillVersionListParams,
) -> Result<SkillVersionListResult> {
    let versions = versions_of(bridge, &params.name).await?;
    Ok(SkillVersionListResult {
        items: versions.into_iter().map(version_view).collect(),
    })
}

async fn restore(bridge: &Bridge, params: SkillVersionRestoreParams) -> Result<SkillVersion> {
    let versions = versions_of(bridge, &params.name).await?;
    let Some(saved) = versions
        .iter()
        .find(|version| version.version == params.version)
        .cloned()
    else {
        return Err(ApiError::new(
            ErrorCode::NotFound,
            "Không tìm thấy phiên bản skill này.",
        ));
    };
    let head = bridge
        .state
        .scheduler
        .store()
        .get_skill_head(&params.name)
        .map_err(error::internal)?;
    if head.as_deref() != Some(params.expected_version.as_str()) {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "Phiên bản đầu của skill đã đổi. Đọc lại rồi thử tiếp.",
        ));
    }
    let targets = known_workspaces(&bridge.state);
    ensure_targets(bridge, &targets);
    let request = v3::SkillsRestoreParams {
        name: params.name,
        version: params.version,
        expected_head_version: params.expected_version,
    };
    let _: v3::SkillsRestoreResult = bridge.v3("skills/restore", &request).await?;
    bridge.settled().await;
    let _ = sync_targets(bridge, &targets);
    Ok(version_view(saved))
}

async fn set_binding(bridge: &Bridge, params: SkillBindingSetParams) -> Result<SkillBinding> {
    let request = v3::SkillsSetBindingParams {
        employee_id: v3::EmployeeId::from(params.employee_id.0.as_str()),
        skill: params.skill,
        version: params.version,
        override_reason: params.override_reason.unwrap_or_default(),
    };
    let result: v3::SkillsSetBindingResult = bridge.v3("skills/set_binding", &request).await?;
    let binding = result.binding;
    let reason = binding.override_reason.trim();
    Ok(SkillBinding {
        employee_id: binding.employee_id.as_str().into(),
        skill: binding.skill,
        version: binding.version,
        override_reason: (!reason.is_empty()).then(|| reason.to_string()),
    })
}
