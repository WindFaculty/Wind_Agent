//! API v4 run group over a real host: schedules, background runs, triggers,
//! attention inbox, insights and the seven events of topic `run`.

use crate::common;

use std::fs;
use std::time::{Duration, Instant};

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use windagent_memory_api::LookAroundSettings;
use windagent_runtime_host::base::settings::default_settings;
use windagent_schedule_api::TriggerSettings;
use windagent_setting_api::OrchestrationSettings;
use windagent_testkit::wait_until_or_panic;
use windagent_types::{ModelRef, SafeU64};
use windagent_vm_api::SessionExecution;

fn profile_with_mock(port: u16) -> ProfileFixture {
    profile_with_mock_and_webhook(port, 0)
}

fn profile_with_mock_and_webhook(port: u16, webhook_port: u16) -> ProfileFixture {
    let profile = ProfileFixture::new();
    let catalog = json!({
        "providers": [{
            "id": "mock",
            "name": "Mock",
            "protocol": "openai_chat",
            "base_url": format!("http://127.0.0.1:{port}/v1"),
            "auth": "none",
            "include_usage": false,
        }],
        "models": [{
            "provider_id": "mock",
            "model_id": "mock",
            "display_name": "Mock",
            "context_window": 128_000,
            "max_output_tokens": 4096,
            "supports_tools": true,
            "supports_reasoning": false,
        }],
    });
    fs::write(
        profile.root().join("catalog").join("models.user.json"),
        serde_json::to_vec_pretty(&catalog).expect("catalog"),
    )
    .expect("write catalog");
    let mut settings = default_settings();
    settings.default_execution = Some(SessionExecution::Host);
    settings.orchestration = Some(OrchestrationSettings {
        enabled: true,
        circuit_breaker_failures: 3,
        max_depth: 2,
        max_parallel_workers: SafeU64::new(4),
        min_free_disk_gb: SafeU64::new(0),
        coordinator_can_approve: true,
        worker_desktop: false,
        triggers: TriggerSettings {
            enabled: true,
            webhook_port: SafeU64::new(u64::from(webhook_port)),
            ..Default::default()
        },
        external_workers_enabled: false,
    });
    settings.look_around = Some(LookAroundSettings {
        enabled: true,
        model: Some(ModelRef {
            provider_id: "mock".into(),
            model_id: "mock".into(),
        }),
        ..Default::default()
    });
    fs::write(
        profile.root().join("config").join("settings.json"),
        serde_json::to_vec_pretty(&settings).expect("settings"),
    )
    .expect("write settings");
    profile
}

fn wait_state(client: &mut Client, run_id: &str, wanted: &[&str]) -> Value {
    let deadline = Instant::now() + Duration::from_secs(45);
    loop {
        let result = client.call("run.get", json!({ "run_id": run_id }));
        let state = result["run"]["state"].as_str().unwrap_or("?").to_string();
        if wanted.contains(&state.as_str()) {
            return result;
        }
        assert!(
            Instant::now() < deadline,
            "run {run_id} stuck in {state}: {result}"
        );
        std::thread::sleep(Duration::from_millis(80));
    }
}

fn schedule_input(workspace_id: &str, name: &str) -> Value {
    json!({
        "name": name,
        "enabled": true,
        "trigger": { "type": "every", "every_ms": 86_400_000 },
        "workspace_id": workspace_id,
        "prompt": "Làm việc nền",
        "model_ref": { "provider_id": "mock", "model_id": "mock" },
        "mode": "normal",
        "isolation": "worktree",
        "delegate_agents": [],
        "mcp_servers": [],
        "policy": { "cooldown_ms": 1_000, "max_runs_per_day": 5 },
        "session_reuse": "fresh",
    })
}

fn template() -> Value {
    json!({
        "objective_template": "Xử lý {event_type} ở {repo}",
        "task_title_template": "Trigger {event_id}",
        "task_spec_template": "Làm việc:\n{untrusted_content}",
        "runner": "internal",
        "isolation": "worktree",
        "model_ref": { "provider_id": "mock", "model_id": "mock" },
        "max_runs_per_hour": 5,
        "cooldown_ms": 0,
    })
}

#[test]
fn schedules_and_runs_over_v4() {
    let mock = MockProvider::start(vec![MockStep::Text("xong".to_string())]);
    let profile = profile_with_mock(mock.port);
    let workspace = windagent_testkit::git_repo(&[("README.md", "demo\n")]);
    let (mut client, _) = Client::open(&profile);
    let opened = client.call(
        "workspace.open",
        json!({ "path": workspace.path().to_string_lossy() }),
    );
    let workspace_id = opened["workspace_id"]
        .as_str()
        .expect("workspace id")
        .to_string();
    client.call("schedule.background.set", json!({ "enabled": true }));

    let empty = client.call("schedule.list", json!({}));
    assert_eq!(empty["items"], json!([]), "{empty}");
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "run", "since": empty["watermark"] }] }),
    );

    // Create: every_ms is stored as seconds and converted back, revision covers the view.
    let created = client.call(
        "schedule.upsert",
        json!({ "schedule": schedule_input(&workspace_id, "Quét hằng ngày") }),
    );
    let schedule_id = created["schedule_id"]
        .as_str()
        .expect("schedule id")
        .to_string();
    assert_eq!(created["trigger"]["type"], "every", "{created}");
    assert_eq!(created["trigger"]["every_ms"], 86_400_000, "{created}");
    assert_eq!(created["workspace_id"], workspace_id.as_str(), "{created}");
    assert_eq!(created["mode"], "normal", "{created}");
    assert_eq!(created["isolation"], "worktree", "{created}");
    assert_eq!(created["session_reuse"], "fresh", "{created}");
    assert_eq!(created["policy"]["cooldown_ms"], 1_000, "{created}");
    assert_eq!(created["policy"]["max_runs_per_day"], 5, "{created}");
    assert_eq!(created["paused"], Value::Bool(false), "{created}");
    let first_revision = created["revision"].as_u64().expect("revision");
    assert_ne!(first_revision, 0, "{created}");
    let event = client.event_where("run", "schedule.updated", |data| {
        data["schedule_id"] == schedule_id.as_str() && data["revision"] == first_revision
    });
    assert_eq!(event["name"], "Quét hằng ngày", "{event}");

    // Edit needs expected_revision, rejects stale and missing revisions.
    let mut edit = schedule_input(&workspace_id, "Quét lại");
    edit["schedule_id"] = json!(schedule_id);
    let missing = client.error("schedule.upsert", json!({ "schedule": edit }));
    assert_eq!(missing["code"], "invalid_params", "{missing}");
    let stale = client.error(
        "schedule.upsert",
        json!({ "schedule": edit, "expected_revision": first_revision + 1 }),
    );
    assert_eq!(stale["code"], "conflict", "{stale}");
    assert_eq!(
        stale["details"]["current_revision"], first_revision,
        "{stale}"
    );
    let updated = client.call(
        "schedule.upsert",
        json!({ "schedule": edit, "expected_revision": first_revision }),
    );
    let second_revision = updated["revision"].as_u64().expect("revision 2");
    assert_ne!(second_revision, first_revision, "{updated}");
    assert_eq!(updated["name"], "Quét lại", "{updated}");
    client.event_where("run", "schedule.updated", |data| {
        data["schedule_id"] == schedule_id.as_str() && data["revision"] == second_revision
    });

    // Pause toggles and emits; editing keeps the paused flag.
    let paused = client.call(
        "schedule.pause",
        json!({ "schedule_id": schedule_id, "paused": true }),
    );
    assert_eq!(paused["paused"], Value::Bool(true), "{paused}");
    let pause_revision = paused["revision"].as_u64().expect("pause revision");
    assert_ne!(pause_revision, second_revision, "{paused}");
    client.event_where("run", "schedule.updated", |data| {
        data["schedule_id"] == schedule_id.as_str()
            && data["paused"] == true
            && data["revision"] == pause_revision
    });
    let mut edit_paused = schedule_input(&workspace_id, "Quét lần ba");
    edit_paused["schedule_id"] = json!(schedule_id);
    let kept = client.call(
        "schedule.upsert",
        json!({ "schedule": edit_paused, "expected_revision": pause_revision }),
    );
    assert_eq!(kept["paused"], Value::Bool(true), "{kept}");
    let resumed = client.call(
        "schedule.pause",
        json!({ "schedule_id": schedule_id, "paused": false }),
    );
    assert_eq!(resumed["paused"], Value::Bool(false), "{resumed}");

    // Normal run: done, listed, fetched, and evented.
    mock.set_steps(vec![MockStep::Text("xong".to_string())]);
    let started = client.call("schedule.run_now", json!({ "schedule_id": schedule_id }));
    let run_id = started["run_id"].as_str().expect("run id").to_string();
    assert_eq!(started["schedule_id"], schedule_id.as_str(), "{started}");
    client.event_where("run", "run.updated", |data| {
        data["run_id"] == run_id.as_str()
    });
    let done = wait_state(&mut client, &run_id, &["done"]);
    assert_eq!(done["run"]["state"], "done", "{done}");
    assert!(done["prompt"].is_string(), "{done}");
    assert_eq!(done["run"]["workspace_id"], workspace_id.as_str(), "{done}");
    client.event_where("run", "run.updated", |data| {
        data["run_id"] == run_id.as_str() && data["state"] == "done"
    });
    let listed = client.call(
        "run.list",
        json!({ "schedule_id": schedule_id, "state": "done" }),
    );
    assert!(
        listed["items"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["run_id"] == run_id.as_str())),
        "{listed}"
    );

    // Running run cancels.
    mock.set_steps(vec![MockStep::Stall]);
    let slow = client.call("schedule.run_now", json!({ "schedule_id": schedule_id }));
    let slow_id = slow["run_id"].as_str().expect("slow run").to_string();
    wait_state(&mut client, &slow_id, &["running"]);
    let cancelled = client.call("run.cancel", json!({ "run_id": slow_id }));
    assert_eq!(cancelled["state"], "cancelled", "{cancelled}");
    wait_state(&mut client, &slow_id, &["cancelled"]);
    client.event_where("run", "run.updated", |data| {
        data["run_id"] == slow_id.as_str() && data["state"] == "cancelled"
    });

    // Token cap fails the run; retry increments the attempt and fails again.
    mock.set_steps(vec![MockStep::Text("ok".to_string())]);
    let mut capped_input = schedule_input(&workspace_id, "Chạm trần");
    capped_input["per_run_max_tokens"] = json!(1);
    let capped = client.call("schedule.upsert", json!({ "schedule": capped_input }));
    let capped_id = capped["schedule_id"]
        .as_str()
        .expect("capped id")
        .to_string();
    assert_eq!(capped["per_run_max_tokens"], 1, "{capped}");
    let failing = client.call("schedule.run_now", json!({ "schedule_id": capped_id }));
    let failing_id = failing["run_id"].as_str().expect("failing run").to_string();
    let failed = wait_state(&mut client, &failing_id, &["failed"]);
    assert_eq!(failed["run"]["attempt"], 1, "{failed}");
    assert!(
        failed["run"]["stop_reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("token cap")),
        "{failed}"
    );
    let retried = client.call("run.retry", json!({ "run_id": failing_id }));
    assert_eq!(retried["attempt"], 2, "{retried}");
    let failed_again = wait_state(&mut client, &failing_id, &["failed"]);
    assert_eq!(failed_again["run"]["attempt"], 2, "{failed_again}");
    client.event_where("run", "run.updated", |data| {
        data["run_id"] == failing_id.as_str() && data["state"] == "failed"
    });

    // Pagination cuts the page before building views.
    let page_one = client.call("run.list", json!({ "limit": 2 }));
    assert_eq!(
        page_one["items"].as_array().map(Vec::len),
        Some(2),
        "{page_one}"
    );
    let cursor = page_one["next_cursor"]
        .as_str()
        .expect("next cursor")
        .to_string();
    let page_two = client.call("run.list", json!({ "limit": 2, "cursor": cursor }));
    assert_eq!(
        page_two["items"].as_array().map(Vec::len),
        Some(1),
        "{page_two}"
    );
    assert!(page_two["next_cursor"].is_null(), "{page_two}");
    let bad_cursor = client.error("run.list", json!({ "cursor": "khong-hop-le" }));
    assert_eq!(bad_cursor["code"], "invalid_params", "{bad_cursor}");

    // Remove cancels/removes and emits; unknown schedule is not_found.
    client.call("schedule.remove", json!({ "schedule_id": capped_id }));
    client.event_where("run", "schedule.removed", |data| {
        data["schedule_id"] == capped_id.as_str()
    });
    let left = client.call("schedule.list", json!({}));
    assert_eq!(left["items"].as_array().map(Vec::len), Some(1), "{left}");
    let gone = client.error(
        "schedule.pause",
        json!({ "schedule_id": capped_id, "paused": true }),
    );
    assert_eq!(gone["code"], "not_found", "{gone}");
    assert_eq!(
        left["items"][0]["schedule_id"],
        schedule_id.as_str(),
        "{left}"
    );
    client.close();
}

#[test]
fn triggers_attention_and_insights_over_v4() {
    let mock = MockProvider::start(vec![MockStep::Text("khong phai json".to_string())]);
    let profile = profile_with_mock(mock.port);
    let workspace = windagent_testkit::git_repo(&[("README.md", "demo\n")]);
    let (mut client, _) = Client::open(&profile);
    let opened = client.call(
        "workspace.open",
        json!({ "path": workspace.path().to_string_lossy() }),
    );
    let workspace_id = opened["workspace_id"]
        .as_str()
        .expect("workspace id")
        .to_string();
    let empty = client.call("schedule.list", json!({}));
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "run", "since": empty["watermark"] }] }),
    );

    // Create a webhook trigger: the secret is write-only and stored.
    let secret = "wh-secret-0123456789";
    let mut webhook_input = json!({
        "name": "Webhook thử",
        "enabled": true,
        "kind": "webhook",
        "workspace_id": workspace_id,
        "webhook": { "event_filter": ["pull_request.opened"], "mention_login": "alice" },
        "template": template(),
        "allowed_actors": ["Alice"],
    });
    let first = client.call(
        "trigger.upsert",
        json!({ "trigger": webhook_input, "webhook_secret": secret }),
    );
    let webhook_id = first["trigger_id"]
        .as_str()
        .expect("trigger id")
        .to_string();
    assert_eq!(first["has_secret"], Value::Bool(true), "{first}");
    assert!(first["webhook_secret"].is_null(), "{first}");
    assert!(!first.to_string().contains(secret), "{first}");
    assert_eq!(first["kind"], "webhook", "{first}");
    assert_eq!(first["allowed_actors"], json!(["alice"]), "{first}");
    assert_eq!(first["template"]["runner"], "internal", "{first}");
    assert_eq!(first["template"]["isolation"], "worktree", "{first}");
    assert_eq!(first["template"]["cooldown_ms"], 0, "{first}");
    assert_eq!(first["template"]["max_runs_per_hour"], 5, "{first}");
    assert!(first["poll"].is_null(), "{first}");
    let first_revision = first["revision"].as_u64().expect("trigger revision");
    client.event_where("run", "trigger.updated", |data| {
        data["trigger_id"] == webhook_id.as_str() && data["revision"] == first_revision
    });

    // Poll of a webhook trigger reports an error status.
    let webhook_poll = client.call("trigger.poll", json!({ "trigger_id": webhook_id }));
    assert_eq!(webhook_poll["status"], "error", "{webhook_poll}");

    // Edit requires expected_revision; stale conflicts, missing secret is kept.
    webhook_input["trigger_id"] = json!(webhook_id);
    webhook_input["name"] = json!("Webhook tắt");
    webhook_input["enabled"] = json!(false);
    webhook_input["webhook"]["event_filter"] = json!([]);
    let missing = client.error("trigger.upsert", json!({ "trigger": webhook_input }));
    assert_eq!(missing["code"], "invalid_params", "{missing}");
    let stale = client.error(
        "trigger.upsert",
        json!({ "trigger": webhook_input, "expected_revision": first_revision + 1 }),
    );
    assert_eq!(stale["code"], "conflict", "{stale}");
    assert_eq!(
        stale["details"]["current_revision"], first_revision,
        "{stale}"
    );
    let edited = client.call(
        "trigger.upsert",
        json!({ "trigger": webhook_input, "expected_revision": first_revision }),
    );
    let second_revision = edited["revision"].as_u64().expect("trigger revision 2");
    assert_ne!(second_revision, first_revision, "{edited}");
    assert_eq!(edited["enabled"], Value::Bool(false), "{edited}");
    assert_eq!(edited["has_secret"], Value::Bool(true), "{edited}");
    assert!(edited["poll"].is_null(), "{edited}");
    client.event_where("run", "trigger.updated", |data| {
        data["trigger_id"] == webhook_id.as_str() && data["revision"] == second_revision
    });

    // A github_poll trigger carries its poll state and honours enabled.
    let poll_input = json!({
        "name": "Theo dõi PR",
        "enabled": false,
        "kind": "github_poll",
        "workspace_id": workspace_id,
        "github_poll": {
            "repo": "owner/repo",
            "events": ["pr_opened", "check_failed"],
            "branch": "main",
            "poll_interval_ms": 120_000,
            "mention_login": "alice",
        },
        "template": template(),
        "allowed_actors": ["bob"],
    });
    let poll_trigger = client.call("trigger.upsert", json!({ "trigger": poll_input }));
    let poll_id = poll_trigger["trigger_id"]
        .as_str()
        .expect("poll trigger id")
        .to_string();
    assert_eq!(poll_trigger["kind"], "github_poll", "{poll_trigger}");
    assert_eq!(
        poll_trigger["github_poll"]["poll_interval_ms"], 120_000,
        "{poll_trigger}"
    );
    assert_eq!(
        poll_trigger["github_poll"]["events"],
        json!(["pr_opened", "check_failed"]),
        "{poll_trigger}"
    );
    assert_eq!(
        poll_trigger["has_secret"],
        Value::Bool(false),
        "{poll_trigger}"
    );
    assert_eq!(poll_trigger["poll"]["runs_created"], 0, "{poll_trigger}");
    assert_eq!(
        poll_trigger["poll"]["consecutive_failures"], 0,
        "{poll_trigger}"
    );
    client.event_where("run", "trigger.updated", |data| {
        data["trigger_id"] == poll_id.as_str()
    });
    let disabled = client.call("trigger.poll", json!({ "trigger_id": poll_id }));
    assert_eq!(disabled["status"], "disabled", "{disabled}");
    assert_eq!(disabled["events"], 0, "{disabled}");
    assert_eq!(disabled["runs_created"], 0, "{disabled}");

    // List filters by workspace and never leaks the secret.
    let listed = client.call("trigger.list", json!({ "workspace_id": workspace_id }));
    assert_eq!(
        listed["items"].as_array().map(Vec::len),
        Some(2),
        "{listed}"
    );
    assert!(!listed.to_string().contains(secret), "{listed}");
    let other = client.call("trigger.list", json!({ "workspace_id": "ws_khac" }));
    assert_eq!(other["items"], json!([]), "{other}");
    let unknown_poll = client.error("trigger.poll", json!({ "trigger_id": "khong-co" }));
    assert_eq!(unknown_poll["code"], "not_found", "{unknown_poll}");

    // Remove emits once and is idempotent; polling a removed trigger fails.
    client.call("trigger.remove", json!({ "trigger_id": poll_id }));
    client.event_where("run", "trigger.removed", |data| {
        data["trigger_id"] == poll_id.as_str()
    });
    client.call("trigger.remove", json!({ "trigger_id": poll_id }));
    let gone = client.error("trigger.poll", json!({ "trigger_id": poll_id }));
    assert_eq!(gone["code"], "not_found", "{gone}");
    client.call("trigger.remove", json!({ "trigger_id": webhook_id }));
    client.event_where("run", "trigger.removed", |data| {
        data["trigger_id"] == webhook_id.as_str()
    });

    // Attention inbox is empty; dismissing unknown or empty ids fails.
    let attention = client.call("attention.list", json!({}));
    assert_eq!(attention["items"], json!([]), "{attention}");
    assert!(attention["watermark"].is_object(), "{attention}");
    let no_item = client.error(
        "attention.dismiss",
        json!({ "attention_id": "attn_khong_co" }),
    );
    assert_eq!(no_item["code"], "not_found", "{no_item}");
    let blank_item = client.error("attention.dismiss", json!({ "attention_id": "" }));
    assert_eq!(blank_item["code"], "invalid_params", "{blank_item}");

    // Insight is a job; its report is listed, evented and dismissed.
    let started = client.call("insight.run_now", json!({}));
    let job_id = started["job_id"].as_str().expect("job id").to_string();
    let report = wait_insight_job(&mut client, &job_id);
    let insight_id = report["insight_id"]
        .as_str()
        .expect("insight id")
        .to_string();
    assert_eq!(report["trigger"], "manual", "{report}");
    assert_eq!(report["status"], "invalid_output", "{report}");
    assert_eq!(report["input_counts"]["workers"], 0, "{report}");
    client.event_where("run", "insight.updated", |data| {
        data["insight_id"] == insight_id.as_str() && data["dismissed_ms"].is_null()
    });
    let insights = client.call("insight.list", json!({}));
    assert!(
        insights["items"].as_array().is_some_and(|items| items
            .iter()
            .any(|item| item["insight_id"] == insight_id.as_str())),
        "{insights}"
    );
    let none_for_other = client.call("insight.list", json!({ "workspace_id": "ws_khac" }));
    assert_eq!(none_for_other["items"], json!([]), "{none_for_other}");
    let dismissed = client.call("insight.dismiss", json!({ "insight_id": insight_id }));
    let dismissed_ms = dismissed["dismissed_ms"].as_u64().expect("dismissed ms");
    client.event_where("run", "insight.updated", |data| {
        data["insight_id"] == insight_id.as_str() && data["dismissed_ms"] == dismissed_ms
    });
    let again = client.call("insight.dismiss", json!({ "insight_id": insight_id }));
    assert_eq!(again["dismissed_ms"], dismissed_ms, "{again}");
    let no_insight = client.error("insight.dismiss", json!({ "insight_id": "lar_khong_co" }));
    assert_eq!(no_insight["code"], "not_found", "{no_insight}");
    client.close();
}

fn wait_insight_job(client: &mut Client, job_id: &str) -> Value {
    wait_until_or_panic(Duration::from_secs(45), Duration::from_millis(50), || {
        let job = client.call("job.get", json!({ "job_id": job_id }));
        job["state"] == "succeeded" || job["state"] == "failed"
    });
    let job = client.call("job.get", json!({ "job_id": job_id }));
    assert_eq!(job["state"], "succeeded", "{job}");
    job["result"].clone()
}

fn free_loopback_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind probe port");
    listener.local_addr().expect("probe addr").port()
}

fn hmac_sha256_hex(secret: &str, body: &[u8]) -> String {
    let mut block = [0u8; 64];
    let key = secret.as_bytes();
    if key.len() > 64 {
        let digest = Sha256::digest(key);
        block[..digest.len()].copy_from_slice(&digest);
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    for byte in block {
        inner.update([byte ^ 0x36]);
    }
    inner.update(body);
    let inner_digest = inner.finalize();
    let mut outer = Sha256::new();
    for byte in block {
        outer.update([byte ^ 0x5c]);
    }
    outer.update(inner_digest);
    let digest = outer.finalize();
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[test]
fn webhook_trigger_creates_attention_event_and_dismisses_it() {
    let mock = MockProvider::start(vec![MockStep::ToolCalls(vec![common::tool(
        "orch_done",
        json!({
            "outcome": "succeeded",
            "summary": "Đã xử lý sự kiện. Kiểm tra xong.",
            "files_modified": [],
        }),
    )])]);
    let port = free_loopback_port();
    let profile = profile_with_mock_and_webhook(mock.port, port);
    let workspace = windagent_testkit::git_repo(&[("README.md", "demo\n")]);
    let (mut client, _) = Client::open(&profile);
    let opened = client.call(
        "workspace.open",
        json!({ "path": workspace.path().to_string_lossy() }),
    );
    let workspace_id = opened["workspace_id"]
        .as_str()
        .expect("workspace id")
        .to_string();
    let empty = client.call("schedule.list", json!({}));
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "run", "since": empty["watermark"] }] }),
    );

    let secret = "0123456789abcdef";
    let trigger = client.call(
        "trigger.upsert",
        json!({
            "trigger": {
                "name": "Webhook sự kiện",
                "enabled": true,
                "kind": "webhook",
                "workspace_id": workspace_id,
                "webhook": { "event_filter": ["pull_request.opened"] },
                "template": {
                    "objective_template": "Xử lý {event_type} ở {repo}",
                    "task_title_template": "Trigger {event_id}",
                    "task_spec_template": "Làm việc:\n{untrusted_content}",
                    "runner": "internal",
                    "isolation": "worktree",
                    "model_ref": { "provider_id": "mock", "model_id": "mock" },
                    "max_runs_per_hour": 10,
                    "cooldown_ms": 0,
                },
                "allowed_actors": ["alice"],
            },
            "webhook_secret": secret,
        }),
    );
    let trigger_id = trigger["trigger_id"]
        .as_str()
        .expect("trigger id")
        .to_string();

    let payload = json!({
        "action": "opened",
        "repository": { "full_name": "owner/repo" },
        "sender": { "login": "alice" },
        "pull_request": {
            "number": 7,
            "title": "Feature PR",
            "html_url": "https://example.invalid/pr/7",
            "head": { "sha": "abc123" },
            "body": "Mô tả PR",
        },
    });
    let raw = serde_json::to_vec(&payload).expect("encode webhook body");
    let signature = format!("sha256={}", hmac_sha256_hex(secret, &raw));
    let url = format!("http://127.0.0.1:{port}/webhook/{trigger_id}");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("http client");
    let posted = runtime.block_on(async {
        let response = http
            .post(&url)
            .header("content-type", "application/json")
            .header("x-github-event", "pull_request")
            .header("x-hub-signature-256", signature)
            .body(raw)
            .send()
            .await
            .expect("webhook request");
        (
            response.status().as_u16(),
            response.json::<Value>().await.unwrap_or(Value::Null),
        )
    });
    assert_eq!(posted.0, 202, "{:?}", posted.1);
    assert_eq!(posted.1["ok"], Value::Bool(true), "{:?}", posted.1);

    let created = client.event_where("run", "attention.updated", |data| {
        data["trigger_id"] == trigger_id.as_str() && data["dismissed_ms"].is_null()
    });
    assert_eq!(created["kind"], "trigger_result", "{created}");
    assert_eq!(created["trigger_kind"], "webhook", "{created}");
    assert_eq!(created["event_type"], "pr_opened", "{created}");
    assert_eq!(created["repo"], "owner/repo", "{created}");
    assert_eq!(created["pr_number"], 7, "{created}");
    assert_eq!(created["outcome"], "succeeded", "{created}");
    assert_eq!(created["workspace_id"], workspace_id.as_str(), "{created}");
    assert!(created["attention_id"].as_str().is_some(), "{created}");
    assert!(created["run_id"].as_str().is_some(), "{created}");

    let listed = client.call("attention.list", json!({}));
    let item = listed["items"]
        .as_array()
        .and_then(|items| {
            items
                .iter()
                .find(|item| item["attention_id"] == created["attention_id"])
        })
        .cloned()
        .unwrap_or(Value::Null);
    assert_eq!(item, created, "{listed}");
    let attention_id = created["attention_id"]
        .as_str()
        .expect("attention id")
        .to_string();
    let dismissed = client.call("attention.dismiss", json!({ "attention_id": attention_id }));
    let dismissed_ms = dismissed["dismissed_ms"].as_u64().expect("dismissed ms");
    assert_eq!(
        dismissed["attention_id"],
        attention_id.as_str(),
        "{dismissed}"
    );
    client.event_where("run", "attention.updated", |data| {
        data["attention_id"] == attention_id.as_str() && data["dismissed_ms"] == dismissed_ms
    });
    let again = client.call("attention.dismiss", json!({ "attention_id": attention_id }));
    assert_eq!(again["dismissed_ms"], dismissed_ms, "{again}");
    client.close();
}

#[test]
fn m3b_schedule_and_run_defaults_validation_and_background_toggle() {
    let profile = ProfileFixture::new();
    let (mut client, _) = Client::open(&profile);

    for (method, params) in [
        ("schedule.list", json!({})),
        ("run.list", json!({})),
        ("approval.list", json!({})),
    ] {
        let res = client.call(method, params);
        assert_eq!(res["items"], json!([]), "{method}: {res}");
    }

    let schedule = json!({
        "name": "Nightly",
        "enabled": true,
        "trigger": { "type": "every", "every_ms": 3_600_000 },
        "workspace_id": "ws-1",
        "prompt": "Fix the failing tests",
        "delegate_agents": [],
        "mcp_servers": [],
    });

    for (method, params) in [
        ("schedule.upsert", json!({ "schedule": schedule.clone() })),
        ("schedule.remove", json!({ "schedule_id": "sched-1" })),
        ("schedule.run_now", json!({ "schedule_id": "sched-1" })),
        (
            "schedule.pause",
            json!({ "schedule_id": "sched-1", "paused": true }),
        ),
        ("run.get", json!({ "run_id": "run-1" })),
        ("run.cancel", json!({ "run_id": "run-1" })),
        ("run.retry", json!({ "run_id": "run-1" })),
        (
            "approval.decide",
            json!({ "approval_id": "apr-1", "decision": "allow" }),
        ),
    ] {
        let err = client.error(method, params);
        assert_eq!(
            err["code"], "not_found",
            "{method} should be not_found: {err}"
        );
    }

    // DTO + trigger validation: interval below one minute, unknown run-state
    // and unknown fields are invalid_params.
    let mut too_fast = schedule;
    too_fast["trigger"] = json!({ "type": "every", "every_ms": 30_000 });
    let err = client.error("schedule.upsert", json!({ "schedule": too_fast }));
    assert_eq!(err["code"], "invalid_params", "{err}");

    let err = client.error("run.list", json!({ "state": "bogus" }));
    assert_eq!(err["code"], "invalid_params", "{err}");

    let err = client.error("schedule.list", json!({ "unexpected_field": true }));
    assert_eq!(err["code"], "invalid_params", "{err}");

    // schedule.background.set toggles only background.enabled while preserving defaults.
    assert_eq!(
        client.call("schedule.background.set", json!({ "enabled": false })),
        json!({})
    );
    let settings = client.call("setting.get", json!({}));
    assert_eq!(
        settings["setting"]["background"]["enabled"], false,
        "{settings}"
    );
    assert_eq!(
        settings["setting"]["background"]["max_parallel_runs"], 6,
        "{settings}"
    );
    assert_eq!(
        settings["setting"]["background"]["per_run_max_tokens"], 2_000_000,
        "{settings}"
    );
    assert_eq!(
        client.call("schedule.background.set", json!({ "enabled": true })),
        json!({})
    );
    let settings = client.call("setting.get", json!({}));
    assert_eq!(
        settings["setting"]["background"]["enabled"], true,
        "{settings}"
    );
    client.close();
}

#[test]
fn m3b_schedule_rpc_round_trip_with_known_workspace() {
    let profile = ProfileFixture::new();
    let (mut client, _) = Client::open(&profile);

    assert_eq!(
        client.call("schedule.background.set", json!({ "enabled": false })),
        json!({})
    );

    let ws_dir = tempfile::tempdir().expect("workspace dir");
    let ws_id = client.open_workspace(ws_dir.path());

    let base_schedule = |prompt: &str| {
        json!({
            "name": "Nightly",
            "enabled": true,
            "trigger": { "type": "every", "every_ms": 3_600_000 },
            "workspace_id": ws_id,
            "prompt": prompt,
            "delegate_agents": [],
            "mcp_servers": [],
        })
    };

    // Invalid cron is invalid_params, checked before workspace lookup.
    let mut bad_cron = base_schedule("Fix the failing tests");
    bad_cron["trigger"] = json!({ "type": "cron", "expr": "61 * * * *", "timezone": "UTC" });
    let err = client.error("schedule.upsert", json!({ "schedule": bad_cron }));
    assert_eq!(err["code"], "invalid_params", "{err}");

    // Delegation is refused until agents are probed (`dependency_missing` on v4).
    let mut delegated = base_schedule("Fix the failing tests");
    delegated["delegate_agents"] = json!(["agy"]);
    let err = client.error("schedule.upsert", json!({ "schedule": delegated }));
    assert_eq!(err["code"], "dependency_missing", "{err}");

    // Unknown workspace is not_found.
    let mut ghost = base_schedule("Fix the failing tests");
    ghost["workspace_id"] = json!("ws-unknown");
    let err = client.error("schedule.upsert", json!({ "schedule": ghost }));
    assert_eq!(err["code"], "not_found", "{err}");

    // A secret-shaped prompt upserts fine but carries a server warning.
    let saved = client.call(
        "schedule.upsert",
        json!({ "schedule": base_schedule("deploy using api_key=my_secret_99") }),
    );
    let schedule_id = saved["schedule_id"]
        .as_str()
        .expect("schedule id")
        .to_string();
    let warnings = saved["warnings"].as_array().expect("warnings array");
    assert!(
        warnings
            .iter()
            .any(|w| w.as_str().is_some_and(|text| !text.is_empty())),
        "secret-shaped prompt must warn: {saved}"
    );
    assert!(saved["next_run_at_ms"].is_number(), "{saved}");

    let listed = client.call("schedule.list", json!({ "workspace_id": ws_id }));
    assert_eq!(
        listed["items"].as_array().map(Vec::len),
        Some(1),
        "{listed}"
    );
    assert_eq!(listed["items"][0]["schedule_id"], schedule_id, "{listed}");

    // run_now materializes one queued run; a second conflicts (`invalid_state`).
    let now = client.call("schedule.run_now", json!({ "schedule_id": schedule_id }));
    assert_eq!(now["state"], "queued", "{now}");
    let run_id = now["run_id"].as_str().expect("run_id").to_string();

    let again = client.error("schedule.run_now", json!({ "schedule_id": schedule_id }));
    assert_eq!(again["code"], "invalid_state", "{again}");

    let runs = client.call("run.list", json!({ "schedule_id": schedule_id }));
    assert_eq!(runs["items"].as_array().map(Vec::len), Some(1), "{runs}");
    assert_eq!(runs["items"][0]["run_id"], run_id, "{runs}");
    assert_eq!(runs["items"][0]["state"], "queued", "{runs}");

    let detail = client.call("run.get", json!({ "run_id": run_id }));
    assert_eq!(detail["run"]["run_id"], run_id, "{detail}");
    assert_eq!(detail["run"]["state"], "queued", "{detail}");

    // Retry requires failed/interrupted; a queued run conflicts.
    let retry = client.error("run.retry", json!({ "run_id": run_id }));
    assert_eq!(retry["code"], "invalid_state", "{retry}");

    // Pause flips only the paused flag.
    let paused = client.call(
        "schedule.pause",
        json!({ "schedule_id": schedule_id, "paused": true }),
    );
    assert_eq!(paused["paused"], true, "{paused}");
    let listed = client.call("schedule.list", json!({ "workspace_id": ws_id }));
    assert_eq!(listed["items"][0]["paused"], true, "{listed}");

    // Cancel terminates the run; cancel/retry afterwards conflict.
    let cancelled = client.call("run.cancel", json!({ "run_id": run_id }));
    assert_eq!(cancelled["state"], "cancelled", "{cancelled}");

    let recancel = client.error("run.cancel", json!({ "run_id": run_id }));
    assert_eq!(recancel["code"], "invalid_state", "{recancel}");
    let retry = client.error("run.retry", json!({ "run_id": run_id }));
    assert_eq!(retry["code"], "invalid_state", "{retry}");

    let cancelled_runs = client.call(
        "run.list",
        json!({ "schedule_id": schedule_id, "state": "cancelled" }),
    );
    assert_eq!(
        cancelled_runs["items"].as_array().map(Vec::len),
        Some(1),
        "{cancelled_runs}"
    );

    // Removing the schedule empties the workspace list.
    assert_eq!(
        client.call("schedule.remove", json!({ "schedule_id": schedule_id })),
        json!({})
    );
    let listed = client.call("schedule.list", json!({ "workspace_id": ws_id }));
    assert_eq!(listed["items"], json!([]), "{listed}");
    client.close();
}
