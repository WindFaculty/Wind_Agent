#![cfg(windows)]

//! Phase 6: a background run denied by the gateway budget parks as
//! `needs_approval` with `PermissionCategory::Budget` and a stable key; the
//! owner's one-shot approval lets the retried attempt through the gateway.

mod common;

use std::time::{Duration, Instant};

use common::{HostProcess, MockProvider, MockStep, ProfileFixture, WorkspaceFixture};
use serde_json::{Value, json};
use sha2::Digest;
use windagent_gateway_api::{Budget, BudgetPeriod, BudgetScope};
use windagent_types::{ModelId, ModelRef, ProviderId};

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

fn upsert_and_run(
    host: &mut HostProcess,
    workspace_id: &str,
    per_run_max_tokens: Option<u64>,
) -> String {
    let mut schedule = json!({
        "name": "budget-park",
        "enabled": true,
        "paused": false,
        "trigger": { "type": "every", "every_seconds": 3600 },
        "prompt": "run the task",
        "model_ref": { "provider_id": "mock", "model_id": "mock" },
        "isolation": "shared",
        "workspace_id": workspace_id,
    });
    if let Some(max_tokens) = per_run_max_tokens {
        schedule["per_run_max_tokens"] = json!(max_tokens);
    }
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

fn background_budget() -> Budget {
    Budget {
        id: "bg".to_string(),
        scope: BudgetScope::Background,
        provider_id: None,
        scope_id: None,
        period: BudgetPeriod::Day,
        limit_usd: "0".to_string(),
    }
}

fn write_zero_budget_profile(profile: &ProfileFixture, mock_port: u16) {
    profile.write_catalog(&[("mock".to_string(), mock_port)]);
    let mut settings = windagent_runtime_host::base::settings::default_settings();
    settings.enabled_paid_models = vec![ModelRef {
        provider_id: ProviderId::from("mock"),
        model_id: ModelId::from("mock"),
    }];
    settings.budgets = vec![background_budget()];
    std::fs::write(
        profile.root().join("config").join("settings.json"),
        serde_json::to_string(&settings).expect("settings json"),
    )
    .expect("write settings");
}

fn spawn_with_credential(
    profile: &ProfileFixture,
    workspace: &WorkspaceFixture,
) -> (HostProcess, String) {
    let mut host = HostProcess::spawn(profile);
    host.initialize();
    let credential = host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "mock-key" }),
    );
    assert!(credential.get("error").is_none(), "{credential}");
    let workspace_id = host.open_workspace(workspace.path());
    (host, workspace_id)
}

#[test]
fn background_budget_denial_parks_as_budget_needs_approval_and_approves_once() {
    let mock = MockProvider::start(vec![MockStep::Text("ok".to_string())]);
    let profile = ProfileFixture::new();
    write_zero_budget_profile(&profile, mock.port);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let (mut host, workspace_id) = spawn_with_credential(&profile, &workspace);
    let run_id = upsert_and_run(&mut host, &workspace_id, None);

    let run = wait_run_state(&mut host, &run_id, &["needs_approval"]);
    let pending = &run["pending_approval"];
    assert_eq!(pending["category"], "budget", "{run}");
    let key = pending["action_key"].as_str().expect("action key");
    let identity = windagent_gateway::budget::budget_identity(&background_budget());
    assert!(
        identity.starts_with("budget:bg:background:||day|"),
        "{identity}"
    );
    let digest = sha2::Sha256::digest(identity.as_bytes());
    let expected: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    assert_eq!(key, expected, "{run}");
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

#[test]
fn budget_approval_exempts_one_retried_attempt_then_parks_again() {
    let mock = MockProvider::start(vec![MockStep::Text("ok".to_string())]);
    let profile = ProfileFixture::new();
    write_zero_budget_profile(&profile, mock.port);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let (mut host, workspace_id) = spawn_with_credential(&profile, &workspace);
    // The exempted attempt makes one model call and then fails on the token
    // cap, so the same run can be retried without a fresh approval.
    let run_id = upsert_and_run(&mut host, &workspace_id, Some(1));

    let run = wait_run_state(&mut host, &run_id, &["needs_approval"]);
    let pending = &run["pending_approval"];
    assert_eq!(pending["category"], "budget", "{run}");
    let key = pending["action_key"].as_str().expect("action key");
    assert!(mock.requests().is_empty());

    let decided = host.request(
        "approvals/decide",
        json!({ "run_id": run_id, "action_key": key, "decision": "allow" }),
    );
    assert!(decided.get("error").is_none(), "{decided}");
    let exempted = wait_run_state(&mut host, &run_id, &["failed", "needs_approval", "done"]);
    assert_eq!(exempted["state"], "failed", "{exempted}");
    let reason = exempted["stop_reason"].as_str().unwrap_or("");
    assert!(reason.contains("token cap"), "{exempted}");
    assert_eq!(mock.requests().len(), 1, "the exempted attempt ran once");

    let retry = host.request("run/retry", json!({ "run_id": run_id }));
    assert!(retry.get("error").is_none(), "{retry}");
    let parked = wait_run_state(&mut host, &run_id, &["needs_approval"]);
    assert_eq!(parked["state"], "needs_approval", "{parked}");
    assert_eq!(parked["pending_approval"]["category"], "budget", "{parked}");
    assert_eq!(
        parked["pending_approval"]["action_key"].as_str(),
        Some(key),
        "{parked}"
    );
    assert_eq!(
        mock.requests().len(),
        1,
        "the approval was consumed, so the next attempt parks before calling the provider"
    );
    assert_eq!(host.shutdown().code(), Some(0));
}
