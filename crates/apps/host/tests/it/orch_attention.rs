//! PH15 (TASK-ORCH-015): `orchestration.gate.resolve` RPC for the "Cần bạn" inbox,
//! exercised through the real host binary.

use crate::common;

use common::v4::Client;
use common::{ProfileFixture, WorkspaceFixture};
use serde_json::{Value, json};
use windagent_disk::ProfileRoot;
use windagent_orchestration_api::{OrchGate, OrchGateState, OrchRun, OrchTask, OrchTaskState};
use windagent_runtime_host::work::WorkStore;
use windagent_types::{OrchGateId, OrchRunId, OrchTaskId, SafeU64, SessionId};

fn change_types(updates: &[Value]) -> Vec<&str> {
    updates
        .iter()
        .map(|update| update["type"].as_str().unwrap_or(""))
        .collect()
}

fn change_log_len(profile: &ProfileFixture) -> i64 {
    let path = ProfileRoot::new(profile.root().to_path_buf()).work_db();
    let conn = rusqlite::Connection::open(path).expect("open scheduler db");
    conn.query_row("SELECT COUNT(*) FROM orch_changes", [], |row| row.get(0))
        .expect("count orch_changes")
}

fn seed_gate_fixture(
    profile: &ProfileFixture,
    coordinator_session_id: SessionId,
) -> (OrchRunId, OrchTaskId, OrchGateId) {
    let run_id = OrchRunId::from("run_gate");
    let task_id = OrchTaskId::from("task_gate");
    let gate_id = OrchGateId::from("gate_seed");
    let store = WorkStore::open(&ProfileRoot::new(profile.root().to_path_buf()).work_db()).unwrap();
    store
        .insert_orch_run(&OrchRun {
            id: run_id.clone(),
            objective: "Gate seed run".to_string(),
            coordinator_session_id,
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

fn task_state(host: &mut Client, run_id: &OrchRunId, task_id: &OrchTaskId) -> String {
    let detail = host.call(
        "orchestration.run.get",
        json!({ "run_id": run_id.as_str() }),
    );
    detail["tasks"]
        .as_array()
        .and_then(|tasks| {
            tasks
                .iter()
                .find(|task| task["task_id"] == task_id.as_str())
        })
        .and_then(|task| task["state"].as_str())
        .unwrap_or("")
        .to_string()
}

#[test]
fn gate_resolve_rpc_is_receipted_unblocks_the_task_and_pushes_updates() {
    let profile = ProfileFixture::new();
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let (mut setup, _) = Client::open(&profile);
    let workspace_id = setup.open_workspace(workspace.path());
    let session = setup.new_session(&workspace_id, "auto");
    let coordinator = SessionId::from(session.as_str());
    setup.close();
    let (run_id, task_id, _gate_id) = seed_gate_fixture(&profile, coordinator);

    let (mut host, _) = Client::open(&profile);
    host.open_workspace(workspace.path());

    let topic = format!("orchestration:{run_id}");
    // Establish the snapshot before watching changes to the seeded data.
    let started = host.subscribe(&[&topic]);
    assert_eq!(
        started["topics"][0]["watermark"]["seq"], 0,
        "startup must not publish the old rows"
    );
    host.call("event.unsubscribe", json!({ "topics": [topic] }));
    let snapshot = host.call(
        "orchestration.run.get",
        json!({ "run_id": run_id.as_str() }),
    );
    host.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": topic, "since": snapshot["watermark"] }] }),
    );

    // Rows logged before host startup are dropped, not replayed.
    assert!(host.topic_events(&topic).is_empty());
    assert_eq!(
        change_log_len(&profile),
        0,
        "startup must clear the change log"
    );

    // Disabled orchestration rejects the action.
    host.set_orchestration(false);
    let disabled = host.reply_with_request_id(
        "orchestration.gate.resolve",
        json!({ "gate_id": "gate_seed", "resolution": "PostgreSQL" }),
        "gate-req-0",
    );
    assert_eq!(
        disabled["error"]["data"]["code"], "policy_denied",
        "{disabled}"
    );

    host.set_orchestration(true);
    assert_eq!(task_state(&mut host, &run_id, &task_id), "blocked");

    let resolved = host.reply_with_request_id(
        "orchestration.gate.resolve",
        json!({ "gate_id": "gate_seed", "resolution": "PostgreSQL" }),
        "gate-req-1",
    );
    assert!(resolved.get("error").is_none(), "{resolved}");
    let gate = resolved["result"].clone();
    assert_eq!(gate["gate_id"], "gate_seed");
    assert_eq!(gate["state"], "resolved");
    assert_eq!(gate["resolution"], "PostgreSQL");
    assert!(gate["resolved_ms"].as_u64().is_some(), "{gate}");
    assert_eq!(task_state(&mut host, &run_id, &task_id), "ready");

    host.event(&topic, "run.updated");
    let updates = host.topic_events(&topic);
    assert_eq!(
        change_types(&updates),
        vec!["task.updated", "gate.updated", "run.updated"],
        "{updates:?}"
    );
    assert_eq!(updates[1]["data"]["resolution"], "PostgreSQL");
    assert_eq!(updates[0]["data"]["state"], "ready");
    assert_eq!(updates[2]["data"]["run_id"], run_id.as_str());
    assert!(updates.iter().all(|update| update["topic"] == topic));

    // Replaying the same request_id returns the stored gate and emits nothing.
    let replayed = host.reply_with_request_id(
        "orchestration.gate.resolve",
        json!({ "gate_id": "gate_seed", "resolution": "PostgreSQL" }),
        "gate-req-1",
    );
    assert!(replayed.get("error").is_none(), "{replayed}");
    assert_eq!(replayed["result"], gate);
    assert_eq!(host.topic_events(&topic).len(), 3);

    // Same request_id with a different payload conflicts.
    let conflict = host.reply_with_request_id(
        "orchestration.gate.resolve",
        json!({ "gate_id": "gate_seed", "resolution": "SQLite" }),
        "gate-req-1",
    );
    assert_eq!(
        conflict["error"]["data"]["code"], "invalid_params",
        "{conflict}"
    );
    assert_eq!(host.topic_events(&topic).len(), 3);

    // A new request_id with the same answer is an idempotent no-op.
    let same = host.reply_with_request_id(
        "orchestration.gate.resolve",
        json!({ "gate_id": "gate_seed", "resolution": "PostgreSQL" }),
        "gate-req-2",
    );
    assert!(same.get("error").is_none(), "{same}");
    assert_eq!(same["result"]["state"], "resolved");
    assert_eq!(host.topic_events(&topic).len(), 3);

    // A new request_id with a different answer loses (first answer wins).
    let lost = host.reply_with_request_id(
        "orchestration.gate.resolve",
        json!({ "gate_id": "gate_seed", "resolution": "SQLite" }),
        "gate-req-3",
    );
    assert_eq!(lost["error"]["data"]["code"], "conflict", "{lost}");
    assert_eq!(host.topic_events(&topic).len(), 3);

    // Resolution must be one of the gate options; another attempt takes a new request_id.
    let invalid = host.reply_with_request_id(
        "orchestration.gate.resolve",
        json!({ "gate_id": "gate_opt", "resolution": "c" }),
        "gate-req-4",
    );
    assert_eq!(
        invalid["error"]["data"]["code"], "invalid_params",
        "{invalid}"
    );
    assert_eq!(host.topic_events(&topic).len(), 3);
    let resolved_opt = host.reply_with_request_id(
        "orchestration.gate.resolve",
        json!({ "gate_id": "gate_opt", "resolution": "a" }),
        "gate-req-8",
    );
    assert!(resolved_opt.get("error").is_none(), "{resolved_opt}");
    assert_eq!(resolved_opt["result"]["resolution"], "a");
    host.event(&topic, "run.updated");
    let updates = host.topic_events(&topic);
    assert_eq!(updates.len(), 6, "{updates:?}");
    assert_eq!(updates[4]["data"]["gate_id"], "gate_opt");

    // A timed-out gate and an unknown gate are rejected.
    let timed_out = host.reply_with_request_id(
        "orchestration.gate.resolve",
        json!({ "gate_id": "gate_timeout", "resolution": "x" }),
        "gate-req-5",
    );
    assert_eq!(
        timed_out["error"]["data"]["code"], "invalid_state",
        "{timed_out}"
    );
    let missing = host.reply_with_request_id(
        "orchestration.gate.resolve",
        json!({ "gate_id": "gate_missing", "resolution": "x" }),
        "gate-req-6",
    );
    assert_eq!(missing["error"]["data"]["code"], "not_found", "{missing}");
    let blank = host.reply_with_request_id(
        "orchestration.gate.resolve",
        json!({ "gate_id": "gate_opt", "resolution": "   " }),
        "gate-req-7",
    );
    assert_eq!(blank["error"]["data"]["code"], "invalid_params", "{blank}");
    assert_eq!(host.topic_events(&topic).len(), 6);

    host.close();
    assert_eq!(
        change_log_len(&profile),
        0,
        "the change log must be empty after the flush"
    );
}
