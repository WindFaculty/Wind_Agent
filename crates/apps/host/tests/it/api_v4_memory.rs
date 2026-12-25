//! API v4: `memory.*` entries, undo errors and upkeep reports.

use crate::common;

use std::collections::HashSet;
use std::time::{Duration, Instant};

use common::v4::{Client, open_workspace};
use common::{MockProvider, MockStep, ProfileFixture, WorkspaceFixture};
use serde_json::{Value, json};

fn provider_profile(mock: &MockProvider) -> ProfileFixture {
    let profile = ProfileFixture::new();
    std::fs::write(
        profile.root().join("catalog").join("models.user.json"),
        serde_json::to_vec(&json!({
            "providers": [{
                "id": "mock",
                "name": "Mock mock",
                "protocol": "openai_chat",
                "base_url": format!("http://127.0.0.1:{}/v1", mock.port),
                "auth": "none",
                "include_usage": false,
            }],
            "models": [{
                "provider_id": "mock",
                "model_id": "mock",
                "display_name": "Mock mock",
                "context_window": 128000,
                "max_output_tokens": 4096,
                "supports_tools": true,
                "supports_reasoning": false,
            }],
        }))
        .expect("encode catalog"),
    )
    .expect("write catalog");
    profile
}

fn wait_job(client: &mut Client, job_id: &Value) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let job = client.call("job.get", json!({ "job_id": job_id }));
        let state = job["state"].as_str().unwrap_or_default();
        if state != "running" && state != "queued" {
            return job;
        }
        assert!(Instant::now() < deadline, "job still running: {job}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn memory_entries_are_added_edited_deleted_with_revisions() {
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_owned(), 1)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let workspace_id = open_workspace(&profile, &workspace);
    let (mut client, _) = Client::open(&profile);

    let empty = client.call("memory.list", json!({ "workspace_id": workspace_id }));
    assert_eq!(empty["items"], json!([]), "{empty}");

    let added = client.call(
        "memory.update",
        json!({ "scope": "user", "text": "Người dùng thích cà phê sữa" }),
    );
    assert_eq!(added["scope"], "user", "{added}");
    assert_eq!(added["text"], "Người dùng thích cà phê sữa", "{added}");
    assert_eq!(added["source"], "user", "{added}");
    assert_eq!(added["is_new"], false, "{added}");
    assert!(added["created_ms"].as_u64().is_some(), "{added}");
    assert!(added["revision"].as_u64().is_some(), "{added}");
    let user_id = added["memory_id"].clone();
    let first_revision = added["revision"].clone();

    let workspace_entry = client.call(
        "memory.update",
        json!({ "scope": "workspace", "workspace_id": workspace_id, "text": "Dự án dùng Rust" }),
    );
    assert_eq!(workspace_entry["scope"], "workspace", "{workspace_entry}");

    let listed = client.call(
        "memory.list",
        json!({ "workspace_id": workspace_id, "mark_seen": true }),
    );
    let items = listed["items"].as_array().expect("items");
    assert_eq!(items.len(), 2, "{listed}");
    assert_eq!(
        items
            .iter()
            .find(|item| item["memory_id"] == user_id)
            .map(|item| item["revision"].clone()),
        Some(first_revision.clone()),
        "{listed}"
    );

    let missing_revision = client.error(
        "memory.update",
        json!({ "scope": "user", "memory_id": user_id, "text": "Đổi mà thiếu revision" }),
    );
    assert_eq!(
        missing_revision["code"], "invalid_params",
        "{missing_revision}"
    );

    let edited = client.call(
        "memory.update",
        json!({
            "scope": "user",
            "memory_id": user_id,
            "text": "Người dùng chỉ uống trà",
            "expected_revision": first_revision,
        }),
    );
    assert_eq!(edited["text"], "Người dùng chỉ uống trà", "{edited}");
    assert_ne!(edited["revision"], first_revision, "{edited}");
    let second_revision = edited["revision"].clone();

    let stale = client.error(
        "memory.update",
        json!({
            "scope": "user",
            "memory_id": user_id,
            "text": "Ghi đè bằng bản cũ",
            "expected_revision": first_revision,
        }),
    );
    assert_eq!(stale["code"], "conflict", "{stale}");
    assert_eq!(
        stale["details"]["current_revision"], second_revision,
        "{stale}"
    );

    let no_workspace = client.error(
        "memory.delete",
        json!({ "scope": "workspace", "memory_id": "x" }),
    );
    assert_eq!(no_workspace["code"], "invalid_params", "{no_workspace}");

    let stale_delete = client.error(
        "memory.delete",
        json!({ "scope": "user", "memory_id": user_id, "expected_revision": first_revision }),
    );
    assert_eq!(stale_delete["code"], "conflict", "{stale_delete}");
    client.call(
        "memory.delete",
        json!({ "scope": "user", "memory_id": user_id, "expected_revision": second_revision }),
    );
    let missing_delete = client.error(
        "memory.delete",
        json!({ "scope": "user", "memory_id": user_id, "expected_revision": second_revision }),
    );
    assert_eq!(missing_delete["code"], "not_found", "{missing_delete}");
    let unknown_delete = client.error(
        "memory.delete",
        json!({ "scope": "user", "memory_id": "khong-co" }),
    );
    assert_eq!(unknown_delete["code"], "not_found", "{unknown_delete}");
    let after = client.call("memory.list", json!({ "workspace_id": workspace_id }));
    assert_eq!(after["items"].as_array().map(Vec::len), Some(1), "{after}");
    assert_eq!(
        after["items"][0]["memory_id"], workspace_entry["memory_id"],
        "{after}"
    );

    let unknown_batch = client.error(
        "memory.undo",
        json!({ "scope": "user", "batch_id": "khong-co-batch" }),
    );
    assert_eq!(unknown_batch["code"], "not_found", "{unknown_batch}");
    client.close();
}

#[test]
fn upkeep_reports_are_stored_and_paginated() {
    let mock = MockProvider::start(vec![MockStep::Text("Không phải JSON.".to_owned())]);
    let profile = provider_profile(&mock);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let _workspace_id = open_workspace(&profile, &workspace);
    let (mut client, _) = Client::open(&profile);
    let setting = client.call("setting.get", json!({}));
    let updated = client.call(
        "setting.update",
        json!({
            "expected_revision": setting["setting"]["revision"],
            "memory": {
                "enabled": true,
                "model_ref": { "provider_id": "mock", "model_id": "mock" },
                "idle_after_ms": 60000,
                "upkeep": {
                    "enabled": true,
                    "schedule": "0 3 * * *",
                    "model_ref": { "provider_id": "mock", "model_id": "mock" },
                    "only_when_changed": false,
                    "max_loss_percent": 25,
                },
            },
        }),
    );
    assert_eq!(updated["memory"]["upkeep"]["enabled"], true, "{updated}");
    client.call(
        "memory.update",
        json!({ "scope": "user", "text": "Ghi nhớ để dọn thử" }),
    );

    let no_workspace = client.error("memory.upkeep.run", json!({ "scope": "workspace" }));
    assert_eq!(no_workspace["code"], "invalid_params", "{no_workspace}");

    let mut upkeep_ids = Vec::new();
    let mut jobs = Vec::new();
    for _ in 0..2 {
        let started = client.call("memory.upkeep.run", json!({ "scope": "user" }));
        assert!(started["job_id"].is_string(), "{started}");
        let job = wait_job(&mut client, &started["job_id"]);
        assert_eq!(job["state"], "succeeded", "{job}");
        let report = &job["result"];
        assert_eq!(report["scope"], "user", "{report}");
        assert!(report["upkeep_id"].is_string(), "{report}");
        assert!(report["summary"].is_string(), "{report}");
        let status = report["status"].as_str().unwrap_or_default();
        assert!(
            [
                "applied",
                "no_changes",
                "skipped",
                "invalid_output",
                "failed"
            ]
            .contains(&status),
            "{report}"
        );
        assert!(report["diff"].is_array(), "{report}");
        assert!(report["undone"].is_boolean(), "{report}");
        upkeep_ids.push(report["upkeep_id"].clone());
        jobs.push(job);
    }

    let first = client.call("memory.upkeep.list", json!({ "scope": "user", "limit": 1 }));
    let first_items = first["items"].as_array().expect("items");
    assert_eq!(first_items.len(), 1, "{first}");
    let cursor = first["next_cursor"]
        .as_str()
        .unwrap_or_else(|| panic!("a second page exists: {first}"));
    let second = client.call(
        "memory.upkeep.list",
        json!({ "scope": "user", "limit": 1, "cursor": cursor }),
    );
    let second_items = second["items"].as_array().expect("items");
    assert_eq!(second_items.len(), 1, "{second}");
    let mut ids = vec![
        first_items[0]["upkeep_id"].clone(),
        second_items[0]["upkeep_id"].clone(),
    ];
    ids.sort_by_key(|value| value.as_str().map(str::to_owned));
    upkeep_ids.sort_by_key(|value| value.as_str().map(str::to_owned));
    assert_eq!(ids, upkeep_ids, "{first} / {second}");
    assert!(
        second.get("next_cursor").is_none_or(Value::is_null),
        "{second}"
    );
    let bad_cursor = client.error(
        "memory.upkeep.list",
        json!({ "scope": "user", "cursor": "khong-phai" }),
    );
    assert_eq!(bad_cursor["code"], "invalid_params", "{bad_cursor}");
    let all = client.call("memory.upkeep.list", json!({ "limit": 10 }));
    assert_eq!(all["items"].as_array().map(Vec::len), Some(2), "{all}");

    let listed_jobs = client.call("job.list", json!({}));
    let listed_items = listed_jobs["items"].as_array().expect("job items");
    for job in &jobs {
        let found = listed_items
            .iter()
            .find(|item| item["job_id"] == job["job_id"])
            .unwrap_or_else(|| panic!("job missing from job.list: {listed_jobs}"));
        assert_eq!(found, job, "{listed_jobs}");
    }

    let mut paged_jobs = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut cursor: Option<String> = None;
    loop {
        let params = match &cursor {
            Some(cursor) => json!({ "limit": 1, "cursor": cursor }),
            None => json!({ "limit": 1 }),
        };
        let page = client.call("job.list", params);
        let items = page["items"].as_array().expect("job page items");
        assert_eq!(items.len(), 1, "{page}");
        let job_id = items[0]["job_id"]
            .as_str()
            .expect("paged job_id")
            .to_owned();
        assert!(seen_ids.insert(job_id), "duplicate job in job.list: {page}");
        paged_jobs.push(items[0].clone());
        if let Some(next) = page["next_cursor"].as_str() {
            cursor = Some(next.to_owned());
        } else {
            assert!(page.get("next_cursor").is_none_or(Value::is_null), "{page}");
            break;
        }
    }
    assert!(paged_jobs.len() >= jobs.len(), "{paged_jobs:?}");
    assert_eq!(paged_jobs, *listed_items, "{listed_jobs}");

    let bad_job_cursor = client.error("job.list", json!({ "cursor": "khong-phai" }));
    assert_eq!(bad_job_cursor["code"], "invalid_params", "{bad_job_cursor}");
    client.close();
}
