//! PH15 (TASK-ORCH-015): `orch/gate.resolve` RPC for the "Cần bạn" inbox,
//! exercised through the real host binary.

mod common;

use common::{HostProcess, ProfileFixture, WorkspaceFixture, error_code};
use serde_json::{Value, json};
use windagent_protocol::v3::{
    OrchGate, OrchGateId, OrchGateState, OrchRun, OrchRunId, OrchTask, OrchTaskId, OrchTaskState,
    SafeU64, SessionId,
};
use windagent_runtime_host::scheduler::store::SchedulerStore;
use windagent_store::ProfileRoot;

fn enable_orchestration(host: &mut HostProcess) {
    let mut settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    settings["orchestration"] = json!({ "enabled": true, "min_free_disk_gb": 0 });
    let saved = host.request("settings/update", json!({ "settings": settings }));
    assert!(saved.get("error").is_none(), "{saved}");
}

fn orch_updates(frames: &[Value]) -> Vec<Value> {
    frames
        .iter()
        .filter(|frame| frame["method"] == "orch/update")
        .map(|frame| frame["params"].clone())
        .collect()
}

fn change_types(updates: &[Value]) -> Vec<&str> {
    updates
        .iter()
        .map(|update| update["change"]["type"].as_str().unwrap_or(""))
        .collect()
}

fn change_log_len(profile: &ProfileFixture) -> i64 {
    let path = ProfileRoot::new(profile.root().to_path_buf()).schedules_path();
    let conn = rusqlite::Connection::open(path).expect("open scheduler db");
    conn.query_row("SELECT COUNT(*) FROM orch_changes", [], |row| row.get(0))
        .expect("count orch_changes")
}

fn seed_gate_fixture(profile: &ProfileFixture) -> (OrchRunId, OrchTaskId, OrchGateId) {
    let run_id = OrchRunId::from("run_gate");
    let task_id = OrchTaskId::from("task_gate");
    let gate_id = OrchGateId::from("gate_seed");
    let store =
        SchedulerStore::open(&ProfileRoot::new(profile.root().to_path_buf()).schedules_path())
            .unwrap();
    store
        .insert_orch_run(&OrchRun {
            id: run_id.clone(),
            objective: "Gate seed run".to_string(),
            coordinator_session_id: SessionId::from("sess_gate"),
            created_ms: SafeU64::new(1_000),
            updated_ms: SafeU64::new(1_000),
        })
        .unwrap();
    let task = |id: &str, state: OrchTaskState, offset: u64| OrchTask {
        id: OrchTaskId::from(id),
        run_id: run_id.clone(),
        parent_id: None,
        kind: Default::default(),
        title: format!("Task {id}"),
        spec: "spec".to_string(),
        deps: Vec::new(),
        state,
        result: None,
        note: None,
        attempt: SafeU64::new(0),
        created_ms: SafeU64::new(1_100 + offset),
        updated_ms: SafeU64::new(1_100 + offset),
    };
    store
        .insert_orch_task(&task("task_gate", OrchTaskState::Blocked, 0))
        .unwrap();
    store
        .insert_orch_task(&task("task_opt", OrchTaskState::Blocked, 10))
        .unwrap();
    store
        .insert_orch_task(&task("task_timeout", OrchTaskState::Blocked, 20))
        .unwrap();
    let gate = |id: &str,
                task_id: &str,
                question: &str,
                options: &[&str],
                state: OrchGateState,
                created: u64| OrchGate {
        id: OrchGateId::from(id),
        run_id: run_id.clone(),
        task_id: OrchTaskId::from(task_id),
        question: question.to_string(),
        options: options.iter().map(|option| (*option).to_string()).collect(),
        state,
        resolution: None,
        created_ms: SafeU64::new(created),
        resolved_ms: None,
    };
    store
        .insert_orch_gate(&gate(
            "gate_seed",
            "task_gate",
            "Dùng DB nào?",
            &["PostgreSQL", "SQLite"],
            OrchGateState::Pending,
            1_400,
        ))
        .unwrap();
    store
        .insert_orch_gate(&gate(
            "gate_opt",
            "task_opt",
            "Chọn màu?",
            &["a", "b"],
            OrchGateState::Pending,
            1_500,
        ))
        .unwrap();
    store
        .insert_orch_gate(&gate(
            "gate_timeout",
            "task_timeout",
            "Hết hạn?",
            &[],
            OrchGateState::Timeout,
            1_600,
        ))
        .unwrap();
    (run_id, task_id, gate_id)
}

fn task_state(host: &mut HostProcess, run_id: &OrchRunId, task_id: &OrchTaskId) -> String {
    let detail = host.request("orch/run.get", json!({ "run_id": run_id.as_str() }));
    assert!(detail.get("error").is_none(), "{detail}");
    detail["result"]["tasks"]
        .as_array()
        .and_then(|tasks| tasks.iter().find(|task| task["id"] == task_id.as_str()))
        .and_then(|task| task["state"].as_str())
        .unwrap_or("")
        .to_string()
}

#[test]
fn gate_resolve_rpc_is_receipted_unblocks_the_task_and_pushes_updates() {
    let profile = ProfileFixture::new();
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let (run_id, task_id, _gate_id) = seed_gate_fixture(&profile);

    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    host.open_workspace(workspace.path());

    // Rows logged before host startup are dropped, not replayed.
    assert!(orch_updates(&host.received_frames()).is_empty());

    // Disabled orchestration rejects the action.
    let disabled = host.request(
        "orch/gate.resolve",
        json!({ "gate_id": "gate_seed", "resolution": "PostgreSQL", "request_id": "gate-req-0" }),
    );
    assert_eq!(error_code(&disabled), "policy_denied", "{disabled}");

    enable_orchestration(&mut host);
    assert_eq!(task_state(&mut host, &run_id, &task_id), "blocked");

    let resolved = host.request(
        "orch/gate.resolve",
        json!({ "gate_id": "gate_seed", "resolution": "PostgreSQL", "request_id": "gate-req-1" }),
    );
    assert!(resolved.get("error").is_none(), "{resolved}");
    let gate = resolved["result"]["gate"].clone();
    assert_eq!(gate["id"], "gate_seed");
    assert_eq!(gate["state"], "resolved");
    assert_eq!(gate["resolution"], "PostgreSQL");
    assert!(gate["resolved_ms"].as_u64().is_some(), "{gate}");
    assert_eq!(task_state(&mut host, &run_id, &task_id), "ready");

    let updates = orch_updates(&host.received_frames());
    assert_eq!(
        change_types(&updates),
        vec!["gate_upserted", "task_upserted", "run_upserted"],
        "{updates:?}"
    );
    assert_eq!(updates[0]["change"]["gate"]["resolution"], "PostgreSQL");
    assert_eq!(updates[1]["change"]["task"]["state"], "ready");
    assert_eq!(updates[2]["change"]["run"]["id"], run_id.as_str());
    assert!(
        updates
            .iter()
            .all(|update| update["run_id"] == run_id.as_str())
    );

    // Replaying the same request_id returns the stored gate and emits nothing.
    let replayed = host.request(
        "orch/gate.resolve",
        json!({ "gate_id": "gate_seed", "resolution": "PostgreSQL", "request_id": "gate-req-1" }),
    );
    assert!(replayed.get("error").is_none(), "{replayed}");
    assert_eq!(replayed["result"]["gate"], gate);
    assert_eq!(orch_updates(&host.received_frames()).len(), 3);

    // Same request_id with a different payload conflicts.
    let conflict = host.request(
        "orch/gate.resolve",
        json!({ "gate_id": "gate_seed", "resolution": "SQLite", "request_id": "gate-req-1" }),
    );
    assert_eq!(error_code(&conflict), "request_conflict", "{conflict}");
    assert_eq!(orch_updates(&host.received_frames()).len(), 3);

    // A new request_id with the same answer is an idempotent no-op.
    let same = host.request(
        "orch/gate.resolve",
        json!({ "gate_id": "gate_seed", "resolution": "PostgreSQL", "request_id": "gate-req-2" }),
    );
    assert!(same.get("error").is_none(), "{same}");
    assert_eq!(same["result"]["gate"]["state"], "resolved");
    assert_eq!(orch_updates(&host.received_frames()).len(), 3);

    // A new request_id with a different answer loses (first answer wins).
    let lost = host.request(
        "orch/gate.resolve",
        json!({ "gate_id": "gate_seed", "resolution": "SQLite", "request_id": "gate-req-3" }),
    );
    assert_eq!(error_code(&lost), "answer_conflict", "{lost}");
    assert_eq!(orch_updates(&host.received_frames()).len(), 3);

    // Resolution must be one of the gate options; a failed attempt stores no receipt.
    let invalid = host.request(
        "orch/gate.resolve",
        json!({ "gate_id": "gate_opt", "resolution": "c", "request_id": "gate-req-4" }),
    );
    assert_eq!(error_code(&invalid), "invalid_params", "{invalid}");
    assert_eq!(orch_updates(&host.received_frames()).len(), 3);
    let resolved_opt = host.request(
        "orch/gate.resolve",
        json!({ "gate_id": "gate_opt", "resolution": "a", "request_id": "gate-req-4" }),
    );
    assert!(resolved_opt.get("error").is_none(), "{resolved_opt}");
    assert_eq!(resolved_opt["result"]["gate"]["resolution"], "a");
    let updates = orch_updates(&host.received_frames());
    assert_eq!(updates.len(), 6, "{updates:?}");
    assert_eq!(updates[3]["change"]["gate"]["id"], "gate_opt");

    // A timed-out gate and an unknown gate are rejected.
    let timed_out = host.request(
        "orch/gate.resolve",
        json!({ "gate_id": "gate_timeout", "resolution": "x", "request_id": "gate-req-5" }),
    );
    assert_eq!(error_code(&timed_out), "lifecycle_conflict", "{timed_out}");
    let missing = host.request(
        "orch/gate.resolve",
        json!({ "gate_id": "gate_missing", "resolution": "x", "request_id": "gate-req-6" }),
    );
    assert_eq!(error_code(&missing), "not_found", "{missing}");
    let blank = host.request(
        "orch/gate.resolve",
        json!({ "gate_id": "gate_opt", "resolution": "   ", "request_id": "gate-req-7" }),
    );
    assert_eq!(error_code(&blank), "invalid_params", "{blank}");
    assert_eq!(orch_updates(&host.received_frames()).len(), 6);

    assert_eq!(host.shutdown().code(), Some(0));
    assert_eq!(
        change_log_len(&profile),
        0,
        "the change log must be empty after the flush"
    );
}
