//! `vm/*` handlers (G6 đợt V3): bảng điều khiển máy ảo của phiên.
//! Mọi thao tác chạm nvx đều chạy trong `spawn_blocking` vì API nvx đồng bộ.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use windagent_protocol::v3::{
    ErrorCode, SessionId, VM_DELETE, VM_EXPORT, VM_IMPORT, VM_KILL, VM_LIST, VM_LOG, VM_RESIZE,
    VM_RESOLVE_CONFLICT, VM_SET_NETWORK, VM_STATUS, VM_STOP, VmConflictChoice, VmDeleteParams,
    VmDeleteResult, VmExportParams, VmExportResult, VmImportParams, VmImportResult, VmKillParams,
    VmKillResult, VmListParams, VmListResult, VmLogParams, VmLogResult, VmResizeParams,
    VmResizeResult, VmResolveConflictParams, VmResolveConflictResult, VmSessionSummary,
    VmSetNetworkParams, VmSetNetworkResult, VmStatusParams, VmStatusResult, VmStopParams,
    VmStopResult,
};
use windagent_vm::{VmManager, VmStatus};

use super::{
    HandlerResult, HostContext, parse, require_session, require_workspace, safe, to_value,
};
use crate::actors::SessionActor;
use crate::rpc::Router;
use crate::state::HostState;
use crate::vm::{protocol_preset, protocol_state};
use windagent_store::index::IndexReader;

pub(crate) fn register(router: &mut Router) {
    router.register(VM_STATUS, "vm", |ctx, params| Box::pin(status(ctx, params)));
    router.register(VM_STOP, "vm", |ctx, params| Box::pin(stop(ctx, params)));
    router.register(VM_KILL, "vm", |ctx, params| Box::pin(kill(ctx, params)));
    router.register(VM_RESIZE, "vm", |ctx, params| Box::pin(resize(ctx, params)));
    router.register(VM_SET_NETWORK, "vm", |ctx, params| {
        Box::pin(set_network(ctx, params))
    });
    router.register(VM_IMPORT, "vm", |ctx, params| Box::pin(import(ctx, params)));
    router.register(VM_EXPORT, "vm", |ctx, params| Box::pin(export(ctx, params)));
    router.register(VM_DELETE, "vm", |ctx, params| Box::pin(delete(ctx, params)));
    router.register(VM_LOG, "vm", |ctx, params| Box::pin(log(ctx, params)));
    router.register(VM_RESOLVE_CONFLICT, "vm", |ctx, params| {
        Box::pin(resolve_conflict(ctx, params))
    });
    router.register(VM_LIST, "vm", |ctx, params| Box::pin(list(ctx, params)));
}

fn manager(state: &HostState) -> Arc<VmManager> {
    Arc::clone(state.vm.manager())
}

fn status_result(session_id: &windagent_protocol::v3::SessionId, st: &VmStatus) -> VmStatusResult {
    VmStatusResult {
        session_id: session_id.clone(),
        state: protocol_state(st.state),
        pid: st.pid.map(|p| safe(u64::from(p))),
        cpu_percent_x100: st.cpu_percent.map(|c| safe((c.max(0.0) * 100.0) as u64)),
        ram_bytes: st.ram_bytes.map(safe),
        scratch_used_bytes: st.scratch_used_bytes.map(safe),
        work_used_bytes: st.work_used_bytes.map(safe),
        preset: protocol_preset(st.preset),
        root: st.root,
        message: st.message.clone(),
        conflicts: Vec::new(),
    }
}

fn vm_error(e: windagent_vm::VmError) -> ErrorCode {
    eprintln!("windagent-runtime-host: thao tác VM lỗi: {e}");
    match e {
        windagent_vm::VmError::NotFound(_) => ErrorCode::NotFound,
        windagent_vm::VmError::InvalidConfig(_) => ErrorCode::InvalidParams,
        _ => ErrorCode::Internal,
    }
}

async fn status(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmStatusParams = parse(params)?;
    let state = ctx.state();
    let _actor = require_session(state, &params.session_id).await?;
    let mgr = manager(state);
    let sid = params.session_id.as_str().to_string();
    let sid2 = sid.clone();
    let (st, conflicts) = tokio::task::spawn_blocking(move || {
        let st = mgr.status(&sid2)?;
        let conflicts = mgr.manifest_conflicts(&sid2);
        Ok::<_, windagent_vm::VmError>((st, conflicts))
    })
    .await
    .map_err(|_| ErrorCode::Internal)?
    .map_err(vm_error)?;
    let mut result = status_result(&params.session_id, &st);
    result.conflicts = conflicts;
    if let Some(notice) = state.vm.notice(params.session_id.as_str()).await {
        result.message = Some(match result.message {
            Some(existing) => format!("{notice} ({existing})"),
            None => notice,
        });
    }
    to_value(result)
}

async fn stop(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmStopParams = parse(params)?;
    let state = ctx.state();
    let _actor = require_session(state, &params.session_id).await?;
    let mgr = manager(state);
    let sid = params.session_id.as_str().to_string();
    let force = params.force;
    let st = tokio::task::spawn_blocking(move || {
        if force {
            mgr.kill(&sid)
        } else {
            mgr.stop(&sid, Duration::from_secs(120))
        }
    })
    .await
    .map_err(|_| ErrorCode::Internal)?
    .map_err(vm_error)?;
    to_value(VmStopResult {
        session_id: params.session_id,
        state: protocol_state(st.state),
    })
}

async fn kill(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmKillParams = parse(params)?;
    let state = ctx.state();
    let _actor = require_session(state, &params.session_id).await?;
    let mgr = manager(state);
    let sid = params.session_id.as_str().to_string();
    let st = tokio::task::spawn_blocking(move || mgr.kill(&sid))
        .await
        .map_err(|_| ErrorCode::Internal)?
        .map_err(vm_error)?;
    to_value(VmKillResult {
        session_id: params.session_id,
        state: protocol_state(st.state),
    })
}

async fn resize(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmResizeParams = parse(params)?;
    let state = ctx.state();
    let _actor = require_session(state, &params.session_id).await?;
    let mgr = manager(state);
    let sid = params.session_id.as_str().to_string();
    let vcpu = params.vcpu.get();
    let ram_mib = params.ram_mib.get();
    let st = tokio::task::spawn_blocking(move || {
        let record = mgr
            .record(&sid)?
            .ok_or_else(|| windagent_vm::VmError::NotFound(std::path::PathBuf::from("vm.json")))?;
        let mut spec = record.spec;
        spec.processors = u32::try_from(vcpu).unwrap_or(2);
        spec.memory_mib = ram_mib;
        mgr.resize(&sid, &spec)
    })
    .await
    .map_err(|_| ErrorCode::Internal)?
    .map_err(vm_error)?;
    to_value(VmResizeResult {
        session_id: params.session_id,
        state: protocol_state(st.state),
    })
}

async fn set_network(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmSetNetworkParams = parse(params)?;
    let state = ctx.state();
    let _actor = require_session(state, &params.session_id).await?;
    let mgr = manager(state);
    let sid = params.session_id.as_str().to_string();
    let preset = match params.preset {
        windagent_protocol::v3::VmNetworkPreset::Default => windagent_vm::VmNetworkPreset::Default,
        windagent_protocol::v3::VmNetworkPreset::ProxyOnly => {
            windagent_vm::VmNetworkPreset::ProxyOnly
        }
        windagent_protocol::v3::VmNetworkPreset::Offline => windagent_vm::VmNetworkPreset::Offline,
    };
    // P1: cổng phải trong 1..=65535 (không cắt bit âm thầm). Cổng gateway
    // của phiên không đến từ client — giữ nguyên cổng lease đã cấp (None).
    let proxy_port = match params.proxy_port {
        Some(v) => {
            let p = v.get();
            if !(1..=65535).contains(&p) {
                return Err(ErrorCode::InvalidParams);
            }
            Some(p as u16)
        }
        None => None,
    };
    let st = tokio::task::spawn_blocking(move || mgr.set_network(&sid, preset, None, proxy_port))
        .await
        .map_err(|_| ErrorCode::Internal)?
        .map_err(vm_error)?;
    to_value(VmSetNetworkResult {
        session_id: params.session_id,
        state: protocol_state(st.state),
    })
}

async fn export(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmExportParams = parse(params)?;
    let state = ctx.state();
    let _actor = require_session(state, &params.session_id).await?;
    let changed = state
        .vm
        .export_to_work(params.session_id.as_str())
        .await
        .map_err(vm_error)?;
    to_value(VmExportResult {
        session_id: params.session_id,
        files_changed: safe(changed),
    })
}

async fn import(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmImportParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    let ws = state
        .workspace(&actor.workspace_id)
        .ok_or(ErrorCode::NotFound)?;
    let (changed, deleted, conflicts) = state
        .vm
        .import_from_work(params.session_id.as_str(), &ws.workspace)
        .await
        .map_err(|e| {
            eprintln!("windagent-runtime-host: nhập VM lỗi: {e}");
            ErrorCode::Internal
        })?;
    to_value(VmImportResult {
        session_id: params.session_id,
        files_changed: safe(changed),
        files_deleted: safe(deleted),
        conflicts,
    })
}

async fn resolve_conflict(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmResolveConflictParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    let ws = state
        .workspace(&actor.workspace_id)
        .ok_or(ErrorCode::NotFound)?;
    let keep_guest = params.keep == VmConflictChoice::Guest;
    let resolved = state
        .vm
        .resolve_conflict(
            params.session_id.as_str(),
            &ws.workspace,
            &params.path,
            keep_guest,
        )
        .await
        .map_err(|e| {
            eprintln!("windagent-runtime-host: giải quyết xung đột VM lỗi: {e}");
            ErrorCode::Internal
        })?;
    to_value(VmResolveConflictResult {
        session_id: params.session_id,
        path: params.path,
        resolved,
    })
}

async fn delete(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmDeleteParams = parse(params)?;
    let state = ctx.state();
    let _actor = require_session(state, &params.session_id).await?;
    state.vm.cleanup_session(params.session_id.as_str()).await;
    let mgr = manager(state);
    let sid = params.session_id.as_str().to_string();
    let delete_data = params.delete_data;
    let st = tokio::task::spawn_blocking(move || mgr.delete(&sid, delete_data))
        .await
        .map_err(|_| ErrorCode::Internal)?
        .map_err(vm_error)?;
    to_value(VmDeleteResult {
        ok: true,
        state: protocol_state(st.state),
    })
}

async fn log(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmLogParams = parse(params)?;
    let state = ctx.state();
    let _actor = require_session(state, &params.session_id).await?;
    let mgr = manager(state);
    let sid = params.session_id.as_str().to_string();
    let tail = params.tail_lines.map(|v| v.get()).unwrap_or(200) as usize;
    let lines = tokio::task::spawn_blocking(move || mgr.log_tail(&sid, tail))
        .await
        .map_err(|_| ErrorCode::Internal)?
        .map_err(vm_error)?;
    to_value(VmLogResult { lines })
}

/// `vm/list`: các phiên gốc của workspace đang chạy trong máy ảo, mới cập
/// nhật trước, kèm trạng thái máy ảo (không boot gì).
async fn list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmListParams = parse(params)?;
    let state = ctx.state();
    let _workspace = require_workspace(state, &params.workspace_id).await?;
    let loaded: Vec<Arc<SessionActor>> = state
        .sessions
        .read()
        .map(|sessions| {
            sessions
                .values()
                .filter(|actor| actor.workspace_id == params.workspace_id)
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    for actor in &loaded {
        actor.index_now().await;
    }
    let workspace_id = params.workspace_id.clone();
    let rows = state
        .index
        .reader(move |reader: &IndexReader| reader.sessions(&workspace_id))
        .await?;
    let attached = |id: &SessionId| {
        loaded
            .iter()
            .any(|actor| actor.session.id() == id && actor.session.vm_exec().is_some())
    };
    let mut entries: Vec<(SessionId, Option<String>, u64)> = Vec::new();
    let mut candidates = Vec::new();
    for row in rows {
        if row.parent_session_id.is_some() {
            continue;
        }
        candidates.push((row.id.as_str().to_string(), attached(&row.id)));
        entries.push((
            row.id,
            (!row.title.is_empty()).then_some(row.title),
            row.updated.max(0) as u64,
        ));
    }
    let statuses = state.vm.list_sessions(candidates).await;
    let sessions = statuses
        .iter()
        .filter_map(|st| {
            let (session_id, title, updated) = entries
                .iter()
                .find(|(id, _, _)| id.as_str() == st.session_id)?;
            Some(VmSessionSummary {
                session_id: session_id.clone(),
                title: title.clone(),
                updated_ms: safe(*updated),
                status: status_result(session_id, st),
            })
        })
        .collect();
    to_value(VmListResult { sessions })
}
