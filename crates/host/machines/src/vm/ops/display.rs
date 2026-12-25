//! Màn hình máy ảo trực tiếp: `vm/display_*`.

use std::sync::Arc;

use windagent_agent_api::guest::HUMAN_CONTROLS_REASON;
use windagent_host_sessions::sessions::SessionActor;
use windagent_types::{ErrorCode, Failure};
use windagent_vm_api::{
    SharedScreen, VmDisplayCloseParams, VmDisplayCloseResult, VmDisplayLeaseHolder,
    VmDisplayLeaseParams, VmDisplayLeaseResult, VmDisplayOpenParams, VmDisplayOpenResult,
    VmDisplayStatusParams, VmDisplayStatusResult, VmDisplayTicketParams, VmDisplayTicketResult,
};

use crate::vm::Machines;
use crate::vm::session::VmSessionProxy;

/// A session in a shared machine.
pub struct SharedDisplayTarget {
    pub vm_name: String,
    pub gui_enabled: bool,
    pub proxy: Option<Arc<VmSessionProxy>>,
}

pub async fn shared_display_target(
    state: &Machines,
    actor: &SessionActor,
) -> Option<SharedDisplayTarget> {
    if let Some(proxy) = state.vm_sessions.get(actor.session.id()).await {
        return Some(SharedDisplayTarget {
            vm_name: proxy.vm_name().to_string(),
            gui_enabled: proxy.gui_enabled(),
            proxy: Some(proxy),
        });
    }
    let meta = crate::vm::session::read_proxy_metadata(actor.session.log_path())
        .ok()
        .flatten()?;
    Some(SharedDisplayTarget {
        vm_name: meta.vm_name,
        gui_enabled: meta.gui_enabled,
        proxy: None,
    })
}

pub async fn display_open(
    state: &Arc<Machines>,
    params: VmDisplayOpenParams,
) -> Result<VmDisplayOpenResult, Failure> {
    let actor = state.open_session(&params.session_id).await?;
    let result = if let Some(shared) = shared_display_target(state, &actor).await {
        state
            .vm
            .screens
            .check_shared(shared.vm_name.clone())
            .await?;
        if shared.gui_enabled {
            // Máy vừa bật lại: nối lại phiên thì màn hình của nó mới được dựng.
            let connected = state.vm_sessions.connected(state, &actor).await;
            connected.map_err(|message| Failure::new(ErrorCode::Internal, message))?;
        }
        let screen = SharedScreen {
            vm: shared.vm_name,
            gui: shared.gui_enabled,
        };
        state.vm.screens.open(params, Some(screen)).await?
    } else {
        if actor.session.vm_exec().is_none() {
            return Err(Failure::new(
                ErrorCode::InvalidParams,
                "Phiên này không chạy trong máy ảo nên không mở được màn hình.",
            ));
        }
        state.vm.screens.open(params, None).await?
    };
    // Keep host-side GUI input blocking aligned with the relay lease holder.
    actor.session.set_gui_input_blocked(
        (result.holder == VmDisplayLeaseHolder::Human).then(|| HUMAN_CONTROLS_REASON.to_string()),
    );
    Ok(result)
}

pub async fn display_close(
    state: &Arc<Machines>,
    params: VmDisplayCloseParams,
) -> Result<VmDisplayCloseResult, Failure> {
    let actor = state.open_session(&params.session_id).await?;
    let shared = shared_display_target(state, &actor).await;
    let vm_name = shared.as_ref().map(|shared| shared.vm_name.clone());
    let closed = state.vm.screens.close(params.session_id.clone(), vm_name);
    let closed = closed.await;
    // The agent may act again even when the service did not answer.
    actor.session.set_gui_input_blocked(None);
    if let Some(proxy) = shared.and_then(|shared| shared.proxy) {
        let _ = proxy.set_gui_lease(VmDisplayLeaseHolder::Agent).await;
    }
    closed?;
    Ok(VmDisplayCloseResult {
        session_id: params.session_id,
    })
}

pub async fn display_status(
    state: &Arc<Machines>,
    params: VmDisplayStatusParams,
) -> Result<VmDisplayStatusResult, Failure> {
    let actor = state.open_session(&params.session_id).await?;
    let shared = shared_display_target(state, &actor).await;
    let vm_name = shared.map(|shared| shared.vm_name);
    state.vm.screens.status(params.session_id, vm_name).await
}

pub async fn display_ticket(
    state: &Arc<Machines>,
    params: VmDisplayTicketParams,
) -> Result<VmDisplayTicketResult, Failure> {
    let actor = state.open_session(&params.session_id).await?;
    let shared = shared_display_target(state, &actor).await;
    let vm_name = shared.map(|shared| shared.vm_name);
    let ws_url = state.vm.screens.ticket(params.session_id, vm_name).await?;
    Ok(VmDisplayTicketResult { ws_url })
}

pub async fn display_lease(
    state: &Arc<Machines>,
    params: VmDisplayLeaseParams,
) -> Result<VmDisplayLeaseResult, Failure> {
    let actor = state.open_session(&params.session_id).await?;
    let shared = shared_display_target(state, &actor).await;
    let vm_name = shared.as_ref().map(|shared| shared.vm_name.clone());
    let holder = state
        .vm
        .screens
        .set_holder(params.session_id.clone(), vm_name, params.holder)
        .await?;
    actor.session.set_gui_input_blocked(
        (holder == VmDisplayLeaseHolder::Human).then(|| HUMAN_CONTROLS_REASON.to_string()),
    );
    if let Some(proxy) = shared.and_then(|shared| shared.proxy) {
        proxy.set_gui_lease(holder).await.map_err(|error| {
            eprintln!(
                "windagent-runtime-host: báo lease GUI cho phiên {} lỗi: {error}",
                params.session_id
            );
            Failure::new(ErrorCode::Internal, error)
        })?;
    }
    Ok(VmDisplayLeaseResult {
        session_id: params.session_id,
        holder,
    })
}
