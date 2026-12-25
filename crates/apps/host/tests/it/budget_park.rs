#![cfg(windows)]

//! Phase 6: a background run denied by the gateway budget parks as
//! `needs_approval` with `PermissionCategory::Budget` and a stable key; the
//! owner's one-shot approval lets the retried attempt through the gateway.

use crate::common;

use std::time::{Duration, Instant};

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture, WorkspaceFixture};
use serde_json::{Value, json};
use sha2::Digest;
use windagent_gateway_api::{Budget, BudgetPeriod, BudgetScope};
use windagent_runtime_host::orchestration::approvals::background_approval_id;
use windagent_types::{ModelId, ModelRef, ProviderId};

fn run_detail(client: &mut Client, run_id: &str) -> Value {
    let res = client.call("run.get", json!({ "run_id": run_id }));
    res["run"].clone()
}

fn wait_run_state(client: &mut Client, run_id: &str, want: &[&str]) -> Value {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let run = run_detail(client, run_id);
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

fn pending_approval(client: &mut Client, approval_id: &str) -> Value {
    let listed = client.call("approval.list", json!({ "state": "pending" }));
    listed["items"]
        .as_array()
        .expect("approvals")
        .iter()
        .find(|entry| entry["approval_id"] == approval_id)
        .cloned()
        .unwrap_or_else(|| panic!("pending approval {approval_id} not found: {listed}"))
}

fn upsert_and_run(
    client: &mut Client,
    workspace_id: &str,
    per_run_max_tokens: Option<u64>,
) -> String {
    let mut schedule = json!({
        "name": "budget-park",
        "enabled": true,
        "trigger": { "type": "every", "every_ms": 3_600_000 },
        "prompt": "run the task",
        "model_ref": { "provider_id": "mock", "model_id": "mock" },
        "isolation": "shared",
        "workspace_id": workspace_id,
        "delegate_agents": [],
        "mcp_servers": [],
    });
    if let Some(max_tokens) = per_run_max_tokens {
        schedule["per_run_max_tokens"] = json!(max_tokens);
    }
    let upsert = client.call("schedule.upsert", json!({ "schedule": schedule }));
    let schedule_id = upsert["schedule_id"]
        .as_str()
        .expect("schedule id")
        .to_string();
    let run_now = client.call("schedule.run_now", json!({ "schedule_id": schedule_id }));
    run_now["run_id"].as_str().expect("run id").to_string()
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
) -> (Client, String) {
    let (mut client, _) = Client::open(profile);
    client.store_key("mock", "mock-key");
    let workspace_id = client.open_workspace(workspace.path());
    (client, workspace_id)
}

#[test]
fn background_budget_denial_parks_as_budget_needs_approval_and_approves_once() {
    let mock = MockProvider::start(vec![MockStep::Text("ok".to_string())]);
    let profile = ProfileFixture::new();
    write_zero_budget_profile(&profile, mock.port);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let (mut client, workspace_id) = spawn_with_credential(&profile, &workspace);
    let run_id = upsert_and_run(&mut client, &workspace_id, None);

    let run = wait_run_state(&mut client, &run_id, &["needs_approval"]);
    let approval_id = run["approval_id"]
        .as_str()
        .expect("approval id")
        .to_string();
    let pending = pending_approval(&mut client, &approval_id);
    assert_eq!(pending["category"], "budget", "{pending}");
    let identity = windagent_gateway::budget::budget_identity(&background_budget());
    assert!(
        identity.starts_with("budget:bg:background:||day|"),
        "{identity}"
    );
    let digest = sha2::Sha256::digest(identity.as_bytes());
    let expected: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    assert_eq!(
        approval_id,
        background_approval_id(&run_id, None, &expected),
        "{run}"
    );
    assert!(
        mock.requests().is_empty(),
        "denied model call must not reach the provider"
    );

    client.call(
        "approval.decide",
        json!({ "approval_id": approval_id, "decision": "allow" }),
    );
    let done = wait_run_state(&mut client, &run_id, &["done"]);
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(mock.requests().len(), 1);
    client.close();
}

#[test]
fn budget_approval_exempts_one_retried_attempt_then_parks_again() {
    let mock = MockProvider::start(vec![MockStep::Text("ok".to_string())]);
    let profile = ProfileFixture::new();
    write_zero_budget_profile(&profile, mock.port);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let (mut client, workspace_id) = spawn_with_credential(&profile, &workspace);
    // The exempted attempt makes one model call and then fails on the token
    // cap, so the same run can be retried without a fresh approval.
    let run_id = upsert_and_run(&mut client, &workspace_id, Some(1));

    let run = wait_run_state(&mut client, &run_id, &["needs_approval"]);
    let approval_id = run["approval_id"]
        .as_str()
        .expect("approval id")
        .to_string();
    let pending = pending_approval(&mut client, &approval_id);
    assert_eq!(pending["category"], "budget", "{pending}");
    assert!(mock.requests().is_empty());

    client.call(
        "approval.decide",
        json!({ "approval_id": approval_id, "decision": "allow" }),
    );
    let exempted = wait_run_state(&mut client, &run_id, &["failed", "needs_approval", "done"]);
    assert_eq!(exempted["state"], "failed", "{exempted}");
    let reason = exempted["stop_reason"].as_str().unwrap_or("");
    assert!(reason.contains("token cap"), "{exempted}");
    assert_eq!(mock.requests().len(), 1, "the exempted attempt ran once");

    client.call("run.retry", json!({ "run_id": run_id }));
    let parked = wait_run_state(&mut client, &run_id, &["needs_approval"]);
    assert_eq!(parked["state"], "needs_approval", "{parked}");
    assert_eq!(
        parked["approval_id"].as_str(),
        Some(approval_id.as_str()),
        "{parked}"
    );
    let reparked = pending_approval(&mut client, &approval_id);
    assert_eq!(reparked["category"], "budget", "{reparked}");
    assert_eq!(
        mock.requests().len(),
        1,
        "the approval was consumed, so the next attempt parks before calling the provider"
    );
    client.close();
}
