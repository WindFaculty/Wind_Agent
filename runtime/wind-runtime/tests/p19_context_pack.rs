//! P19 Context Pack + durable working set runtime acceptance.
//!
//! The coding loop persists the task-scoped working set through SQLite; after
//! a restart the stored state is reloaded and revalidated against the real
//! workspace, so an entry whose content moved while the runtime was down is
//! invalidated instead of trusted.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use wind_adapters::agent::working_set::StorageWorkingSetStore;
use wind_adapters::persistence::WorkingSetRepository;
use wind_agent::ports::working_set_store::WorkingSetStore;
use wind_agent::TurnState;
use wind_kernel::{PrincipalId, SystemClock, TurnId};
use wind_model::domain::{ModelStreamEvent, ProviderError};
use wind_platform::database::{
    ConnectionSettings, OwnerInfo, ReadPool, Storage, StorageOptions, StoragePaths,
};
use wind_runtime::{
    AgentSettings, CancelToken, CodingOutcome, CommandKind, ConsumeOutcome, CostRoutingSettings,
    GatewayConsumer, GatewaySettings, LoggingMode, ProviderConfig, ProviderInstanceSettings,
    RuntimeOptions, SessionId, WindRuntime,
};

#[derive(Default)]
struct Collect {
    text: String,
}

impl GatewayConsumer for Collect {
    fn on_event(&mut self, event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError> {
        if let ModelStreamEvent::TextDelta { text } = event {
            self.text.push_str(text);
        }
        Ok(ConsumeOutcome::Continue)
    }
}

fn scripted_config(scenario: &str) -> ProviderConfig {
    let model = "scripted/main";
    ProviderConfig {
        config_version: 1,
        default_instance: Some("scripted-main".to_string()),
        instances: vec![ProviderInstanceSettings {
            id: "scripted-main".to_string(),
            provider: "scripted".to_string(),
            protocol: "scripted".to_string(),
            endpoint: None,
            credential_ref: None,
            model: model.to_string(),
            scenario: Some(scenario.to_string()),
            fallback_models: Vec::new(),
            connect_timeout_ms: None,
            first_token_timeout_ms: None,
            idle_timeout_ms: None,
            overall_timeout_ms: None,
            max_output_tokens: None,
        }],
        gateway: GatewaySettings {
            max_concurrent_requests: 2,
            max_request_duration_ms: 30_000,
            max_input_tokens: Some(100_000),
            max_output_tokens: Some(16_384),
            max_estimated_cost_usd: None,
            retry_max_attempts: 1,
            retry_base_backoff_ms: 1,
            retry_max_backoff_ms: 2,
            fallback_enabled: false,
            buffer_events: 16,
            acquire_timeout_ms: 2_000,
            ..GatewaySettings::default()
        },
        agent: AgentSettings {
            model: Some(model.to_string()),
            reserved_output_tokens: 256,
            safety_reserve_tokens: 64,
            context_strategy: "reject".to_string(),
            model_route: "router".to_string(),
            product_instruction: None,
            workspace_instruction: None,
        },
        cost: CostRoutingSettings::default(),
        loaded_files: Vec::new(),
    }
}

fn open(workspace: &Path, scenario: &str) -> WindRuntime {
    let mut options = RuntimeOptions::new(workspace);
    options.logging_mode = LoggingMode::External;
    options.artifact_grace = Some(std::time::Duration::from_millis(0));
    options.provider_config = Some(scripted_config(scenario));
    options.env = Some(BTreeMap::new());
    options.principal_id = Some(PrincipalId::new("prn_p19").unwrap());
    WindRuntime::open(options).expect("runtime opens")
}

fn write_policy(root: &Path) {
    let config = root.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("policy.toml"),
        r#"
version = 1
default_read_only = "ALLOW"
default_mutation = "ALLOW"
default_external = "DENY"
hard_deny_outside_workspace = true
hard_deny_sandbox_unavailable = true
"#,
    )
    .unwrap();
}

fn write_fixture(root: &Path) {
    std::fs::write(root.join("bug.txt"), "broken\n").unwrap();
    std::fs::write(
        root.join("check.cmd"),
        "@echo off\r\nfindstr /C:\"fixed\" bug.txt >NUL\r\nif %errorlevel%==0 (exit /b 0) else (exit /b 1)\r\n",
    )
    .unwrap();
}

fn command(
    runtime: &WindRuntime,
    kind: CommandKind,
    payload: BTreeMap<&str, serde_json::Value>,
) -> serde_json::Value {
    let map: serde_json::Map<String, serde_json::Value> = payload
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect();
    let envelope = runtime
        .build_command(kind, map, None)
        .expect("command builds");
    let receipt = runtime.execute(&envelope).expect("command executes");
    receipt.result.unwrap_or(serde_json::Value::Null)
}

fn active_session(runtime: &WindRuntime, workspace: &Path) -> SessionId {
    let resolved = runtime
        .sessions
        .ensure_workspace(workspace)
        .expect("workspace");
    let mut payload = BTreeMap::new();
    payload.insert(
        "workspace_id",
        serde_json::json!(resolved.workspace_id.as_str()),
    );
    payload.insert("mode", serde_json::json!("new"));
    let created = command(runtime, CommandKind::SessionCreate, payload);
    let session_id = SessionId::new(created["session_id"].as_str().unwrap()).unwrap();
    let mut payload = BTreeMap::new();
    payload.insert("session_id", serde_json::json!(session_id.as_str()));
    command(runtime, CommandKind::SessionStart, payload);
    session_id
}

fn verify_ok() -> Option<(String, Vec<String>)> {
    Some((
        "findstr".to_string(),
        vec!["/C:fixed".to_string(), "bug.txt".to_string()],
    ))
}

fn read_pool(root: &Path) -> ReadPool {
    let paths = StoragePaths::from_workspace(root, ".wind").unwrap();
    ReadPool::new(
        paths.database_path(),
        ConnectionSettings {
            durability: wind_platform::database::Durability::Normal,
            busy_timeout_ms: 5_000,
        },
        1,
    )
}

/// Run `p15-duplicate-read` to completion so the working set records a read,
/// a suppressed duplicate and an edit of `bug.txt`.
fn run_fixture_task(root: &Path) -> TurnId {
    let runtime = open(root, "p15-duplicate-read");
    let session = active_session(&runtime, root);
    let mut consumer = Collect::default();
    let cancel = CancelToken::new();
    let outcome = runtime
        .agents
        .coding_task(
            &session,
            "Fix the bug",
            root,
            verify_ok(),
            None,
            &mut consumer,
            &cancel,
        )
        .expect("coding task runs");
    assert!(
        matches!(outcome.report.outcome, CodingOutcome::Completed { .. }),
        "fixture task must complete: {:?}",
        outcome.report.outcome
    );
    let turn_id = outcome.turn_id.clone();
    let turn = read_pool(root)
        .with_connection({
            let turn_id = turn_id.clone();
            move |conn| wind_adapters::persistence::TurnRepository.get(conn, &turn_id)
        })
        .unwrap()
        .unwrap();
    assert_eq!(turn.state, TurnState::Completed);
    runtime.shutdown().expect("runtime shuts down");
    turn_id
}

fn open_store(root: &Path) -> (Arc<Storage>, StorageWorkingSetStore) {
    let paths = StoragePaths::from_workspace(root, ".wind").unwrap();
    let storage = Arc::new(
        Storage::open(paths, StorageOptions::default(), OwnerInfo::new("p19-test"))
            .expect("storage reopens after restart"),
    );
    let store = StorageWorkingSetStore::new(
        Arc::clone(&storage),
        Arc::new(SystemClock),
        Some(root.to_path_buf()),
    );
    (storage, store)
}

#[test]
fn working_set_survives_a_restart_and_revalidates_on_load() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    let turn_id = run_fixture_task(dir.path());
    assert_eq!(
        std::fs::read_to_string(dir.path().join("bug.txt")).unwrap(),
        "fixed\n"
    );

    let (storage, store) = open_store(dir.path());
    let loaded = store
        .load(&turn_id)
        .expect("stored working set loads")
        .expect("a row exists for the turn");
    let file = loaded
        .active_files
        .iter()
        .find(|file| file.path == "bug.txt")
        .expect("bug.txt is remembered");
    assert_eq!(file.detail, "written ok");
    let current = wind_workspace::hash_file(&dir.path().join("bug.txt"))
        .unwrap()
        .unwrap();
    assert_eq!(
        file.hash.as_deref(),
        Some(current.as_str()),
        "the stored hash matches the workspace, so the entry stays current"
    );
    assert_eq!(loaded.changed_files.len(), 1);
    assert!(loaded.effect_revision >= 1);
    storage.shutdown();
}

#[test]
fn stale_working_set_entries_are_invalidated_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    let turn_id = run_fixture_task(dir.path());

    // The file moves on while the runtime is down (dirty workspace).
    std::fs::write(dir.path().join("bug.txt"), "changed elsewhere\n").unwrap();

    let (storage, store) = open_store(dir.path());
    let loaded = store
        .load(&turn_id)
        .expect("stored working set loads")
        .expect("a row exists for the turn");
    assert!(
        !loaded
            .active_files
            .iter()
            .any(|file| file.path == "bug.txt"),
        "a stale hash is invalidated, never trusted"
    );
    assert!(loaded.changed_files.is_empty());
    storage.shutdown();
}

#[test]
fn the_working_set_row_is_scoped_to_its_turn() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    let turn_id = run_fixture_task(dir.path());

    let (storage, store) = open_store(dir.path());
    assert!(store.load(&turn_id).unwrap().is_some());
    // Only this turn owns the row; a different turn has no working set.
    let other = TurnId::new("trn_other").unwrap();
    assert!(store.load(&other).unwrap().is_none());
    let count: i64 = storage
        .read(|conn| {
            conn.raw()
                .query_row("SELECT COUNT(*) FROM working_sets", [], |row| row.get(0))
                .map_err(wind_platform::database::StorageError::from)
        })
        .unwrap();
    assert_eq!(count, 1, "one working set per turn, never a global one");
    storage.shutdown();
}

#[test]
fn completed_working_set_is_readable_through_the_repository() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    let turn_id = run_fixture_task(dir.path());

    let (storage, _store) = open_store(dir.path());
    let row = storage
        .read(|conn| WorkingSetRepository.get(conn, &turn_id))
        .unwrap()
        .expect("row exists");
    assert_eq!(row.schema_version, wind_context::WORKING_SET_SCHEMA_VERSION);
    assert!(row.payload.contains("\"path\":\"bug.txt\""));
    storage.shutdown();
}
