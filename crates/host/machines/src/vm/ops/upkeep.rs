//! Vận hành máy ảo: `vm/orphans` (dọn máy ảo mồ côi) và `vm/gui_template`
//! (template scratch GUI).

use std::sync::Arc;

use windagent_types::{Failure, SessionId};
use windagent_vm_api::{
    VmGuiTemplateParams, VmGuiTemplateResult, VmOrphansParams, VmOrphansResult,
};

use crate::vm::Machines;
use crate::vm::session::VmSessionManager;

pub async fn orphans(
    state: &Arc<Machines>,
    params: VmOrphansParams,
) -> Result<VmOrphansResult, Failure> {
    let live = state.live_session_ids().await;
    let live = live.into_iter().map(SessionId::from).collect();
    let shared_vm = VmSessionManager::default_vm_name(&state.settings_snapshot());
    state.vm.own.orphans(live, shared_vm, params.apply).await
}

pub async fn gui_template(
    state: &Arc<Machines>,
    params: VmGuiTemplateParams,
) -> Result<VmGuiTemplateResult, Failure> {
    let settings = state.settings_snapshot();
    if VmSessionManager::shared_sessions_enabled(&settings) {
        let vm = VmSessionManager::default_vm_name(&settings);
        return state.vm.shared.gui_template(vm, params.build).await;
    }
    state.vm.own.gui_template(params.build).await
}
