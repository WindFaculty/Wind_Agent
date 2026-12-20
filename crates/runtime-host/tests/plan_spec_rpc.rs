//! F3 (TASK-G5-004) runtime-host RPC tests: `session/new { mode }`,
//! `session/set_mode`, `plan/execute` (`here` / `new_session` / error codes),
//! `spec/get`, `spec/update_task`, and replay across host restart.

mod common;

use std::time::Duration;

use common::{
    HostProcess, MockProvider, MockStep, ProfileFixture, WorkspaceFixture, error_code, tool,
};
use serde_json::json;

fn set_mock_credential(host: &mut HostProcess) {
    let res = host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "wa-test-key" }),
    );
    assert!(res.get("error").is_none(), "{res}");
    // The loopback fixture has no price metadata. Opt in only in this test profile.
    let mut settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    settings["enabled_paid_models"] = json!([{ "provider_id": "mock", "model_id": "mock" }]);
    let saved = host.request("settings/update", json!({ "settings": settings }));
    assert!(saved.get("error").is_none(), "{saved}");
}

fn new_session_with_mode(host: &mut HostProcess, workspace_id: &str, mode: Option<&str>) -> String {
    let mut params = json!({
        "workspace_id": workspace_id,
        "model_ref": { "provider_id": "mock", "model_id": "mock" },
    });
    if let Some(mode) = mode {
        params["mode"] = json!(mode);
    }
    let res = host.request("session/new", params);
    assert!(res.get("error").is_none(), "{res}");
    res["result"]["session_id"]
        .as_str()
        .expect("session_id")
        .to_string()
}

#[test]
fn session_new_plan_mode_gates_first_turn_and_plan_execute_here_and_twice() {
    let mock = MockProvider::start(vec![
        // Turn 1 (in plan mode from session/new): attempts write_file (blocked) + write_plan (allowed).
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
        // Turn 2 (after plan/execute place=here -> normal mode): write_file now succeeds.
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({ "path": "allowed.txt", "content": "ok\n" }),
        )]),
        MockStep::Text("Đã thực thi xong.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);

    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let workspace_id = host.open_workspace(workspace.path());
    set_mock_credential(&mut host);

    let session_id = new_session_with_mode(&mut host, &workspace_id, Some("plan"));
    host.prompt(&session_id, "Lập kế hoạch cho tính năng mới.");
    let completed = host.wait_for_turn_completed(&session_id, Duration::from_secs(30));
    assert_eq!(
        completed["params"]["update"]["state"], "completed",
        "{completed}"
    );

    // write_file was blocked in plan mode from the very first turn.
    assert!(!workspace.path().join("blocked.txt").exists());

    // Find the proposed plan_id from session updates.
    let updates = host.session_updates(&session_id);
    let plan_id = updates
        .iter()
        .find_map(|p| {
            (p["update"]["type"] == "plan_proposed")
                .then(|| p["update"]["plan_id"].as_str().map(str::to_string))
                .flatten()
        })
        .expect("PlanProposed notification");

    // Unknown plan id -> plan_not_executable { reason: not_found }.
    let unknown = host.request(
        "plan/execute",
        json!({
            "session_id": session_id,
            "target": { "kind": "plan", "id": "01UNKNOWN00000000000000000" },
            "place": "here",
        }),
    );
    assert_eq!(error_code(&unknown), "plan_not_executable", "{unknown}");
    assert_eq!(unknown["error"]["data"]["reason"], "not_found");

    // Execute with place = "here" -> switches mode to normal and starts execution turn.
    let exec_res = host.request(
        "plan/execute",
        json!({
            "session_id": session_id,
            "target": { "kind": "plan", "id": plan_id },
            "place": "here",
        }),
    );
    assert!(exec_res.get("error").is_none(), "{exec_res}");
    assert_eq!(exec_res["result"]["session_id"], session_id);
    assert_eq!(exec_res["result"]["mode"], "normal");

    let completed2 = host.wait_for_turn_completed(&session_id, Duration::from_secs(30));
    assert_eq!(completed2["params"]["update"]["state"], "completed");
    assert!(
        workspace.path().join("allowed.txt").is_file(),
        "normal mode after plan/execute must allow write_file"
    );

    // Executing the same plan a second time returns plan_not_executable { reason: already_executed }.
    let exec_again = host.request(
        "plan/execute",
        json!({
            "session_id": session_id,
            "target": { "kind": "plan", "id": plan_id },
            "place": "here",
        }),
    );
    assert_eq!(
        error_code(&exec_again),
        "plan_not_executable",
        "{exec_again}"
    );
    assert_eq!(exec_again["error"]["data"]["reason"], "already_executed");

    // Origin log contains PlanExecuted and ModeChanged (plan -> normal, source=execute).
    let loaded = host.request("session/load", json!({ "session_id": session_id }));
    let items = loaded["result"]["items"].as_array().expect("items");
    assert!(
        items.iter().any(|item| {
            item["update"]["type"] == "plan_executed"
                && item["update"]["plan_id"] == plan_id
                && item["update"]["place"] == "here"
                && item["update"]["target_session_id"] == session_id
        }),
        "missing PlanExecuted in origin log: {items:?}"
    );
    assert!(
        items.iter().any(|item| {
            item["update"]["type"] == "mode_changed"
                && item["update"]["mode"] == "normal"
                && item["update"]["previous_mode"] == "plan"
                && item["update"]["source"] == "execute"
        }),
        "missing ModeChanged(plan->normal, execute) in origin log: {items:?}"
    );

    host.shutdown();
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
        // Turn 3 (in new normal-mode session spawned by plan/execute): reply done
        MockStep::Text("Thực thi ở phiên mới xong.".to_string()),
        // Turn 4 (in origin session, still in plan mode!): write_file must still be blocked
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({ "path": "still_blocked.txt", "content": "nope" }),
        )]),
        MockStep::Text("Vẫn ở plan mode.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);

    let (origin_id, plan2_id) = {
        let mut host = HostProcess::spawn(&profile);
        host.initialize();
        let workspace_id = host.open_workspace(workspace.path());
        set_mock_credential(&mut host);

        let origin_id = new_session_with_mode(&mut host, &workspace_id, Some("normal"));
        let switched = host.request(
            "session/set_mode",
            json!({ "session_id": origin_id, "mode": "plan" }),
        );
        assert_eq!(switched["result"]["mode"], "plan", "{switched}");

        host.prompt(&origin_id, "Viết plan 1");
        host.wait_for_turn_completed(&origin_id, Duration::from_secs(30));
        host.prompt(&origin_id, "Viết plan 2");
        host.wait_for_turn_completed(&origin_id, Duration::from_secs(30));

        let plans: Vec<String> = host
            .session_updates(&origin_id)
            .into_iter()
            .filter_map(|p| {
                (p["update"]["type"] == "plan_proposed")
                    .then(|| p["update"]["plan_id"].as_str().map(str::to_string))
                    .flatten()
            })
            .collect();
        assert_eq!(plans.len(), 2, "{plans:?}");
        let plan1_id = plans[0].clone();
        let plan2_id = plans[1].clone();

        // Superseded plan 1 is refused.
        let superseded = host.request(
            "plan/execute",
            json!({
                "session_id": origin_id,
                "target": { "kind": "plan", "id": plan1_id },
                "place": "new_session",
            }),
        );
        assert_eq!(
            error_code(&superseded),
            "plan_not_executable",
            "{superseded}"
        );
        assert_eq!(superseded["error"]["data"]["reason"], "superseded");

        // Execute plan 2 in a new session.
        let exec = host.request(
            "plan/execute",
            json!({
                "session_id": origin_id,
                "target": { "kind": "plan", "id": plan2_id },
                "place": "new_session",
            }),
        );
        assert!(exec.get("error").is_none(), "{exec}");
        let target_id = exec["result"]["session_id"]
            .as_str()
            .expect("target session_id")
            .to_string();
        assert_ne!(target_id, origin_id);
        assert_eq!(exec["result"]["mode"], "normal");

        let done = host.wait_for_turn_completed(&target_id, Duration::from_secs(30));
        assert_eq!(done["params"]["update"]["state"], "completed");

        // Origin session log has PlanExecuted pointing at target_id and did NOT switch to normal.
        let origin_loaded = host.request("session/load", json!({ "session_id": origin_id }));
        let items = origin_loaded["result"]["items"].as_array().expect("items");
        assert!(
            items.iter().any(|item| {
                item["update"]["type"] == "plan_executed"
                    && item["update"]["plan_id"] == plan2_id
                    && item["update"]["place"] == "new_session"
                    && item["update"]["target_session_id"] == target_id
            }),
            "origin log must record PlanExecuted: {items:?}"
        );
        let last_mode = items.iter().rev().find_map(|item| {
            (item["update"]["type"] == "mode_changed")
                .then(|| item["update"]["mode"].as_str().map(str::to_string))
                .flatten()
        });
        assert_eq!(last_mode.as_deref(), Some("plan"));

        // Verify origin session is STILL gated in plan mode on a subsequent turn.
        host.prompt(&origin_id, "Thử ghi tệp ở phiên gốc");
        host.wait_for_turn_completed(&origin_id, Duration::from_secs(30));
        assert!(!workspace.path().join("still_blocked.txt").exists());

        host.shutdown();
        (origin_id, plan2_id)
    };

    // Restart the host: replayed session still rejects re-executing plan 2 with already_executed.
    let mut restarted = HostProcess::spawn(&profile);
    restarted.initialize();
    restarted.open_workspace(workspace.path());
    let exec_after_restart = restarted.request(
        "plan/execute",
        json!({
            "session_id": origin_id,
            "target": { "kind": "plan", "id": plan2_id },
            "place": "here",
        }),
    );
    assert_eq!(
        error_code(&exec_after_restart),
        "plan_not_executable",
        "{exec_after_restart}"
    );
    assert_eq!(
        exec_after_restart["error"]["data"]["reason"],
        "already_executed"
    );
    restarted.shutdown();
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
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);

    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let workspace_id = host.open_workspace(workspace.path());
    set_mock_credential(&mut host);

    let session_id = new_session_with_mode(&mut host, &workspace_id, Some("spec"));
    host.prompt(&session_id, "Tạo spec thanh toán");
    let completed = host.wait_for_turn_completed(&session_id, Duration::from_secs(30));
    assert_eq!(completed["params"]["update"]["state"], "completed");

    // spec/get returns the three paths and parsed tasks with T2 blocked.
    let spec = host.request(
        "spec/get",
        json!({ "workspace_id": workspace_id, "spec_id": "payment-spec" }),
    );
    assert!(spec.get("error").is_none(), "{spec}");
    assert_eq!(
        spec["result"]["requirements_path"],
        ".windagent/specs/payment-spec/requirements.md"
    );
    assert_eq!(
        spec["result"]["design_path"],
        ".windagent/specs/payment-spec/design.md"
    );
    assert_eq!(
        spec["result"]["tasks_path"],
        ".windagent/specs/payment-spec/tasks.md"
    );
    let tasks = spec["result"]["tasks"].as_array().expect("tasks");
    assert_eq!(tasks.len(), 2);
    assert_eq!(tasks[0]["id"], "T1");
    assert_eq!(tasks[0]["status"], "pending");
    assert_eq!(tasks[1]["id"], "T2");
    assert_eq!(tasks[1]["status"], "pending");
    assert_eq!(tasks[1]["blocked"], true);

    // spec/update_task T2 -> done while T1 is open -> dependency_unmet { task_ids: ["T1"] }.
    let unmet = host.request(
        "spec/update_task",
        json!({
            "workspace_id": workspace_id,
            "spec_id": "payment-spec",
            "task_id": "T2",
            "status": "done",
        }),
    );
    assert_eq!(error_code(&unmet), "dependency_unmet", "{unmet}");
    assert_eq!(unmet["error"]["data"]["task_ids"], json!(["T1"]));

    // plan/execute for T2 while T1 is open -> dependency_unmet { task_ids: ["T1"] }.
    let exec_unmet = host.request(
        "plan/execute",
        json!({
            "session_id": session_id,
            "target": { "kind": "spec", "id": "payment-spec" },
            "task_id": "T2",
            "place": "new_session",
        }),
    );
    assert_eq!(error_code(&exec_unmet), "dependency_unmet", "{exec_unmet}");
    assert_eq!(exec_unmet["error"]["data"]["task_ids"], json!(["T1"]));

    // plan/execute for T1 (no unmet deps) -> runs and resets T1 back to pending if not marked done.
    let exec_t1 = host.request(
        "plan/execute",
        json!({
            "session_id": session_id,
            "target": { "kind": "spec", "id": "payment-spec" },
            "task_id": "T1",
            "place": "new_session",
        }),
    );
    assert!(exec_t1.get("error").is_none(), "{exec_t1}");
    let target_session = exec_t1["result"]["session_id"]
        .as_str()
        .expect("target session")
        .to_string();
    let done = host.wait_for_turn_completed(&target_session, Duration::from_secs(30));
    assert_eq!(done["params"]["update"]["state"], "completed");

    let after_t1 = host.request(
        "spec/get",
        json!({ "workspace_id": workspace_id, "spec_id": "payment-spec" }),
    );
    assert_eq!(
        after_t1["result"]["tasks"][0]["status"], "pending",
        "unfinished running task must reset to pending on turn end: {after_t1}"
    );

    // Marking T1 done then T2 done succeeds.
    let mark_t1 = host.request(
        "spec/update_task",
        json!({
            "workspace_id": workspace_id,
            "spec_id": "payment-spec",
            "task_id": "T1",
            "status": "done",
        }),
    );
    assert!(mark_t1.get("error").is_none(), "{mark_t1}");
    let mark_t2 = host.request(
        "spec/update_task",
        json!({
            "workspace_id": workspace_id,
            "spec_id": "payment-spec",
            "task_id": "T2",
            "status": "done",
        }),
    );
    assert!(mark_t2.get("error").is_none(), "{mark_t2}");
    let updated_tasks = mark_t2["result"]["tasks"].as_array().expect("tasks");
    assert_eq!(updated_tasks[0]["status"], "done");
    assert_eq!(updated_tasks[1]["status"], "done");
    assert_eq!(updated_tasks[1]["blocked"], false);

    host.shutdown();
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
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    set_mock_credential(&mut host);
    let workspace_id = host.open_workspace(workspace.path());
    let session_id = new_session_with_mode(&mut host, &workspace_id, Some("autonomous"));
    host.prompt(&session_id, "Check the export fixture");
    let completed = host.wait_for_turn_completed(&session_id, Duration::from_secs(30));
    assert_eq!(
        completed["params"]["update"]["state"], "completed",
        "{completed}"
    );
    let updates = host.session_updates(&session_id);
    let lists: Vec<_> = updates
        .iter()
        .filter(|event| event["update"]["type"] == "todo_updated")
        .map(|event| &event["update"]["items"])
        .collect();
    assert_eq!(lists.len(), 2);
    assert_eq!(lists[0][0]["done"], false);
    assert_eq!(*lists[1], json!([{"text":"Check fixture","done":true}]));
    let requests = mock.requests();
    let messages = requests[3]["messages"].to_string();
    assert!(messages.contains("[x] Check fixture (T1) covers S1"));
    assert!(messages.contains("blocked: fixture missing"));
    assert!(messages.contains("Spec: 0/1 rows covered"));
    assert!(host.shutdown().success());
}

#[test]
fn session_set_mode_rejects_while_turn_is_running() {
    let mock = MockProvider::start(vec![MockStep::Stall]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);

    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let workspace_id = host.open_workspace(workspace.path());
    set_mock_credential(&mut host);

    let session_id = new_session_with_mode(&mut host, &workspace_id, Some("normal"));
    let turn_id = host.prompt(&session_id, "Chạy lượt kéo dài");
    // Wait for first chunk so we know the turn is actively running.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        if host
            .session_updates(&session_id)
            .iter()
            .any(|p| p["update"]["type"] == "agent_message_chunk")
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    let busy = host.request(
        "session/set_mode",
        json!({ "session_id": session_id, "mode": "plan" }),
    );
    assert_eq!(error_code(&busy), "workspace_busy", "{busy}");
    assert_eq!(busy["error"]["data"]["turn_id"], turn_id);

    let cancel = host.request(
        "session/cancel",
        json!({ "session_id": session_id, "turn_id": turn_id }),
    );
    assert!(cancel.get("error").is_none(), "{cancel}");
    host.wait_for_turn_completed(&session_id, Duration::from_secs(10));

    // Once the turn finishes, session/set_mode succeeds.
    let switched = host.request(
        "session/set_mode",
        json!({ "session_id": session_id, "mode": "plan" }),
    );
    assert!(switched.get("error").is_none(), "{switched}");
    assert_eq!(switched["result"]["mode"], "plan");

    host.shutdown();
}
