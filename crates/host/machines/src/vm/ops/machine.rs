//! `vm/*`: máy ảo của phiên, của riêng nó hoặc máy dùng chung.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use windagent_host_sessions::sessions::SessionActor;
use windagent_session_store::index::IndexReader;
use windagent_types::{ErrorCode, Failure, SafeU64, SessionId};
use windagent_vm_api::{
    AgentVmSettings, VmConflictChoice, VmDeleteParams, VmDeleteResult, VmExportParams,
    VmExportResult, VmImportParams, VmImportResult, VmKillParams, VmKillResult, VmListParams,
    VmListResult, VmLogParams, VmLogResult, VmResizeParams, VmResizeResult,
    VmResolveConflictParams, VmResolveConflictResult, VmResourcesParams, VmResourcesResult,
    VmResourcesSetParams, VmSessionSummary, VmSetNetworkParams, VmSetNetworkResult, VmState,
    VmStatusParams, VmStatusResult, VmStopParams, VmStopResult,
};

use super::logged;
use crate::vm::Machines;
use crate::vm::host::session_folder;
use crate::vm::session::shared_vm_name;

pub async fn status(
    state: &Arc<Machines>,
    params: VmStatusParams,
) -> Result<VmStatusResult, Failure> {
    let actor = state.open_session(&params.session_id).await?;
    let id = params.session_id;
    if let Some(proxy) = state.vm_sessions.get(&id).await {
        let vm_name = proxy.vm_name().to_string();
        let gui = proxy.gui_enabled();
        return state.vm.shared.session_status(vm_name, id, gui).await;
    }
    if let Ok(Some(meta)) = crate::vm::session::read_proxy_metadata(actor.session.log_path()) {
        let shared = &state.vm.shared;
        return shared
            .session_status(meta.vm_name, id, meta.gui_enabled)
            .await;
    }
    state.vm.own.status(id).await
}

/// Máy ảo dùng chung không dừng theo một phiên: chỉ kill tiến trình phiên đó.
async fn end(state: &Machines, id: &SessionId, force: bool) -> Result<VmState, Failure> {
    let actor = state.open_session(id).await?;
    if let Some(vm_name) = shared_vm_name(state, &actor).await {
        let what = format!("kill phiên {id} trong máy ảo dùng chung {vm_name}");
        let killed = state.vm.shared.kill_session(vm_name, id.clone()).await;
        return killed.map_err(logged(what));
    }
    let ended = state.vm.own.stop(id.clone(), force, None).await?;
    // Không còn màn hình nên không ai còn giữ quyền điều khiển nó.
    actor.session.set_gui_input_blocked(None);
    Ok(ended)
}

pub async fn stop(state: &Arc<Machines>, params: VmStopParams) -> Result<VmStopResult, Failure> {
    Ok(VmStopResult {
        state: end(state, &params.session_id, params.force).await?,
        session_id: params.session_id,
    })
}

pub async fn kill(state: &Arc<Machines>, params: VmKillParams) -> Result<VmKillResult, Failure> {
    Ok(VmKillResult {
        state: end(state, &params.session_id, true).await?,
        session_id: params.session_id,
    })
}

pub async fn resize(
    state: &Arc<Machines>,
    params: VmResizeParams,
) -> Result<VmResizeResult, Failure> {
    let _actor = state.open_session(&params.session_id).await?;
    let session_id = params.session_id.clone();
    Ok(VmResizeResult {
        state: state.vm.own.resize(params).await?,
        session_id,
    })
}

/// Bật/tắt tự co giãn của AgentVm: lưu bền vào `HostSettings.agent_vm` và
/// cập nhật cờ trong bộ nhớ cho vòng tự co giãn đang chạy.
pub async fn persist_agent_vm_autoscale(
    state: &Machines,
    cpu: Option<bool>,
    memory: Option<bool>,
) -> Result<(), ErrorCode> {
    if cpu.is_none() && memory.is_none() {
        return Ok(());
    }
    let told = state.vm.shared.set_autoscale(cpu, memory).await;
    told.map_err(|_| ErrorCode::Internal)?;
    let _guard = state.settings_lock.lock().await;
    let mut settings = state.settings_snapshot();
    let cfg = settings
        .agent_vm
        .get_or_insert_with(AgentVmSettings::default);
    if let Some(value) = cpu {
        cfg.autoscale_cpu = value;
    }
    if let Some(value) = memory {
        cfg.autoscale_memory = value;
    }
    windagent_host_base::base::settings::save_settings(&state.profile_root, &settings)
        .map_err(|_| ErrorCode::Internal)?;
    if let Ok(mut slot) = state.settings.write() {
        *slot = settings;
    }
    Ok(())
}

pub async fn resources(
    state: &Arc<Machines>,
    params: VmResourcesParams,
) -> Result<VmResourcesResult, Failure> {
    let actor = state.open_session(&params.session_id).await?;
    let id = params.session_id;
    match shared_vm_name(state, &actor).await {
        Some(vm_name) => state.vm.shared.session_resources(vm_name, id).await,
        None => state.vm.own.resources(id).await,
    }
}

pub async fn resources_set(
    state: &Arc<Machines>,
    params: VmResourcesSetParams,
) -> Result<VmResourcesResult, Failure> {
    let actor = state.open_session(&params.session_id).await?;
    let Some(vm_name) = shared_vm_name(state, &actor).await else {
        return state.vm.own.set_resources(params).await;
    };
    let id = params.session_id.clone();
    let (cpu, memory) = (params.autoscale_cpu, params.autoscale_memory);
    let shared = &state.vm.shared;
    shared
        .set_session_resources(vm_name.clone(), params)
        .await?;
    persist_agent_vm_autoscale(state, cpu, memory).await?;
    shared.session_resources(vm_name, id).await
}

pub async fn set_network(
    state: &Arc<Machines>,
    params: VmSetNetworkParams,
) -> Result<VmSetNetworkResult, Failure> {
    let actor = state.open_session(&params.session_id).await?;
    let session_id = params.session_id.clone();
    let changed = state.vm.own.set_network(params).await?;
    // Đổi mạng khởi động lại máy, màn hình đã đóng.
    actor.session.set_gui_input_blocked(None);
    Ok(VmSetNetworkResult {
        session_id,
        state: changed,
    })
}

pub async fn export(
    state: &Arc<Machines>,
    params: VmExportParams,
) -> Result<VmExportResult, Failure> {
    let actor = state.open_session(&params.session_id).await?;
    if shared_vm_name(state, &actor).await.is_some() {
        // Phiên dùng chung không có thư mục `work\` trung gian: đếm thay đổi
        // hiện có từ `changes/export` của guest (không nhập, không ghi gì).
        let changed = match state.vm_sessions.get(&params.session_id).await {
            Some(proxy) => proxy
                .preview_changes()
                .await
                .map(|files| files.len() as u64)
                .map_err(logged(format!(
                    "liệt kê thay đổi phiên dùng chung {}",
                    params.session_id
                )))?,
            None => 0,
        };
        return Ok(VmExportResult {
            session_id: params.session_id,
            files_changed: SafeU64::saturating(changed),
        });
    }
    let changed = state.vm.own.export(params.session_id.clone()).await?;
    Ok(VmExportResult {
        session_id: params.session_id,
        files_changed: SafeU64::saturating(changed),
    })
}

pub async fn import(
    state: &Arc<Machines>,
    params: VmImportParams,
) -> Result<VmImportResult, Failure> {
    let actor = state.open_session(&params.session_id).await?;
    let shared = state
        .vm_sessions
        .connected(state, &actor)
        .await
        .map_err(|e| import_failed(&state.log, params.session_id.as_str(), &e))?;
    if let Some(proxy) = shared {
        let report = proxy
            .import_changes(None)
            .await
            .map_err(|e| import_failed(&state.log, params.session_id.as_str(), &e))?;
        let mut conflicts: Vec<String> = Vec::new();
        for (path, reason) in &report.conflicts {
            state.log.log(
                "vm_import_conflict",
                serde_json::json!({"session_id": params.session_id, "path": path, "reason": import_reason(reason)}),
            );
            conflicts.push(path.clone());
        }
        for (path, reason) in &report.rejected {
            state.log.log(
                "vm_import_rejected",
                serde_json::json!({"session_id": params.session_id, "path": path, "reason": import_reason(reason)}),
            );
            conflicts.push(path.clone());
        }
        actor.index_now().await;
        return Ok(VmImportResult {
            session_id: params.session_id,
            files_changed: SafeU64::saturating(report.applied.len() as u64),
            files_deleted: SafeU64::saturating(report.deleted.len() as u64),
            conflicts,
        });
    }
    let report = state
        .vm
        .own
        .import(session_folder(&actor))
        .await
        .map_err(|e| import_failed(&state.log, params.session_id.as_str(), &e))?;
    for (path, reason) in report.reasons {
        state.log.log(
            "vm_import_conflict",
            serde_json::json!({"session_id": params.session_id, "path": path, "reason": import_reason(&reason)}),
        );
    }
    Ok(VmImportResult {
        session_id: params.session_id,
        files_changed: SafeU64::saturating(report.copied),
        files_deleted: SafeU64::saturating(report.deleted),
        conflicts: report.conflicts,
    })
}

fn import_failed(log: &windagent_log::HostLog, session_id: &str, reason: &str) -> ErrorCode {
    log.log(
        "vm_import_failed",
        serde_json::json!({"method": "vm/import", "session_id": session_id, "reason": import_reason(reason)}),
    );
    ErrorCode::Internal
}

fn import_reason(reason: &str) -> &str {
    &reason[..reason.floor_char_boundary(2048)]
}

pub async fn resolve_conflict(
    state: &Arc<Machines>,
    params: VmResolveConflictParams,
) -> Result<VmResolveConflictResult, Failure> {
    let actor = state.open_session(&params.session_id).await?;
    if shared_vm_name(state, &actor).await.is_some() {
        return Err(Failure::new(
            ErrorCode::LifecycleConflict,
            "Phiên này chạy trong máy ảo dùng chung nên không có xung đột để giải quyết.",
        ));
    }
    let keep_guest = params.keep == VmConflictChoice::Guest;
    let resolved = state
        .vm
        .own
        .resolve_conflict(session_folder(&actor), params.path.clone(), keep_guest)
        .await
        .map_err(|error| {
            if error.code == ErrorCode::Internal {
                eprintln!(
                    "windagent-runtime-host: giải quyết xung đột VM lỗi: {}",
                    error.message
                );
                ErrorCode::Internal.into()
            } else {
                error
            }
        })?;
    Ok(VmResolveConflictResult {
        session_id: params.session_id,
        path: params.path,
        resolved,
    })
}

pub async fn delete(
    state: &Arc<Machines>,
    params: VmDeleteParams,
) -> Result<VmDeleteResult, Failure> {
    let actor = state.open_session(&params.session_id).await?;
    let id = params.session_id;
    let left = if let Some(vm_name) = shared_vm_name(state, &actor).await {
        state.vm_sessions.close_session(&id, true).await;
        let what = format!("gỡ phiên {id} khỏi máy ảo dùng chung {vm_name}");
        let shared = &state.vm.shared;
        let detached = shared.detach_session(vm_name.clone(), id, params.delete_data);
        detached.await.map_err(logged(what))?;
        shared.status(vm_name).await?.state
    } else {
        state.vm.own.delete(id, params.delete_data).await?
    };
    actor.session.set_gui_input_blocked(None);
    Ok(VmDeleteResult {
        ok: true,
        state: left,
    })
}

pub async fn log(state: &Arc<Machines>, params: VmLogParams) -> Result<VmLogResult, Failure> {
    let actor = state.open_session(&params.session_id).await?;
    let tail = params.tail_lines.map(|v| v.get()).unwrap_or(200);
    let id = params.session_id;
    match shared_vm_name(state, &actor).await {
        Some(vm_name) => {
            let what = format!("đọc nhật ký phiên dùng chung {id}");
            let lines = state.vm.shared.session_log(vm_name, id, tail).await;
            lines.map_err(logged(what))
        }
        None => state.vm.own.log(id, tail).await,
    }
}

fn status_or_error(
    session_id: SessionId,
    result: Result<VmStatusResult, Failure>,
) -> Result<VmStatusResult, Failure> {
    match result {
        Ok(status) => Ok(status),
        // Propagate service-wide outages; represent per-machine failures as Error rows.
        Err(error) if error.code == ErrorCode::ServiceUnavailable => Err(error),
        Err(error) => Ok(VmStatusResult {
            session_id,
            state: VmState::Error,
            pid: None,
            cpu_percent_x100: None,
            ram_bytes: None,
            scratch_used_bytes: None,
            work_used_bytes: None,
            preset: windagent_vm_api::VmNetworkPreset::Default,
            root: false,
            message: Some(error.message.into_string()),
            conflicts: Vec::new(),
            features: Vec::new(),
        }),
    }
}

/// Machines of the sessions of a workspace, newest first.
pub async fn list(state: &Arc<Machines>, params: VmListParams) -> Result<VmListResult, Failure> {
    let _workspace = state.open_workspace(&params.workspace_id).await?;
    let mut loaded: Vec<Arc<SessionActor>> = state
        .sessions
        .read()
        .map(|sessions| sessions.values().cloned().collect())
        .unwrap_or_default();
    loaded.retain(|actor| actor.workspace_id == params.workspace_id);
    for actor in &loaded {
        actor.index_now().await;
    }
    let workspace_id = params.workspace_id;
    let rows = state
        .index
        .reader(move |reader: &IndexReader| reader.sessions(&workspace_id))
        .await?;
    let attached_ids: HashSet<SessionId> = loaded
        .iter()
        .filter(|actor| actor.session.vm_exec().is_some())
        .map(|actor| actor.session.id().clone())
        .collect();
    let vm = Arc::clone(&state.vm);
    let candidates = tokio::task::spawn_blocking(move || {
        let mut out = Vec::new();
        for row in rows {
            if row.parent_session_id.is_some() {
                continue;
            }
            let meta = crate::vm::session::read_proxy_metadata(Path::new(&row.log_path))
                .ok()
                .flatten();
            if let Some(meta) = meta {
                out.push((row, Some((meta.vm_name, meta.gui_enabled))));
            } else if attached_ids.contains(&row.id) || vm.record(row.id.as_str()).is_some() {
                out.push((row, None));
            }
        }
        out
    })
    .await
    .map_err(|_| ErrorCode::Internal)?;
    let mut sessions = Vec::new();
    for (row, shared) in candidates {
        let status = match shared {
            Some((vm_name, gui_enabled)) => {
                state
                    .vm
                    .shared
                    .session_status(vm_name, row.id.clone(), gui_enabled)
                    .await
            }
            None => state.vm.own.status(row.id.clone()).await,
        };
        let status = status_or_error(row.id.clone(), status)?;
        sessions.push(VmSessionSummary {
            session_id: row.id,
            title: (!row.title.is_empty()).then_some(row.title),
            updated_ms: SafeU64::saturating(row.updated.max(0).cast_unsigned()),
            status,
        });
    }
    sessions.sort_by_key(|session| std::cmp::Reverse(session.updated_ms.get()));
    Ok(VmListResult { sessions })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_loi_ghi_log_gioi_han_2_kib_giu_ma_internal() {
        let tmp = tempfile::tempdir().expect("tmp");
        let log = windagent_log::HostLog::new(tmp.path().to_owned());
        let prefix = "import_plan: host-manifest.json";
        let reason = format!("{prefix}{}ỗ", " ".repeat(2047 - prefix.len()));
        assert!(matches!(
            import_failed(&log, "s1", &reason),
            ErrorCode::Internal
        ));
        let file = std::fs::read_dir(tmp.path())
            .expect("logs")
            .next()
            .expect("log")
            .expect("file");
        let entry: serde_json::Value =
            serde_json::from_slice(&std::fs::read(file.path()).expect("read")).expect("json");
        assert_eq!(entry["event"], "vm_import_failed");
        assert_eq!(entry["method"], "vm/import");
        assert_eq!(entry["reason"], &reason[..2047]);
    }

    #[test]
    fn list_status_propagates_service_unavailable_and_marks_broken_machine() {
        let unavailable = status_or_error(
            SessionId::from("s1"),
            Err(Failure::from(ErrorCode::ServiceUnavailable)),
        )
        .expect_err("service unavailable must propagate");
        assert_eq!(unavailable.code, ErrorCode::ServiceUnavailable);

        let broken = status_or_error(
            SessionId::from("s2"),
            Err(Failure::new(ErrorCode::Internal, "vm.json hỏng")),
        )
        .expect("per-machine failure becomes VmState::Error");
        assert_eq!(broken.session_id, SessionId::from("s2"));
        assert_eq!(broken.state, VmState::Error);
        assert_eq!(broken.message.as_deref(), Some("vm.json hỏng"));
    }
}
