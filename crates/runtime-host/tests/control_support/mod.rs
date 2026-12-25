//! Shared fixtures for the orchestration worker control integration tests:
//! in-process host on a temp profile, mock OpenAI-chat provider, git repo and
//! a seeded run/task/pending worker.

#![allow(dead_code)]

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::common::{MockProvider, MockStep};
use windagent_gateway_api::{AuthKind, CatalogModel, Protocol, Provider};
use windagent_orchestration_api::{
    OrchDispatch, OrchDispatchState, OrchIsolation, OrchRun, OrchTask, OrchTaskKind, OrchTaskState,
    OrchWorker, OrchWorkerState,
};
use windagent_runtime_host::base::paths::HostPaths;
use windagent_runtime_host::orchestration::worker_log::list_worker_log;
use windagent_runtime_host::sessions::SessionActor;
use windagent_runtime_host::{
    base::settings::{WorkspaceRecord, default_settings},
    state::HostState,
};
use windagent_setting_api::{HostPermissionMode, OrchestrationSettings};
pub use windagent_testkit::git_repo;
use windagent_types::Profile;
use windagent_types::{
    ModelId, ModelRef, OrchDispatchId, OrchRunId, OrchTaskId, ProviderId, SafeU64, WorkspaceId,
};
use windagent_vm_api::SessionExecution;
use windagent_workspace_api::StorageMode;

pub const MOCK_A: &str = "mock-a";
pub const MOCK_B: &str = "mock-b";

pub fn model_ref(provider: &str) -> ModelRef {
    ModelRef {
        provider_id: ProviderId::from(provider),
        model_id: ModelId::from(provider),
    }
}

pub fn write_settings(root: &Path, providers: &[&str]) {
    let config = root.join("config");
    fs::create_dir_all(&config).expect("config dir");
    let mut settings = default_settings();
    settings.default_execution = Some(SessionExecution::Host);
    settings.host_permission_mode = Some(HostPermissionMode::Ask);
    for provider in providers {
        settings.enabled_paid_models.push(model_ref(provider));
    }
    settings.orchestration = Some(OrchestrationSettings {
        enabled: true,
        circuit_breaker_failures: 3,
        max_depth: 2,
        max_parallel_workers: SafeU64::new(2),
        min_free_disk_gb: SafeU64::new(0),
        coordinator_can_approve: true,
        triggers: Default::default(),
        external_workers_enabled: false,
        worker_desktop: false,
    });
    fs::write(
        config.join("settings.json"),
        serde_json::to_vec_pretty(&settings).expect("settings json"),
    )
    .expect("write settings.json");
}

pub async fn open_host(root: &Path) -> Arc<HostState> {
    let config = root.join("config");
    let data = root.join("data");
    let logs = root.join("logs");
    for dir in [&config, &data, &logs] {
        fs::create_dir_all(dir).expect("profile dir");
    }
    let paths = HostPaths::new(Profile::Dev, config, data, logs).expect("host paths");
    let state = HostState::new(paths).expect("host state");
    state.start_recovery();
    state.wait_journals().await;
    let _ = state.index.access().await.expect("index ready");
    state
}

pub async fn register_provider(state: &Arc<HostState>, provider: &str, port: u16) {
    let provider_id = ProviderId::from(provider);
    state
        .gateway
        .upsert_provider(Provider {
            id: provider_id.clone(),
            name: format!("Mock {provider}"),
            protocol: Protocol::OpenaiChat,
            protocols: vec![Protocol::OpenaiChat],
            base_url: format!("http://127.0.0.1:{port}/v1"),
            auth: AuthKind::Bearer,
            include_usage: true,
            reasoning_replay: None,
        })
        .await
        .expect("upsert provider");
    state
        .gateway
        .upsert_model(CatalogModel {
            kind: None,
            provider_id: provider_id.clone(),
            model_id: ModelId::from(provider),
            display_name: format!("Mock {provider}"),
            context_window: Some(64_000),
            max_output_tokens: Some(4096),
            supports_tools: true,
            supports_reasoning: false,
            protocol: Some(Protocol::OpenaiChat),
            price: None,
        })
        .await
        .expect("upsert model");
    state
        .gateway
        .set_credential(provider_id, "wa-test-key".into(), true)
        .await
        .expect("seed test credential");
}

pub async fn open_workspace_with_coordinator(
    state: &Arc<HostState>,
    root: &Path,
) -> (WorkspaceId, windagent_types::SessionId) {
    let provisional = WorkspaceId::from("ws-control");
    state
        .upsert_workspace_record(WorkspaceRecord {
            workspace_id: provisional.clone(),
            root: root.to_string_lossy().into_owned(),
            name: "ws-control".to_string(),
            storage_mode: StorageMode::AppData,
            last_opened: 0,
        })
        .await
        .expect("upsert workspace");
    let actor = state
        .ensure_workspace(&provisional)
        .await
        .expect("workspace");
    let real_id = actor.workspace.id().clone();
    let actor = if real_id == provisional {
        actor
    } else {
        state
            .upsert_workspace_record(WorkspaceRecord {
                workspace_id: real_id.clone(),
                root: root.to_string_lossy().into_owned(),
                name: "ws-control".to_string(),
                storage_mode: StorageMode::AppData,
                last_opened: 0,
            })
            .await
            .expect("upsert real workspace");
        state
            .ensure_workspace(&real_id)
            .await
            .expect("real workspace")
    };
    let coordinator = SessionActor::create(
        Arc::clone(state),
        actor,
        model_ref(MOCK_A),
        Some("Coordinator".to_string()),
        None,
    )
    .await
    .expect("coordinator session");
    let session_id = coordinator.session.id().clone();
    state.register_session(Arc::clone(&coordinator));
    (real_id, session_id)
}

pub fn seed_worker(
    state: &Arc<HostState>,
    coordinator: &windagent_types::SessionId,
    isolation: OrchIsolation,
    model: ModelRef,
    spec: &str,
) -> (OrchDispatchId, OrchTaskId, OrchRunId) {
    let store = &state.work;
    let run_id = OrchRunId::from("run_control");
    let task_id = OrchTaskId::from("task_control");
    let dispatch_id = OrchDispatchId::from("disp_control");
    let now = SafeU64::new(1_000);
    store
        .insert_orch_run(&OrchRun {
            id: run_id.clone(),
            objective: "kiểm tra điều khiển worker".to_string(),
            coordinator_session_id: coordinator.clone(),
            created_ms: now,
            updated_ms: now,
        })
        .expect("insert run");
    store
        .insert_orch_task(&OrchTask {
            id: task_id.clone(),
            run_id: run_id.clone(),
            parent_id: None,
            kind: OrchTaskKind::Work,
            title: "Viết tệp".to_string(),
            spec: spec.to_string(),
            deps: Vec::new(),
            state: OrchTaskState::Dispatched,
            result: None,
            note: None,
            attempt: SafeU64::new(0),
            created_ms: now,
            updated_ms: now,
        })
        .expect("insert task");
    store
        .insert_orch_dispatch(&OrchDispatch {
            id: dispatch_id.clone(),
            run_id: run_id.clone(),
            task_id: task_id.clone(),
            retry_of: None,
            state: OrchDispatchState::Pending,
            worker: OrchWorker {
                agent: "internal".to_string(),
                model_ref: Some(model),
                effort: None,
                kind: None,
                isolation,
                worktree_id: None,
                session_id: None,
                state: OrchWorkerState::Starting,
                last_error: None,
            },
            depth: SafeU64::new(0),
            outcome: None,
            summary: None,
            files_modified: Vec::new(),
            changeset_id: None,
            created_ms: SafeU64::new(1_100),
            updated_ms: SafeU64::new(1_100),
        })
        .expect("insert dispatch");
    (dispatch_id, task_id, run_id)
}

/// Keeps the mock servers alive; dropped on a plain OS thread because
/// `MockProvider` shuts its own runtime down with a blocking call.
pub struct Mocks(Option<MockProvider>);

impl Mocks {
    pub fn start(steps: Vec<MockStep>) -> Self {
        Self(Some(MockProvider::start(steps)))
    }

    pub fn get(&self) -> &MockProvider {
        self.0.as_ref().expect("mock provider")
    }
}

impl Drop for Mocks {
    fn drop(&mut self) {
        if let Some(mock) = self.0.take() {
            let _ = std::thread::spawn(move || drop(mock)).join();
        }
    }
}

pub fn now() -> SafeU64 {
    SafeU64::new(u64::try_from(windagent_clock::now_ms().max(0)).unwrap_or(0))
}

pub async fn wait_for<F, Fut>(timeout: Duration, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = Instant::now() + timeout;
    loop {
        if check().await {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for condition");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

pub fn log_texts(state: &Arc<HostState>, worker: &OrchDispatchId) -> Vec<String> {
    let page = list_worker_log(&state.work, worker, None, Some(200)).expect("log page");
    page.items.into_iter().map(|entry| entry.text).collect()
}
