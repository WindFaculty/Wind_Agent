//! Which machine shows the screen of a session.

use std::sync::Arc;

use windagent_host_base::base::paths::HostPaths;
use windagent_host_core::state::HostState;
use windagent_host_machines::vm::ops::display::*;
use windagent_host_sessions::sessions::SessionActor;
use windagent_host_sessions::sessions::WorkspaceActor;

async fn test_host_and_actor() -> (std::path::PathBuf, Arc<HostState>, Arc<SessionActor>) {
    let dir = std::env::temp_dir().join(format!(
        "wa-vm-display-route-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let ws_dir = dir.join("workspace");
    std::fs::create_dir_all(&ws_dir).expect("workspace dir");
    let profile_dir = dir.join("profile");
    let paths = HostPaths::from_root(windagent_types::Profile::Dev, &profile_dir).expect("paths");
    let state = HostState::new(paths).expect("HostState");
    let workspace = state.registry.open(&ws_dir).expect("open workspace");
    let ws_actor = WorkspaceActor::open(
        Arc::clone(&state),
        workspace,
        windagent_workspace_api::StorageMode::AppData,
    )
    .await
    .expect("WorkspaceActor");
    let actor = SessionActor::create(
        Arc::clone(&state),
        Arc::clone(&ws_actor),
        windagent_types::ModelRef {
            provider_id: windagent_types::ProviderId::from("mock"),
            model_id: windagent_types::ModelId::from("mock-model"),
        },
        Some("Route test".to_string()),
        None,
    )
    .await
    .expect("SessionActor");
    (dir, state, actor)
}

#[tokio::test]
async fn dinh_tuyen_man_hinh_theo_loai_phien_shared_va_legacy() {
    let (dir, state, actor) = test_host_and_actor().await;
    let sid = actor.session.id().clone();
    assert!(
        shared_display_target(&state, &actor).await.is_none(),
        "phiên không có metadata proxy là phiên cũ (dùng VmService::display)"
    );
    let meta = windagent_host_machines::vm::session::VmProxyMetadata {
        version: 1,
        session_id: sid.as_str().to_string(),
        vm_name: "default".to_string(),
        workspace_root: "C:/ws".to_string(),
        model_ref: windagent_types::ModelRef::auto(),
        last_acked_seq: 0,
        exec_id: None,
        pack_manifest: windagent_host_machines::guest_io::PackManifest::default(),
        closed: false,
        gui_enabled: true,
        worker: false,
    };
    let meta_path =
        windagent_host_machines::vm::session::metadata_path_for(actor.session.log_path());
    std::fs::write(&meta_path, serde_json::to_vec(&meta).expect("json")).expect("ghi meta");
    let target = shared_display_target(&state, &actor)
        .await
        .expect("phiên dùng chung định tuyến sang AgentVm");
    assert_eq!(target.vm_name, "default");
    assert!(target.gui_enabled);
    assert!(target.proxy.is_none());
    state.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}
