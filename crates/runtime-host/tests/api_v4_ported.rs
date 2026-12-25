//! Hành vi chuyển từ `v3_rpc.rs` sang API v4 cho các nhóm chưa có tệp
//! `api_v4_*.rs` riêng: kiểm tra mặc định/`not_found`/trường lạ M3a, vòng đời
//! `workspace.write.{grant,revoke}`, dựng chỉ mục chậm, watcher sửa tệp ngoài
//! và phép đo tốc độ `workspace.open` + `file.list`.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::ProfileFixture;
use common::v4::Client;
use serde_json::{Value, json};

#[test]
fn m3a_rpc_methods_return_documented_defaults_and_reject_unknown_fields() {
    let profile = ProfileFixture::new();
    let (mut client, _) = Client::open(&profile);

    // Default list responses + unknown-field rejection.
    let list_cases: &[(&str, Value)] = &[
        ("skill.list", json!({ "workspace_id": "ws-1" })),
        ("mcp.list", json!({})),
        ("hook.list", json!({ "workspace_id": "ws-1" })),
        ("memory.list", json!({ "workspace_id": "ws-1" })),
    ];

    for (method, params) in list_cases {
        let ok = client.call(method, params.clone());
        if *method == "skill.list" {
            // A fresh profile lists only the skills bundled with WindAgent.
            let skills = ok["items"].as_array().expect("skills array");
            assert!(
                skills.iter().all(|s| s["source"] == "bundled"),
                "{method} should list only bundled skills: {ok}"
            );
        } else {
            assert_eq!(
                ok["items"],
                json!([]),
                "{method} should return empty items: {ok}"
            );
        }

        let mut bad_params = params.clone();
        bad_params
            .as_object_mut()
            .expect("object")
            .insert("unexpected_field".to_string(), json!(1));
        let bad = client.error(method, bad_params);
        assert_eq!(
            bad["code"], "invalid_params",
            "{method} must reject unknown fields: {bad}"
        );
    }

    // Unknown id lookups return not_found and reject unknown fields.
    let not_found_cases: &[(&str, Value)] = &[
        ("checkpoint.list", json!({ "workspace_id": "ws-1" })),
        (
            "session.mode.set",
            json!({ "session_id": "ses-1", "mode": "plan" }),
        ),
        (
            "plan.execute",
            json!({
                "session_id": "ses-1",
                "kind": "plan",
                "id": "plan-1",
                "place": "here"
            }),
        ),
        (
            "spec.get",
            json!({ "workspace_id": "ws-1", "spec_id": "spec-1" }),
        ),
        (
            "spec.task.update",
            json!({
                "workspace_id": "ws-1",
                "spec_id": "spec-1",
                "task_id": "T1",
                "status": "done"
            }),
        ),
        (
            "skill.install.confirm",
            json!({ "staging_id": "stg-1", "replace": false }),
        ),
        ("skill.remove", json!({ "name": "s" })),
        (
            "skill.enabled.set",
            json!({ "name": "s", "source": "profile", "enabled": false }),
        ),
        ("mcp.remove", json!({ "server_id": "demo" })),
        ("mcp.login", json!({ "server_id": "demo" })),
        ("mcp.logout", json!({ "server_id": "demo" })),
        ("mcp.restart", json!({ "server_id": "demo" })),
        (
            "hook.approve",
            json!({ "hook_id": "h-1", "approved_hash": "abc" }),
        ),
        (
            "hook.enabled.set",
            json!({ "hook_id": "h-1", "enabled": false }),
        ),
        (
            "memory.update",
            json!({
                "scope": "user",
                "memory_id": "m-1",
                "text": "prefer terse output",
                "expected_revision": 1
            }),
        ),
        (
            "memory.delete",
            json!({ "scope": "user", "memory_id": "m-1" }),
        ),
        ("memory.undo", json!({ "scope": "user", "batch_id": "b-1" })),
        (
            "checkpoint.diff",
            json!({ "workspace_id": "ws-1", "checkpoint_id": "cp-1" }),
        ),
        (
            "checkpoint.restore",
            json!({
                "workspace_id": "ws-1",
                "checkpoint_id": "cp-1",
                "scope": "files"
            }),
        ),
        ("workspace.write.revoke", json!({ "workspace_id": "ws-1" })),
        ("workspace.write.grant", json!({ "workspace_id": "ws-1" })),
    ];

    for (method, params) in not_found_cases {
        let err = client.error(method, params.clone());
        assert_eq!(
            err["code"], "not_found",
            "{method} should return not_found for unknown id: {err}"
        );

        let mut bad_params = params.clone();
        bad_params
            .as_object_mut()
            .expect("object")
            .insert("unexpected_field".to_string(), json!(true));
        let bad = client.error(method, bad_params);
        assert_eq!(
            bad["code"], "invalid_params",
            "{method} must reject unknown fields: {bad}"
        );
    }

    // workspace.list fills write_grant: "granted" in restricted mode (default)
    // and "not_applicable" in job_only mode.
    let ws_dir = tempfile::tempdir().expect("create workspace dir");
    let ws_id = client.open_workspace(ws_dir.path());

    let listed = client.call("workspace.list", json!({}));
    assert_eq!(
        listed["items"][0]["write_grant"], "granted",
        "default sandbox mode is restricted -> granted: {listed}"
    );
    assert_eq!(listed["items"][0]["workspace_id"], ws_id, "{listed}");

    let revoked = client.call("workspace.write.revoke", json!({ "workspace_id": ws_id }));
    assert_eq!(revoked["workspace"]["workspace_id"], ws_id, "{revoked}");
    assert_eq!(revoked["workspace"]["write_grant"], "revoked", "{revoked}");
    assert_eq!(revoked["active_runs"], 0, "{revoked}");

    let listed_revoked = client.call("workspace.list", json!({}));
    assert_eq!(
        listed_revoked["items"][0]["write_grant"], "revoked",
        "revoked workspace must report revoked: {listed_revoked}"
    );

    // Closing a workspace must NOT auto-revoke or auto-grant.
    let closed = client.call("workspace.close", json!({ "workspace_id": ws_id }));
    assert_eq!(closed["is_open"], false, "{closed}");
    assert_eq!(closed["write_grant"], "revoked", "{closed}");
    let listed_after_close = client.call("workspace.list", json!({}));
    assert_eq!(
        listed_after_close["items"][0]["write_grant"], "revoked",
        "closing workspace must preserve revoked write_grant: {listed_after_close}"
    );

    let granted = client.call("workspace.write.grant", json!({ "workspace_id": ws_id }));
    assert_eq!(granted["write_grant"], "granted", "{granted}");
    let listed_granted = client.call("workspace.list", json!({}));
    assert_eq!(
        listed_granted["items"][0]["write_grant"], "granted",
        "workspace.write.grant must restore granted: {listed_granted}"
    );

    let current = client.call("setting.get", json!({}));
    client.call(
        "setting.update",
        json!({
            "expected_revision": current["setting"]["revision"],
            "sandbox": { "mode": "job_only" },
        }),
    );

    let listed_job_only = client.call("workspace.list", json!({}));
    assert_eq!(
        listed_job_only["items"][0]["write_grant"], "not_applicable",
        "job_only sandbox mode -> not_applicable: {listed_job_only}"
    );

    client.close();
}

#[test]
fn workspace_open_returns_before_slow_index_rebuild_while_session_callers_wait() {
    let profile = ProfileFixture::new();
    let ws_dir = tempfile::tempdir().expect("create workspace dir");
    fs::write(ws_dir.path().join("hello.txt"), "hi\n").expect("write hello.txt");
    let auto_model = json!({ "provider_id": "auto", "model_id": "auto" });

    // Seed one persisted session on disk and shut down cleanly.
    let session_id = {
        let (mut client, _) = Client::open(&profile);
        let ws_id = client.open_workspace(ws_dir.path());
        let created = client.call(
            "session.create",
            json!({ "workspace_id": ws_id, "model_ref": auto_model, "title": "Persisted" }),
        );
        let sid = created["session"]["session_id"]
            .as_str()
            .expect("session_id")
            .to_string();
        client.close();
        sid
    };

    // Delete the index database so the relaunched host must run a full index
    // rebuild from the persisted session log (with an injected 1,500 ms delay).
    for name in ["session.db", "session.db-wal", "session.db-shm"] {
        let _ = fs::remove_file(profile.root().join("data-v4").join(name));
    }

    // Relaunch with an injected slow index rebuild (1,500 ms).
    let (mut slow, _) = Client::open_with_env(
        &profile,
        &[("WINDAGENT_TEST_INDEX_DELAY_MS", "1500".to_string())],
    );

    let open_started = Instant::now();
    let ws_id = slow.open_workspace(ws_dir.path());
    let open_elapsed = open_started.elapsed();
    assert!(
        open_elapsed < Duration::from_millis(900),
        "workspace.open waited on slow index: {open_elapsed:?}"
    );

    // file.list also returns without waiting for the index.
    let tree = slow.call(
        "file.list",
        json!({ "workspace_id": ws_id, "path": "", "depth": 1 }),
    );
    assert!(tree["items"].is_array(), "{tree}");
    assert!(
        open_started.elapsed() < Duration::from_millis(1000),
        "file.list waited on slow index: {:?}",
        open_started.elapsed()
    );

    let status = slow.call("system.status", json!({}));
    assert_eq!(
        status["status"]["phase"], "indexing",
        "expected host still indexing right after workspace.open, got: {status}"
    );

    // Callers that must wait on the index still wait until it is ready:
    // 1) ensure_session (via session.get on an unloaded session)
    let loaded = slow.call("session.get", json!({ "session_id": session_id }));
    assert_eq!(loaded["session"]["session_id"], session_id, "{loaded}");
    assert!(
        open_started.elapsed() >= Duration::from_millis(1400),
        "session.get (ensure_session) returned before slow index completed: {:?}",
        open_started.elapsed()
    );

    // 2) session.list
    let list = slow.call("session.list", json!({ "workspace_id": ws_id }));
    assert_eq!(list["items"].as_array().map(Vec::len), Some(1), "{list}");

    // 3) session.delete
    slow.call("session.delete", json!({ "session_id": session_id }));

    let list_after = slow.call("session.list", json!({ "workspace_id": ws_id }));
    assert_eq!(
        list_after["items"].as_array().map(Vec::len),
        Some(0),
        "{list_after}"
    );

    slow.close();
}

#[test]
fn workspace_open_keeps_watcher_running_for_external_edits() {
    let profile = ProfileFixture::new();
    let ws_dir = tempfile::tempdir().expect("create workspace dir");
    fs::write(ws_dir.path().join("watch.txt"), "v1\n").expect("write watch.txt");

    let (mut client, _) = Client::open(&profile);
    let ws_id = client.open_workspace(ws_dir.path());
    let topic = format!("workspace:{ws_id}");
    client.subscribe(&[&topic]);

    // External edits right after open must produce files.changed events with
    // external = true: the watcher started by open must still be running once
    // open returns. Rewrite each round so an edit landing before the watcher
    // attaches is retried; one reported edit within the deadline proves it is alive.
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut found = false;
    let mut round = 0;
    while Instant::now() < deadline && !found {
        round += 1;
        fs::write(ws_dir.path().join("watch.txt"), format!("v{round}\n"))
            .expect("rewrite watch.txt");
        found = client
            .host
            .wait_for(Duration::from_millis(500), |message| {
                message.get("method").and_then(Value::as_str) == Some("event")
                    && message.pointer("/params/topic").and_then(Value::as_str)
                        == Some(topic.as_str())
                    && message.pointer("/params/type").and_then(Value::as_str)
                        == Some("files.changed")
                    && message
                        .pointer("/params/data/external")
                        .and_then(Value::as_bool)
                        == Some(true)
                    && message
                        .pointer("/params/data/source")
                        .and_then(Value::as_str)
                        == Some("user")
                    && message
                        .pointer("/params/data/paths")
                        .and_then(Value::as_array)
                        .is_some_and(|paths| paths.iter().any(|p| p.as_str() == Some("watch.txt")))
            })
            .is_some();
    }
    assert!(
        found,
        "watcher never reported an external edit after workspace.open"
    );

    client.close();
}

/// TASK-G5-011 "workspace ready" measurement: time from `workspace.open` to
/// the first `file.list` answer on a real repository, 5 runs each with a fresh
/// profile (cold) and with a restarted host on an existing profile (warm).
/// Run alone: `cargo test -p windagent-runtime-host --test api_v4_ported
/// workspace_ready_timing -- --ignored --nocapture` (repo from WA_READY_REPO,
/// default this checkout).
#[test]
#[ignore = "performance test; run alone with --ignored"]
fn workspace_ready_timing() {
    let repo = std::env::var("WA_READY_REPO").map_or_else(
        |_| {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("..")
                .canonicalize()
                .expect("repo root")
        },
        PathBuf::from,
    );
    let repo_arg = repo
        .to_string_lossy()
        .trim_start_matches(r#"\\?\"#)
        .to_string();

    let measure = |client: &mut Client| -> f64 {
        let started = Instant::now();
        let opened = client.call("workspace.open", json!({ "path": repo_arg }));
        let ws_id = opened["workspace_id"]
            .as_str()
            .expect("workspace_id")
            .to_string();
        let tree = client.call(
            "file.list",
            json!({ "workspace_id": ws_id, "path": "", "depth": 1 }),
        );
        assert!(tree["items"].is_array(), "{tree}");
        started.elapsed().as_secs_f64() * 1000.0
    };
    let stats = |label: &str, mut runs: Vec<f64>| {
        let raw = runs.clone();
        runs.sort_by(f64::total_cmp);
        eprintln!(
            "workspace ready {label} (5 runs): raw={raw:.1?} min={:.1} ms median={:.1} ms max={:.1} ms",
            runs[0], runs[2], runs[4]
        );
        runs[2]
    };

    let mut cold = Vec::new();
    for _ in 0..5 {
        let profile = ProfileFixture::new();
        let (mut client, _) = Client::open(&profile);
        cold.push(measure(&mut client));
        client.close();
    }

    let warm_profile = ProfileFixture::new();
    {
        let (mut client, _) = Client::open(&warm_profile);
        measure(&mut client);
        client.close();
    }
    let mut warm = Vec::new();
    for _ in 0..5 {
        let (mut client, _) = Client::open(&warm_profile);
        warm.push(measure(&mut client));
        client.close();
    }

    let cold_median = stats("cold profile", cold);
    let warm_median = stats("existing profile", warm);
    assert!(cold_median <= 3500.0 && warm_median <= 3500.0);
}
