#![cfg(windows)]

//! Phase 6: a background run denied by the gateway budget parks as
//! `needs_approval` with `PermissionCategory::Budget` and a stable key; the
//! owner's one-shot approval lets the retried attempt through the gateway.

mod common;

use std::time::{Duration, Instant};

use common::{HostProcess, MockProvider, MockStep, ProfileFixture, WorkspaceFixture};
use serde_json::{Value, json};
use windagent_protocol::v3::{Budget, BudgetPeriod, BudgetScope, ModelId, ModelRef, ProviderId};

fn run_detail(host: &mut HostProcess, run_id: &str) -> Value {
    let res = host.request("run/get", json!({ "run_id": run_id }));
    assert!(res.get("error").is_none(), "{res}");
    res["result"]["run"].clone()
}

fn wait_run_state(host: &mut HostProcess, run_id: &str, want: &[&str]) -> Value {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let run = run_detail(host, run_id);
        let state = run["state"].as_str().unwrap_or("?");
        if want.contains(&state) {
            return run;
        }
        assert!(
            Instant::now() < deadline,
            "run {run_id} stuck in {state}: {run}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn upsert_and_run(host: &mut HostProcess, workspace_id: &str) -> String {
    let schedule = json!({
        "name": "budget-park",
        "enabled": true,
        "paused": false,
        "trigger": { "type": "every", "every_seconds": 3600 },
        "prompt": "run the task",
        "model_ref": { "provider_id": "mock", "model_id": "mock" },
        "isolation": "shared",
        "workspace_id": workspace_id,
    });
    let upsert = host.request("schedule/upsert", json!({ "schedule": schedule }));
    assert!(upsert.get("error").is_none(), "{upsert}");
    let schedule_id = upsert["result"]["schedule"]["id"]
        .as_str()
        .expect("schedule id")
        .to_string();
    let run_now = host.request("schedule/run_now", json!({ "schedule_id": schedule_id }));
    assert!(run_now.get("error").is_none(), "{run_now}");
    run_now["result"]["run_id"]
        .as_str()
        .expect("run id")
        .to_string()
}

#[test]
fn background_budget_denial_parks_as_budget_needs_approval_and_approves_once() {
    let mock = MockProvider::start(vec![MockStep::Text("ok".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);

    let mut settings = windagent_runtime_host::state::default_settings();
    settings.enabled_paid_models = vec![ModelRef {
        provider_id: ProviderId::from("mock"),
        model_id: ModelId::from("mock"),
    }];
    settings.budgets = vec![Budget {
        id: "bg".to_string(),
        scope: BudgetScope::Background,
        provider_id: None,
        scope_id: None,
        period: BudgetPeriod::Day,
        limit_usd: "0".to_string(),
    }];
    std::fs::write(
        profile.root().join("config").join("settings.json"),
        serde_json::to_string(&settings).expect("settings json"),
    )
    .expect("write settings");

    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let credential = host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "mock-key" }),
    );
    assert!(credential.get("error").is_none(), "{credential}");
    let workspace_id = host.open_workspace(workspace.path());
    let run_id = upsert_and_run(&mut host, &workspace_id);

    let run = wait_run_state(&mut host, &run_id, &["needs_approval"]);
    let pending = &run["pending_approval"];
    assert_eq!(pending["category"], "budget", "{run}");
    let key = pending["action_key"].as_str().expect("action key");
    // sha256("budget:background:|day|0")
    assert_eq!(
        key, "484a04a5f1645f402d40457dff6436c2343f99427197846f6f01115248666dbe",
        "{run}"
    );
    assert!(
        mock.requests().is_empty(),
        "denied model call must not reach the provider"
    );

    let decided = host.request(
        "approvals/decide",
        json!({ "run_id": run_id, "action_key": key, "decision": "allow" }),
    );
    assert!(decided.get("error").is_none(), "{decided}");
    let done = wait_run_state(&mut host, &run_id, &["done"]);
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(mock.requests().len(), 1);
    assert_eq!(host.shutdown().code(), Some(0));
}
