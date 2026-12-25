//! F3 (TASK-G5-004) runtime-host RPC tests: `session.create { mode }`,
//! `session.mode.set`, `plan.execute` (`here` / `new_session` / error codes),
//! `spec.get`, `spec.task.update`, and replay across host restart.

use crate::common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture, WorkspaceFixture, tool};
use serde_json::{Value, json};

fn new_session_with_mode(client: &mut Client, workspace_id: &str, mode: Option<&str>) -> String {
    let mut params = json!({
        "workspace_id": workspace_id,
        "model_ref": { "provider_id": "mock", "model_id": "mock" },
    });
    if let Some(mode) = mode {
        params["mode"] = json!(mode);
    }
    let res = client.call("session.create", params);
    res["session"]["session_id"]
        .as_str()
        .expect("session_id")
        .to_string()
}

fn wait_session_turn_completed(
    client: &mut Client,
    session_id: &str,
    turn_id: &str,
    timeout: Duration,
) -> Value {
    let loaded = client.call("session.get", json!({ "session_id": session_id }));
    if let Some(turn) = loaded["turns"].as_array().and_then(|turns| {
        turns.iter().find(|turn| {
            turn["turn_id"] == turn_id
                && matches!(
                    turn["state"].as_str(),
                    Some("completed" | "cancelled" | "failed" | "interrupted")
                )
        })
    }) {
        return turn.clone();
    }
    let topic = format!("session:{session_id}");
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": topic, "since": loaded["watermark"] }] }),
    );
    client.wait_for_turn_end(session_id, turn_id, timeout)
}

fn find_session_log(dir: &Path, session_id: &str) -> Option<PathBuf> {
    let file_name = format!("{session_id}.jsonl");
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.file_name().and_then(|name| name.to_str()) == Some(file_name.as_str()) {
                return Some(path);
            }
        }
    }
    None
}

fn read_session_log_records(profile: &ProfileFixture, session_id: &str) -> Vec<Value> {
    let log_path = find_session_log(&profile.root().join("data-v4").join("sessions"), session_id)
        .expect("session log file");
    let raw = std::fs::read_to_string(&log_path).expect("read session log");
    raw.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect()
}

#[test]
fn session_new_plan_mode_gates_first_turn_and_plan_execute_here_and_twice() {
    let mock = MockProvider::start(vec![
        // Turn 1 (in plan mode from session.create): attempts write_file (blocked) + write_plan (allowed).
        MockStep::ToolCalls(vec![
            tool(
                "write_file",
                json!({ "path": "blocked.txt", "content": "nope" }),
            ),
            tool(
                "write_plan",
                json!({ "title": "Fix Flow", "body": "- [ ] Step 1" }),
            ),
        ]),
        MockStep::Text("Plan sẵn sàng.".to_string()),
        // Turn 2 (after plan.execute place=here -> normal mode): write_file now succeeds.
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({ "path": "allowed.txt", "content": "ok\n" }),
        )]),
        MockStep::Text("Đã thực thi xong.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);

    let (mut client, _) = Client::open(&profile);
    let workspace_id = client.open_workspace(workspace.path());

    let session_id = new_session_with_mode(&mut client, &workspace_id, Some("plan"));
    let session_topic = format!("session:{session_id}");
    client.subscribe(&[&session_topic]);
    let turn_id = client.prompt(&session_id, "Lập kế hoạch cho tính năng mới.");
    let completed = client.wait_for_turn_end(&session_id, &turn_id, Duration::from_secs(30));
    assert_eq!(completed["state"], "completed", "{completed}");

    // write_file was blocked in plan mode from the very first turn.
    assert!(!workspace.path().join("blocked.txt").exists());

    // Find the proposed plan_id from session events.
    let events = client.topic_events(&session_topic);
    let plan_id = events
        .iter()
        .find_map(|e| {
            (e["type"] == "item.added" && e["data"]["body"]["type"] == "plan")
                .then(|| e["data"]["body"]["plan_id"].as_str().map(str::to_string))
                .flatten()
        })
        .expect("Plan item event");

    // Unknown plan id -> invalid_state (v4 maps PlanNotExecutable::NotFound to invalid_state).
    let unknown = client.error(
        "plan.execute",
        json!({
            "session_id": session_id,
            "kind": "plan",
            "id": "01UNKNOWN00000000000000000",
            "place": "here",
        }),
    );
    assert_eq!(unknown["code"], "invalid_state", "{unknown}");

    // Execute with place = "here" -> switches mode to normal and starts execution turn.
    let exec_res = client.call(
        "plan.execute",
        json!({
            "session_id": session_id,
            "kind": "plan",
            "id": plan_id,
            "place": "here",
        }),
    );
    assert_eq!(exec_res["session"]["session_id"], session_id);
    assert_eq!(exec_res["session"]["mode"], "normal");
    let exec_turn_id = exec_res["turn"]["turn_id"]
        .as_str()
        .expect("exec turn_id")
        .to_string();

    let completed2 = client.wait_for_turn_end(&session_id, &exec_turn_id, Duration::from_secs(30));
    assert_eq!(completed2["state"], "completed", "{completed2}");
    assert!(
        workspace.path().join("allowed.txt").is_file(),
        "normal mode after plan.execute must allow write_file"
    );

    // Executing the same plan a second time returns invalid_state (PlanNotExecutable::AlreadyExecuted).
    let exec_again = client.error(
        "plan.execute",
        json!({
            "session_id": session_id,
            "kind": "plan",
            "id": plan_id,
            "place": "here",
        }),
    );
    assert_eq!(exec_again["code"], "invalid_state", "{exec_again}");

    // v4 session.get reflects executed plan and normal mode.
    let loaded = client.call("session.get", json!({ "session_id": session_id }));
    assert_eq!(loaded["session"]["mode"], "normal", "{loaded}");
    let items = loaded["items"].as_array().expect("items");
    assert!(
        items.iter().any(|item| {
            item["body"]["type"] == "plan"
                && item["body"]["plan_id"] == plan_id
                && item["body"]["executed_in"] == session_id
        }),
        "missing executed plan item in session.get: {items:?}"
    );

    client.close();

    // Origin log contains PlanExecuted (place=here) and ModeChanged (plan -> normal, source=execute).
    let records = read_session_log_records(&profile, &session_id);
    assert!(
        records.iter().any(|record| {
            record["type"] == "plan_executed"
                && record["payload"]["plan_id"] == plan_id
                && record["payload"]["place"] == "here"
                && record["payload"]["target_session_id"] == session_id
        }),
        "missing PlanExecuted in origin log: {records:?}"
    );
    assert!(
        records.iter().any(|record| {
            record["type"] == "mode_changed"
                && record["payload"]["mode"] == "normal"
                && record["payload"]["previous_mode"] == "plan"
                && record["payload"]["source"] == "execute"
        }),
        "missing ModeChanged(plan->normal, execute) in origin log: {records:?}"
    );
}

#[test]
fn plan_execute_new_session_keeps_origin_in_plan_and_records_plan_executed_and_superseded() {
    let mock = MockProvider::start(vec![
        // Turn 1: write plan 1
        MockStep::ToolCalls(vec![tool(
            "write_plan",
            json!({ "title": "Plan 1", "body": "- [ ] Old step" }),
        )]),
        MockStep::Text("Plan 1 xong.".to_string()),
        // Turn 2: write plan 2 (supersedes plan 1)
        MockStep::ToolCalls(vec![tool(
            "write_plan",
            json!({ "title": "Plan 2", "body": "- [ ] New step" }),
        )]),
        MockStep::Text("Plan 2 xong.".to_string()),
        // Turn 3 (in new normal-mode session spawned by plan.execute): reply done
        MockStep::Text("Thực thi ở phiên mới xong.".to_string()),
        // Turn 4 (in origin session, still in plan mode!): write_file must still be blocked
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({ "path": "still_blocked.txt", "content": "nope" }),
        )]),
        MockStep::Text("Vẫn ở plan mode.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);

    let (origin_id, plan2_id) = {
        let (mut client, _) = Client::open(&profile);
        let workspace_id = client.open_workspace(workspace.path());

        let origin_id = new_session_with_mode(&mut client, &workspace_id, Some("normal"));
        let origin_topic = format!("session:{origin_id}");
        client.subscribe(&[&origin_topic]);
        let switched = client.call(
            "session.mode.set",
            json!({ "session_id": origin_id, "mode": "plan" }),
        );
        assert_eq!(switched["mode"], "plan", "{switched}");

        let t1 = client.prompt(&origin_id, "Viết plan 1");
        client.wait_for_turn_end(&origin_id, &t1, Duration::from_secs(30));
        let t2 = client.prompt(&origin_id, "Viết plan 2");
        client.wait_for_turn_end(&origin_id, &t2, Duration::from_secs(30));

        let plans: Vec<String> = client
            .topic_events(&origin_topic)
            .into_iter()
            .filter_map(|e| {
                (e["type"] == "item.added" && e["data"]["body"]["type"] == "plan")
                    .then(|| e["data"]["body"]["plan_id"].as_str().map(str::to_string))
                    .flatten()
            })
            .collect();
        assert_eq!(plans.len(), 2, "{plans:?}");
        let plan1_id = plans[0].clone();
        let plan2_id = plans[1].clone();

        // Superseded plan 1 is refused.
        let superseded = client.error(
            "plan.execute",
            json!({
                "session_id": origin_id,
                "kind": "plan",
                "id": plan1_id,
                "place": "new_session",
            }),
        );
        assert_eq!(superseded["code"], "invalid_state", "{superseded}");

        // Execute plan 2 in a new session.
        let exec = client.call(
            "plan.execute",
            json!({
                "session_id": origin_id,
                "kind": "plan",
                "id": plan2_id,
                "place": "new_session",
            }),
        );
        let target_id = exec["session"]["session_id"]
            .as_str()
            .expect("target session_id")
            .to_string();
        assert_ne!(target_id, origin_id);
        assert_eq!(exec["session"]["mode"], "normal");
        let target_turn = exec["turn"]["turn_id"]
            .as_str()
            .expect("target turn_id")
            .to_string();

        let done = wait_session_turn_completed(
            &mut client,
            &target_id,
            &target_turn,
            Duration::from_secs(30),
        );
        assert_eq!(done["state"], "completed", "{done}");

        // Origin session has PlanExecuted pointing at target_id and did NOT switch to normal.
        let origin_loaded = client.call("session.get", json!({ "session_id": origin_id }));
        assert_eq!(origin_loaded["session"]["mode"], "plan", "{origin_loaded}");
        let items = origin_loaded["items"].as_array().expect("items");
        assert!(
            items.iter().any(|item| {
                item["body"]["type"] == "plan"
                    && item["body"]["plan_id"] == plan2_id
                    && item["body"]["executed_in"] == target_id
            }),
            "origin session must record executed_in: {items:?}"
        );

        // Verify origin session is STILL gated in plan mode on a subsequent turn.
        let t4 = client.prompt(&origin_id, "Thử ghi tệp ở phiên gốc");
        client.wait_for_turn_end(&origin_id, &t4, Duration::from_secs(30));
        assert!(!workspace.path().join("still_blocked.txt").exists());

        client.close();

        let records = read_session_log_records(&profile, &origin_id);
        assert!(
            records.iter().any(|record| {
                record["type"] == "plan_executed"
                    && record["payload"]["plan_id"] == plan2_id
                    && record["payload"]["place"] == "new_session"
                    && record["payload"]["target_session_id"] == target_id
            }),
            "origin log must record PlanExecuted: {records:?}"
        );
        let last_mode = records.iter().rev().find_map(|record| {
            (record["type"] == "mode_changed")
                .then(|| record["payload"]["mode"].as_str().map(str::to_string))
                .flatten()
        });
        assert_eq!(last_mode.as_deref(), Some("plan"));

        (origin_id, plan2_id)
    };

    // Restart the host: replayed session still rejects re-executing plan 2 with invalid_state.
    let (mut restarted, _) = Client::open(&profile);
    restarted.open_workspace(workspace.path());
    let exec_after_restart = restarted.error(
        "plan.execute",
        json!({
            "session_id": origin_id,
            "kind": "plan",
            "id": plan2_id,
            "place": "here",
        }),
    );
    assert_eq!(
        exec_after_restart["code"], "invalid_state",
        "{exec_after_restart}"
    );
    restarted.close();
}

#[test]
fn spec_get_update_task_dependency_unmet_and_plan_execute_task_lifecycle() {
    let mock = MockProvider::start(vec![
        // Turn 1 (spec mode): writes requirements, design, tasks (with T2 [x] blocked on open T1).
        MockStep::ToolCalls(vec![tool(
            "write_plan",
            json!({
                "kind": "spec",
                "file": "requirements",
                "content": "# Payment Spec\n\nRequirements."
            }),
        )]),
        MockStep::ToolCalls(vec![
            tool(
                "write_plan",
                json!({
                    "kind": "spec",
                    "spec_id": "payment-spec",
                    "file": "design",
                    "content": "# Design\n\nDetails."
                }),
            ),
            tool(
                "write_plan",
                json!({
                    "kind": "spec",
                    "spec_id": "payment-spec",
                    "file": "tasks",
                    "content": "- [ ] T1 Khảo sát\n- [x] T2 Triển khai (depends: T1)\n"
                }),
            ),
        ]),
        MockStep::Text("Spec đã sẵn sàng.".to_string()),
        // Turn 2 (executing T1 without marking it [x]): host resets T1 from running -> pending.
        MockStep::Text("Mới khảo sát dở.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);

    let (mut client, _) = Client::open(&profile);
    let workspace_id = client.open_workspace(workspace.path());

    let session_id = new_session_with_mode(&mut client, &workspace_id, Some("spec"));
    let session_topic = format!("session:{session_id}");
    client.subscribe(&[&session_topic]);
    let turn_id = client.prompt(&session_id, "Tạo spec thanh toán");
    let completed = client.wait_for_turn_end(&session_id, &turn_id, Duration::from_secs(30));
    assert_eq!(completed["state"], "completed", "{completed}");

    // spec.get returns the three paths and parsed tasks with T2 blocked.
    let spec = client.call(
        "spec.get",
        json!({ "workspace_id": workspace_id, "spec_id": "payment-spec" }),
    );
    assert_eq!(
        spec["requirements_path"],
        ".windagent/specs/payment-spec/requirements.md"
    );
    assert_eq!(
        spec["design_path"],
        ".windagent/specs/payment-spec/design.md"
    );
    assert_eq!(spec["tasks_path"], ".windagent/specs/payment-spec/tasks.md");
    let tasks = spec["tasks"].as_array().expect("tasks");
    assert_eq!(tasks.len(), 2);
    assert_eq!(tasks[0]["task_id"], "T1");
    assert_eq!(tasks[0]["status"], "pending");
    assert_eq!(tasks[1]["task_id"], "T2");
    assert_eq!(tasks[1]["status"], "pending");
    assert_eq!(tasks[1]["blocked"], true);

    // spec.task.update T2 -> done while T1 is open -> dependency_missing { missing: ["T1"] }.
    let unmet = client.error(
        "spec.task.update",
        json!({
            "workspace_id": workspace_id,
            "spec_id": "payment-spec",
            "task_id": "T2",
            "status": "done",
        }),
    );
    assert_eq!(unmet["code"], "dependency_missing", "{unmet}");
    assert_eq!(unmet["details"]["missing"], json!(["T1"]));

    // plan.execute for T2 while T1 is open -> dependency_missing { missing: ["T1"] }.
    let exec_unmet = client.error(
        "plan.execute",
        json!({
            "session_id": session_id,
            "kind": "spec",
            "id": "payment-spec",
            "task_id": "T2",
            "place": "new_session",
        }),
    );
    assert_eq!(exec_unmet["code"], "dependency_missing", "{exec_unmet}");
    assert_eq!(exec_unmet["details"]["missing"], json!(["T1"]));

    // plan.execute for T1 (no unmet deps) -> runs and resets T1 back to pending if not marked done.
    let exec_t1 = client.call(
        "plan.execute",
        json!({
            "session_id": session_id,
            "kind": "spec",
            "id": "payment-spec",
            "task_id": "T1",
            "place": "new_session",
        }),
    );
    let target_session = exec_t1["session"]["session_id"]
        .as_str()
        .expect("target session")
        .to_string();
    let target_turn = exec_t1["turn"]["turn_id"]
        .as_str()
        .expect("target turn")
        .to_string();
    let done = wait_session_turn_completed(
        &mut client,
        &target_session,
        &target_turn,
        Duration::from_secs(30),
    );
    assert_eq!(done["state"], "completed", "{done}");

    let after_t1 = client.call(
        "spec.get",
        json!({ "workspace_id": workspace_id, "spec_id": "payment-spec" }),
    );
    assert_eq!(
        after_t1["tasks"][0]["status"], "pending",
        "unfinished running task must reset to pending on turn end: {after_t1}"
    );

    // Marking T1 done then T2 done succeeds.
    client.call(
        "spec.task.update",
        json!({
            "workspace_id": workspace_id,
            "spec_id": "payment-spec",
            "task_id": "T1",
            "status": "done",
        }),
    );
    let mark_t2 = client.call(
        "spec.task.update",
        json!({
            "workspace_id": workspace_id,
            "spec_id": "payment-spec",
            "task_id": "T2",
            "status": "done",
        }),
    );
    let updated_tasks = mark_t2["tasks"].as_array().expect("tasks");
    assert_eq!(updated_tasks[0]["status"], "done");
    assert_eq!(updated_tasks[1]["status"], "done");
    assert_eq!(updated_tasks[1]["blocked"], false);

    client.close();
}

#[test]
fn autonomous_todo_patch_emits_update_and_keeps_spec_link_in_next_request() {
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "spec_write",
            json!({"rows":[{
                "id":"S1", "expected":"export succeeds", "probe":"cargo test export",
                "kind":"regression", "status":"blocked", "reason":"fixture missing"
            }]}),
        )]),
        MockStep::ToolCalls(vec![tool(
            "todo_write",
            json!({"items":[{
                "id":"T1", "text":"Check fixture", "status":"in_progress", "covers":["S1"]
            }]}),
        )]),
        MockStep::ToolCalls(vec![tool(
            "todo_write",
            json!({"update":[{
                "id":"T1", "status":"completed"
            }]}),
        )]),
        MockStep::Text("Thiếu dữ liệu để kiểm chứng.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let (mut client, _) = Client::open(&profile);
    let workspace_id = client.open_workspace(workspace.path());
    let session_id = new_session_with_mode(&mut client, &workspace_id, Some("autonomous"));
    let session_topic = format!("session:{session_id}");
    client.subscribe(&[&session_topic]);
    let turn_id = client.prompt(&session_id, "Check the export fixture");
    let completed = client.wait_for_turn_end(&session_id, &turn_id, Duration::from_secs(30));
    assert_eq!(completed["state"], "completed", "{completed}");
    let events = client.topic_events(&session_topic);
    let lists: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "todo.updated")
        .map(|event| &event["data"]["todos"])
        .collect();
    assert_eq!(lists.len(), 2);
    assert_eq!(lists[0][0]["done"], false);
    assert_eq!(*lists[1], json!([{"text":"Check fixture","done":true}]));
    let requests = mock.requests();
    let messages = requests[3]["messages"].to_string();
    assert!(messages.contains("[x] Check fixture (T1) covers S1"));
    assert!(messages.contains("blocked: fixture missing"));
    assert!(messages.contains("Spec: 0/1 rows covered"));
    client.close();
}

#[test]
fn session_set_mode_rejects_while_turn_is_running() {
    let mock = MockProvider::start(vec![MockStep::Stall]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);

    let (mut client, _) = Client::open(&profile);
    let workspace_id = client.open_workspace(workspace.path());

    let session_id = new_session_with_mode(&mut client, &workspace_id, Some("normal"));
    let session_topic = format!("session:{session_id}");
    client.subscribe(&[&session_topic]);
    let turn_id = client.prompt(&session_id, "Chạy lượt kéo dài");
    // Wait for first chunk so we know the turn is actively running.
    client.event_where_within(&session_topic, "item.text", Duration::from_secs(10), |_| {
        true
    });

    let busy = client.error(
        "session.mode.set",
        json!({ "session_id": session_id, "mode": "plan" }),
    );
    assert_eq!(busy["code"], "workspace_busy", "{busy}");
    assert_eq!(busy["details"]["turn_id"], turn_id);

    client.call(
        "turn.cancel",
        json!({ "session_id": session_id, "turn_id": turn_id }),
    );
    client.wait_for_turn_end(&session_id, &turn_id, Duration::from_secs(10));

    // Once the turn finishes, session.mode.set succeeds.
    let switched = client.call(
        "session.mode.set",
        json!({ "session_id": session_id, "mode": "plan" }),
    );
    assert_eq!(switched["mode"], "plan", "{switched}");

    client.close();
}
