#![cfg(windows)]

//! F6 (TASK-G5-007) hooks end-to-end integration tests:
//! - Workspace hook approval + 1-byte script edit invalidation + stale hash
//!   (`conflict`) + per-workspace approval isolation + `hook.enabled.set`
//!   + script preview & warnings in `hook.list`.
//! - `PreToolUse` `block` (exit 2, JSON `decision: "block"`, `onFailure: "block"`)
//!   prevents tool execution; `onFailure: "ignore"` continues; tools blocked by
//!   the mode gate do not trigger hooks.
//! - All seven M3a hook events (`SessionStart`, `UserPromptSubmit`, `PreToolUse`,
//!   `PostToolUse`, `Stop`, `Interrupt`, `SessionEnd`) fire exactly once in a
//!   scripted session.
//! - Timeout kills the entire process tree (zero survivors).
//! - Secrets in hook output are redacted in the event log and audit log.

use crate::common;

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture, WorkspaceFixture, tool};
use serde_json::{Value, json};
use windagent_platform::job::{descendant_pids, is_process_alive};

fn new_session(client: &mut Client, workspace_id: &str, mode: Option<&str>) -> String {
    let mut params = json!({
        "workspace_id": workspace_id,
        "model_ref": { "provider_id": "mock", "model_id": "mock" },
    });
    if let Some(mode) = mode {
        params["mode"] = json!(mode);
    }
    let res = client.call("session.create", params);
    let session_id = res["session"]["session_id"]
        .as_str()
        .expect("session_id")
        .to_string();
    client.subscribe(&[&format!("session:{session_id}")]);
    session_id
}

/// Writes `hooks.profile_hooks` directly to `config/settings.json` before
/// opening the v4 host (API v4 `setting.update` does not expose a `hooks`
/// section).
fn write_profile_hooks(profile: &ProfileFixture, profile_hooks: Value) {
    let config = profile.root().join("config");
    let path = config.join("settings.json");
    let mut settings: Value = match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).expect("settings json"),
        Err(_) => serde_json::to_value(windagent_runtime_host::base::settings::default_settings())
            .expect("default settings json"),
    };
    settings["hooks"] = json!({
        "profile_hooks": profile_hooks,
        "approved": [],
        "disabled": [],
    });
    fs::create_dir_all(&config).expect("config dir");
    fs::write(
        &path,
        serde_json::to_vec_pretty(&settings).expect("encode settings"),
    )
    .expect("write settings.json");
}

fn hook_ran_activities(client: &Client, session_id: &str) -> Vec<Value> {
    client
        .topic_events(&format!("session:{session_id}"))
        .into_iter()
        .filter_map(|event| {
            (event["type"] == "item.added"
                && event["data"]["body"]["type"] == "activity"
                && event["data"]["body"]["kind"] == "hook")
                .then(|| event["data"]["body"].clone())
        })
        .collect()
}

fn session_log_hook_ran(profile: &ProfileFixture, session_id: &str) -> Vec<Value> {
    let file_name = format!("{session_id}.jsonl");
    let log_path = walk_jsonl(&profile.root().join("data-v4").join("sessions"))
        .into_iter()
        .find(|path| path.file_name().and_then(|name| name.to_str()) == Some(file_name.as_str()))
        .unwrap_or_else(|| panic!("session log file not found for {session_id}"));
    let raw = fs::read_to_string(&log_path).expect("read session jsonl");
    raw.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|record| (record["type"] == "hook_ran").then(|| record["payload"].clone()))
        .collect()
}

fn wait_for_file(path: &Path, timeout: Duration) -> String {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(text) = fs::read_to_string(path)
            && !text.trim().is_empty()
        {
            return text;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for file {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn workspace_hook_approval_script_mutation_stale_hash_and_per_workspace_isolation() {
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool("read_file", json!({ "path": "README.md" }))]),
        MockStep::Text("Xong.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);

    let hook_config = r#"{
      "hooks": {
        "PreToolUse": [
          {
            "matcher": "read_file",
            "hooks": [
              {
                "type": "command",
                "command": "scripts/check.cmd",
                "commandWindows": "./scripts/check.cmd",
                "timeout": 15,
                "onFailure": "ignore"
              },
              {
                "type": "command",
                "command": "pwsh -File scripts/missing.ps1 ../outside.ps1",
                "timeout": 15
              }
            ]
          }
        ]
      }
    }"#;
    let script_v1 = "@echo off\r\necho ran_v1>>hook_runs.txt\r\nexit /b 0\r\n";

    let ws_a = WorkspaceFixture::new(&[
        ("README.md", "workspace A\n"),
        (".claude/settings.json", hook_config),
        ("scripts/check.cmd", script_v1),
    ]);
    let ws_b = WorkspaceFixture::new(&[
        ("README.md", "workspace B\n"),
        (".claude/settings.json", hook_config),
        ("scripts/check.cmd", script_v1),
    ]);

    let (mut client, _) = Client::open(&profile);
    client.store_key("mock", "wa-test-key");
    let ws_a_id = client.open_workspace(ws_a.path());
    let ws_b_id = client.open_workspace(ws_b.path());

    // 1. hook.list returns current hash, script contents, and warnings for unresolved/outside tokens.
    let list_a = client.call("hook.list", json!({ "workspace_id": ws_a_id }));
    let hooks_a = list_a["items"].as_array().expect("hooks array");
    assert_eq!(hooks_a.len(), 2, "{list_a}");

    let primary = hooks_a
        .iter()
        .find(|h| h["command"] == "./scripts/check.cmd")
        .expect("primary workspace hook");
    let hook_id = primary["hook_id"].as_str().expect("hook_id").to_string();
    let hash_v1 = primary["hash"].as_str().expect("hash").to_string();
    assert_eq!(primary["source"], "workspace");
    assert_eq!(primary["approved"], false);
    assert!(primary.get("approved_hash").is_none());
    assert_eq!(primary["enabled"], true);
    let scripts = primary["scripts"].as_array().expect("scripts");
    assert_eq!(scripts.len(), 1);
    assert_eq!(scripts[0]["path"], "scripts/check.cmd");
    assert_eq!(scripts[0]["content"], script_v1);

    let warn_hook = hooks_a
        .iter()
        .find(|h| h["command"] == "pwsh -File scripts/missing.ps1 ../outside.ps1")
        .expect("warning hook");
    let warnings = warn_hook["warnings"].as_array().expect("warnings");
    assert!(
        warnings.len() >= 2,
        "expected warnings for unresolved & outside script tokens: {warn_hook}"
    );

    // Same declaration in workspace B has the exact same hook_id and hash.
    let list_b = client.call("hook.list", json!({ "workspace_id": ws_b_id }));
    let hooks_b = list_b["items"].as_array().expect("hooks B");
    let primary_b = hooks_b
        .iter()
        .find(|h| h["hook_id"] == hook_id)
        .expect("same hook_id in ws B");
    assert_eq!(primary_b["hash"], hash_v1);
    assert_eq!(primary_b["approved"], false);

    // 2. Unapproved workspace hook does NOT run and emits SkippedUnapproved.
    let ses_a1 = new_session(&mut client, &ws_a_id, None);
    let t = client.prompt(&ses_a1, "Đọc README.md");
    let done = client.wait_for_turn_end(&ses_a1, &t, Duration::from_secs(30));
    assert_eq!(done["state"], "completed");
    assert!(
        !ws_a.path().join("hook_runs.txt").exists(),
        "unapproved hook must not execute"
    );
    let expected_title = format!("PreToolUse · {hook_id}");
    let ran_a1 = hook_ran_activities(&client, &ses_a1);
    assert!(
        ran_a1
            .iter()
            .any(|e| e["title"] == expected_title && e["ok"] == false),
        "expected skipped_unapproved hook activity: {ran_a1:?}"
    );

    // 3. Approve in workspace A only; workspace B remains unapproved.
    let approve_a = client.call(
        "hook.approve",
        json!({
            "workspace_id": ws_a_id,
            "hook_id": hook_id,
            "approved_hash": hash_v1,
        }),
    );
    assert_eq!(approve_a["hash"], hash_v1);

    let list_b_after = client.call("hook.list", json!({ "workspace_id": ws_b_id }));
    let primary_b_after = list_b_after["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["hook_id"] == hook_id)
        .unwrap();
    assert_eq!(
        primary_b_after["approved"], false,
        "approval in workspace A must not approve workspace B"
    );

    // Approved hook runs in workspace A...
    let ses_a2 = new_session(&mut client, &ws_a_id, None);
    let t = client.prompt(&ses_a2, "Đọc lại README.md");
    let done = client.wait_for_turn_end(&ses_a2, &t, Duration::from_secs(30));
    assert_eq!(done["state"], "completed");
    let runs_a = fs::read_to_string(ws_a.path().join("hook_runs.txt")).expect("hook ran in A");
    assert!(runs_a.contains("ran_v1"), "{runs_a}");
    let ran_a2 = hook_ran_activities(&client, &ses_a2);
    assert!(
        ran_a2
            .iter()
            .any(|e| e["title"] == expected_title && e["ok"] == true),
        "expected ran outcome in A: {ran_a2:?}"
    );

    // ...and still does NOT run in workspace B!
    let ses_b1 = new_session(&mut client, &ws_b_id, None);
    let t = client.prompt(&ses_b1, "Đọc README.md ở B");
    let done = client.wait_for_turn_end(&ses_b1, &t, Duration::from_secs(30));
    assert_eq!(done["state"], "completed");
    assert!(
        !ws_b.path().join("hook_runs.txt").exists(),
        "hook must remain unapproved in workspace B"
    );

    // 4. Disable per hook via hook.enabled.set (approval preserved, hook skipped).
    let disable_res = client.call(
        "hook.enabled.set",
        json!({ "workspace_id": ws_a_id, "hook_id": hook_id, "enabled": false }),
    );
    assert_eq!(disable_res["enabled"], false);
    let list_disabled = client.call("hook.list", json!({ "workspace_id": ws_a_id }));
    let disabled_view = list_disabled["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["hook_id"] == hook_id)
        .unwrap();
    assert_eq!(disabled_view["enabled"], false);
    assert_eq!(
        disabled_view["approved"], true,
        "disabling a hook must not erase approval"
    );
    client.call(
        "hook.enabled.set",
        json!({ "workspace_id": ws_a_id, "hook_id": hook_id, "enabled": true }),
    );

    // 5. Change ONE BYTE of the referenced script -> hook stops running until re-approved.
    let script_v2 = "@echo off\r\necho ran_v2>>hook_runs.txt\r\nexit /b 0\r\n";
    ws_a.write("scripts/check.cmd", script_v2);

    // Approve with stale hash -> conflict, and hook.list exposes the new hash_v2.
    let stale_err = client.error(
        "hook.approve",
        json!({
            "workspace_id": ws_a_id,
            "hook_id": hook_id,
            "approved_hash": hash_v1,
        }),
    );
    assert_eq!(stale_err["code"], "conflict", "{stale_err}");
    let list_changed = client.call("hook.list", json!({ "workspace_id": ws_a_id }));
    let hash_v2 = list_changed["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["hook_id"] == hook_id)
        .and_then(|h| h["hash"].as_str())
        .expect("current hash after edit")
        .to_string();
    assert_ne!(hash_v2, hash_v1);

    // Running before re-approval does NOT execute script_v2.
    let ses_a3 = new_session(&mut client, &ws_a_id, None);
    let t = client.prompt(&ses_a3, "Đọc README.md sau khi sửa script");
    let done = client.wait_for_turn_end(&ses_a3, &t, Duration::from_secs(30));
    assert_eq!(done["state"], "completed");
    let runs_after_edit = fs::read_to_string(ws_a.path().join("hook_runs.txt")).unwrap();
    assert!(
        !runs_after_edit.contains("ran_v2"),
        "changed script must not run before re-approval: {runs_after_edit}"
    );
    let ran_a3 = hook_ran_activities(&client, &ses_a3);
    assert!(
        ran_a3
            .iter()
            .any(|e| e["title"] == expected_title && e["ok"] == false),
        "expected skipped_unapproved after 1-byte script change: {ran_a3:?}"
    );

    // Re-approve with hash_v2 -> runs script_v2!
    client.call(
        "hook.approve",
        json!({
            "workspace_id": ws_a_id,
            "hook_id": hook_id,
            "approved_hash": hash_v2,
        }),
    );
    let ses_a4 = new_session(&mut client, &ws_a_id, None);
    let t = client.prompt(&ses_a4, "Đọc README.md sau khi duyệt lại");
    let done = client.wait_for_turn_end(&ses_a4, &t, Duration::from_secs(30));
    assert_eq!(done["state"], "completed");
    let runs_final = fs::read_to_string(ws_a.path().join("hook_runs.txt")).unwrap();
    assert!(
        runs_final.contains("ran_v2"),
        "re-approved script must run: {runs_final}"
    );

    client.close();

    // Verify exact HookOutcome variants in the persisted session logs.
    assert!(
        session_log_hook_ran(&profile, &ses_a1)
            .iter()
            .any(|e| e["hook_id"] == hook_id && e["outcome"] == "skipped_unapproved")
    );
    assert!(
        session_log_hook_ran(&profile, &ses_a2)
            .iter()
            .any(|e| e["hook_id"] == hook_id && e["outcome"] == "ran")
    );
    assert!(
        session_log_hook_ran(&profile, &ses_a3)
            .iter()
            .any(|e| e["hook_id"] == hook_id && e["outcome"] == "skipped_unapproved")
    );
}

#[test]
fn before_tool_block_ignore_and_mode_gate_precedence() {
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({ "path": "target.txt", "content": "hello\n" }),
        )]),
        MockStep::Text("Hoàn tất.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);

    let run_case = |hooks: Value, mode: Option<&str>, prompt: &str| -> (String, Vec<Value>) {
        write_profile_hooks(&profile, hooks);
        let (mut client, _) = Client::open(&profile);
        client.store_key("mock", "wa-test-key");
        let ws_id = client.open_workspace(workspace.path());
        let ses = new_session(&mut client, &ws_id, mode);
        let turn = client.prompt(&ses, prompt);
        let done = client.wait_for_turn_end(&ses, &turn, Duration::from_secs(30));
        assert_eq!(done["state"], "completed");
        let activities = hook_ran_activities(&client, &ses);
        client.close();
        (ses, activities)
    };

    // Case A: PreToolUse hook with JSON decision:"block" prevents write_file.
    let (ses_block, ran_block) = run_case(
        json!([{
            "event": "PreToolUse",
            "matcher": "write_file",
            "type": "command",
            "command": r#"echo {"decision":"block","reason":"chặn ghi tệp từ hook"}"#,
            "timeout_secs": 15
        }]),
        None,
        "Ghi target.txt",
    );
    assert!(
        !workspace.path().join("target.txt").exists(),
        "PreToolUse block must prevent write_file"
    );
    assert!(
        ran_block.iter().any(|e| {
            e["title"]
                .as_str()
                .is_some_and(|t| t.starts_with("PreToolUse · "))
                && e["ok"] == false
        }),
        "expected blocked hook activity: {ran_block:?}"
    );
    assert!(
        session_log_hook_ran(&profile, &ses_block)
            .iter()
            .any(|e| e["event"] == "PreToolUse" && e["outcome"] == "blocked")
    );

    // Case B: PreToolUse hook with on_failure:"block" failing (exit 1) prevents write_file.
    let (ses_fail_block, ran_fb) = run_case(
        json!([{
            "event": "PreToolUse",
            "matcher": "write_file",
            "type": "command",
            "command": "echo loi hook 1>&2 && exit /b 1",
            "timeout_secs": 15,
            "on_failure": "block"
        }]),
        None,
        "Ghi target.txt với on_failure=block",
    );
    assert!(
        !workspace.path().join("target.txt").exists(),
        "on_failure=block must prevent write_file when hook fails"
    );
    assert!(
        ran_fb.iter().any(|e| {
            e["title"]
                .as_str()
                .is_some_and(|t| t.starts_with("PreToolUse · "))
                && e["ok"] == false
        }),
        "expected error hook activity: {ran_fb:?}"
    );
    assert!(
        session_log_hook_ran(&profile, &ses_fail_block)
            .iter()
            .any(|e| e["event"] == "PreToolUse" && e["outcome"] == "error")
    );

    // Case C: PreToolUse hook in PLAN mode: write_file is blocked by the mode gate
    // BEFORE hooks run, so the PreToolUse hook must NOT be triggered at all.
    let (ses_plan, ran_plan) = run_case(
        json!([{
            "event": "PreToolUse",
            "matcher": "write_file",
            "type": "command",
            "command": "echo triggered>>mode_gate_probe.txt && exit /b 0",
            "timeout_secs": 15
        }]),
        Some("plan"),
        "Thử ghi target.txt trong plan mode",
    );
    assert!(
        !workspace.path().join("target.txt").exists(),
        "mode gate must block write_file in plan mode"
    );
    assert!(
        !workspace.path().join("mode_gate_probe.txt").exists(),
        "tool blocked by mode gate must not trigger PreToolUse hook"
    );
    assert!(
        !ran_plan.iter().any(|e| {
            e["title"]
                .as_str()
                .is_some_and(|t| t.starts_with("PreToolUse · "))
        }),
        "no PreToolUse HookRan should fire when mode gate blocks tool: {ran_plan:?}"
    );
    assert!(
        !session_log_hook_ran(&profile, &ses_plan)
            .iter()
            .any(|e| e["event"] == "PreToolUse")
    );

    // Case D: PreToolUse hook with on_failure:"ignore" failing (exit 1) continues and allows write_file.
    let (ses_ignore, ran_ignore) = run_case(
        json!([{
            "event": "PreToolUse",
            "matcher": "write_file",
            "type": "command",
            "command": "echo ignored error 1>&2 && exit /b 1",
            "timeout_secs": 15,
            "on_failure": "ignore"
        }]),
        None,
        "Ghi target.txt với on_failure=ignore",
    );
    assert!(
        workspace.path().join("target.txt").is_file(),
        "on_failure=ignore must allow write_file to execute"
    );
    assert!(
        ran_ignore.iter().any(|e| {
            e["title"]
                .as_str()
                .is_some_and(|t| t.starts_with("PreToolUse · "))
                && e["ok"] == false
        }),
        "expected error hook activity on ignore: {ran_ignore:?}"
    );
    assert!(
        session_log_hook_ran(&profile, &ses_ignore)
            .iter()
            .any(|e| e["event"] == "PreToolUse" && e["outcome"] == "error")
    );
}

#[test]
fn all_seven_hook_events_fire_exactly_once_in_scripted_session() {
    // Turn 1 (prompt): SessionStart (1), UserPromptSubmit (1), PreToolUse (1),
    //   PostToolUse (1), then step 2 returns provider error -> TurnState::Failed -> Stop (1).
    // Turn 2 (resume from failed turn 1): stalls -> turn.cancel -> Interrupt (1)
    //   (no second SessionStart, no second UserPromptSubmit, no second Stop).
    // Workspace close -> SessionEnd (1).
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool("read_file", json!({ "path": "README.md" }))]),
        MockStep::Error("planned provider error for resume".to_string()),
        MockStep::Stall,
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);

    let workspace = WorkspaceFixture::new(&[("README.md", "seven events\n")]);

    // Register one profile hook per event (all 7 events in DES-G5-109/110).
    let seven = [
        "SessionStart",
        "UserPromptSubmit",
        "PreToolUse",
        "PostToolUse",
        "Stop",
        "Interrupt",
        "SessionEnd",
    ];
    let decls: Vec<Value> = seven
        .iter()
        .map(|ev| {
            json!({
                "event": ev,
                "type": "command",
                "command": format!("echo {ev}>>events_fired.log"),
                "timeout_secs": 3
            })
        })
        .collect();
    write_profile_hooks(&profile, Value::Array(decls));

    let (mut client, _) = Client::open(&profile);
    client.store_key("mock", "wa-test-key");
    let ws_id = client.open_workspace(workspace.path());

    let session_id = new_session(&mut client, &ws_id, None);
    let session_topic = format!("session:{session_id}");
    let turn1_id = client.prompt(&session_id, "Chạy kịch bản đủ bảy sự kiện");
    let done1 = client.wait_for_turn_end(&session_id, &turn1_id, Duration::from_secs(30));
    assert_eq!(done1["state"], "failed", "{done1}");

    // Resume from failed Turn 1; switch mock to Stall so we can cancel cleanly.
    mock.set_steps(vec![MockStep::Stall]);
    let resume_res = client.call(
        "session.resume",
        json!({
            "session_id": session_id,
            "turn_id": turn1_id,
        }),
    );
    let turn2_id = resume_res["turn"]["turn_id"]
        .as_str()
        .expect("turn2_id")
        .to_string();

    // Wait until the stalled stream emits its first chunk before cancelling.
    client.event_where_within(&session_topic, "item.text", Duration::from_secs(15), |_| {
        true
    });
    client.call(
        "turn.cancel",
        json!({ "session_id": session_id, "turn_id": turn2_id }),
    );
    let done2 = client.wait_for_turn_end(&session_id, &turn2_id, Duration::from_secs(30));
    assert_eq!(done2["state"], "cancelled", "{done2}");

    // Closing the workspace closes the session and fires SessionEnd once.
    client.call("workspace.close", json!({ "workspace_id": ws_id }));

    let log_text = wait_for_file(
        &workspace.path().join("events_fired.log"),
        Duration::from_secs(5),
    );
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for line in log_text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        *counts.entry(line.to_string()).or_insert(0) += 1;
    }

    for ev in seven {
        assert_eq!(
            counts.get(ev).copied().unwrap_or(0),
            1,
            "event {ev} must fire exactly once; counts={counts:?}"
        );
    }
    assert_eq!(counts.len(), 7, "unexpected extra events: {counts:?}");

    // Live v4 session topic receives the first 6 hook activities before
    // workspace.close removes the session actor (SessionEnd is verified from
    // the persisted session log below).
    let live_activities = hook_ran_activities(&client, &session_id);
    let mut live_counts: BTreeMap<String, usize> = BTreeMap::new();
    for entry in &live_activities {
        assert_eq!(entry["ok"], true, "{entry}");
        let ev = entry["title"]
            .as_str()
            .and_then(|title| title.split(" · ").next())
            .unwrap_or("")
            .to_string();
        *live_counts.entry(ev).or_insert(0) += 1;
    }
    for ev in &seven[..6] {
        assert_eq!(
            live_counts.get(*ev).copied().unwrap_or(0),
            1,
            "live hook activity for {ev} must appear exactly once; live_counts={live_counts:?}"
        );
    }

    client.close();

    // Also verify all 7 HookRan records were written with outcome=ran.
    let hook_runs = session_log_hook_ran(&profile, &session_id);
    let mut ran_counts: BTreeMap<String, usize> = BTreeMap::new();
    for entry in &hook_runs {
        assert_eq!(entry["outcome"], "ran", "{entry}");
        let ev = entry["event"].as_str().unwrap().to_string();
        *ran_counts.entry(ev).or_insert(0) += 1;
    }
    for ev in seven {
        assert_eq!(
            ran_counts.get(ev).copied().unwrap_or(0),
            1,
            "HookRan for {ev} must appear exactly once; ran_counts={ran_counts:?}"
        );
    }
}

#[test]
fn timeout_kills_process_tree_with_no_survivors() {
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool("read_file", json!({ "path": "README.md" }))]),
        MockStep::Text("Sau timeout.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);

    // Script spawns two child trees (`cmd -> ping -n 60 127.0.0.1`), writes
    // root + child PIDs immediately without slow WMI queries, then sleeps.
    let sleeper_ps1 = r#"
$c1 = Start-Process -FilePath "cmd.exe" -ArgumentList "/d /c ping -n 60 127.0.0.1" -WindowStyle Hidden -PassThru
$c2 = Start-Process -FilePath "cmd.exe" -ArgumentList "/d /c ping -n 60 127.0.0.1" -WindowStyle Hidden -PassThru
@($PID, $c1.Id, $c2.Id) | Set-Content -Path "pids.txt" -Encoding ascii
Start-Sleep -Seconds 60
"#;
    let workspace = WorkspaceFixture::new(&[
        ("README.md", "timeout test\n"),
        ("sleeper.ps1", sleeper_ps1),
    ]);

    write_profile_hooks(
        &profile,
        json!([{
            "event": "PreToolUse",
            "matcher": "read_file",
            "type": "command",
            "command": "powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File sleeper.ps1",
            // Enough time for PowerShell to start on a slow CI runner; the
            // script writes pids.txt right away and then sleeps until killed.
            "timeout_secs": 30,
            "on_failure": "ignore"
        }]),
    );

    let (mut client, _) = Client::open(&profile);
    client.store_key("mock", "wa-test-key");
    let ws_id = client.open_workspace(workspace.path());

    let pid_file = workspace.path().join("pids.txt");
    let observer = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut observed = Vec::new();
        while Instant::now() < deadline {
            if let Ok(text) = fs::read_to_string(&pid_file) {
                let roots: Vec<u32> = text
                    .lines()
                    .filter_map(|line| line.trim().parse::<u32>().ok())
                    .collect();
                if roots.len() >= 3 {
                    observed.extend(roots.iter().copied());
                    // Capture grandchild `ping.exe` PIDs while the tree is still alive.
                    let gc_deadline = Instant::now() + Duration::from_millis(800);
                    while Instant::now() < gc_deadline {
                        for &pid in &roots {
                            if let Ok(desc) = descendant_pids(pid) {
                                for d in desc {
                                    if !observed.contains(&d) {
                                        observed.push(d);
                                    }
                                }
                            }
                        }
                        if observed.len() > roots.len() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        observed
    });

    let session_id = new_session(&mut client, &ws_id, None);
    let turn_id = client.prompt(&session_id, "Kích hoạt hook timeout");
    let done = client.wait_for_turn_end(&session_id, &turn_id, Duration::from_secs(60));
    assert_eq!(done["state"], "completed");

    let ran = hook_ran_activities(&client, &session_id);
    assert!(
        ran.iter().any(|e| {
            e["title"]
                .as_str()
                .is_some_and(|t| t.starts_with("PreToolUse · "))
                && e["ok"] == false
        }),
        "expected timeout hook activity: {ran:?}"
    );

    let pids = observer.join().expect("pid observer thread");
    assert!(
        pids.len() >= 3,
        "expected root + child (+ grandchild) PIDs recorded, got: {pids:?}"
    );

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let survivors: Vec<u32> = pids
            .iter()
            .copied()
            .filter(|&pid| is_process_alive(pid))
            .collect();
        if survivors.is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "hook timeout left surviving process(es): {survivors:?} (all={pids:?})"
        );
        std::thread::sleep(Duration::from_millis(25));
    }

    client.close();
    assert!(
        session_log_hook_ran(&profile, &session_id)
            .iter()
            .any(|e| e["event"] == "PreToolUse" && e["outcome"] == "timeout"),
        "expected timeout HookRan in session log"
    );
}

#[test]
fn secrets_in_hook_output_are_redacted_in_event_log_and_audit() {
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool("read_file", json!({ "path": "README.md" }))]),
        MockStep::Text("Xong.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);

    let registered_secret = "wa-registered-hook-secret-987654321";
    let openai_like = "sk-live-secret9876543210abcd";
    let bearer_token = "super_secret_bearer_token_42";

    let workspace = WorkspaceFixture::new(&[("README.md", "redact test\n")]);

    // Hook exits 2 with secrets in stderr -> recorded in HookRan.summary, tool result, and audit.
    write_profile_hooks(
        &profile,
        json!([{
            "event": "PreToolUse",
            "matcher": "read_file",
            "type": "command",
            "command": format!(
                "echo leaked {registered_secret} and {openai_like} and Bearer {bearer_token} 1>&2 && exit /b 2"
            ),
            "timeout_secs": 15
        }]),
    );

    let (mut client, _) = Client::open(&profile);
    client.store_key("mock", registered_secret);
    let ws_id = client.open_workspace(workspace.path());

    let session_id = new_session(&mut client, &ws_id, None);
    let turn_id = client.prompt(&session_id, "Đọc README.md");
    let done = client.wait_for_turn_end(&session_id, &turn_id, Duration::from_secs(30));
    assert_eq!(done["state"], "completed");

    // Check HookRan summary in live v4 activity events.
    let ran = hook_ran_activities(&client, &session_id);
    let blocked = ran
        .iter()
        .find(|e| {
            e["title"]
                .as_str()
                .is_some_and(|t| t.starts_with("PreToolUse · "))
                && e["ok"] == false
        })
        .expect("blocked HookRan activity");
    let summary = blocked["detail"].as_str().expect("summary detail");
    assert!(summary.contains("[REDACTED]"), "summary={summary}");
    for secret in [registered_secret, openai_like, bearer_token] {
        assert!(
            !summary.contains(secret),
            "secret leaked in summary: {summary}"
        );
    }

    // Shutdown cleanly so session log and audit log are flushed to disk.
    client.close();

    // Check raw session JSONL event log on disk.
    let mut found_session_log = false;
    for entry in walk_jsonl(&profile.root().join("data-v4").join("sessions")) {
        let content = fs::read_to_string(&entry).expect("read session jsonl");
        if content.contains(&session_id) {
            found_session_log = true;
            assert!(content.contains("hook_ran"), "session log missing hook_ran");
            assert!(
                content.contains("[REDACTED]"),
                "session log missing [REDACTED]"
            );
            for secret in [registered_secret, openai_like, bearer_token] {
                assert!(
                    !content.contains(secret),
                    "secret '{secret}' leaked into session event log {}",
                    entry.display()
                );
            }
        }
    }
    assert!(found_session_log, "session jsonl log file not found");

    // Check audit JSONL log on disk.
    let audit_files = walk_jsonl(&profile.root().join("data-v4").join("audit"));
    assert!(!audit_files.is_empty(), "audit log must exist");
    let mut saw_hook_audit = false;
    for entry in audit_files {
        let content = fs::read_to_string(&entry).expect("read audit jsonl");
        if content.contains("\"kind\":\"hook\"") {
            saw_hook_audit = true;
        }
        for secret in [registered_secret, openai_like, bearer_token] {
            assert!(
                !content.contains(secret),
                "secret '{secret}' leaked into audit log {}",
                entry.display()
            );
        }
    }
    assert!(
        saw_hook_audit,
        "expected at least one kind=hook audit record"
    );
}

#[test]
fn stdin_payload_post_tool_additional_context_and_user_prompt_block() {
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool("read_file", json!({ "path": "README.md" }))]),
        MockStep::Text("Hoàn tất.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);

    let capture_ps1 = r#"
$raw = [Console]::In.ReadToEnd()
Set-Content -Path "pre_stdin.json" -Value $raw -Encoding utf8
Write-Output '{}'
"#;
    let workspace = WorkspaceFixture::new(&[
        ("README.md", "payload test\n"),
        ("capture.ps1", capture_ps1),
    ]);

    write_profile_hooks(
        &profile,
        json!([
            {
                "event": "PreToolUse",
                "matcher": "read_file",
                "type": "command",
                "command": "capture.ps1",
                "timeout_secs": 15
            },
            {
                "event": "PostToolUse",
                "matcher": "read_file",
                "type": "command",
                "command": r#"echo {"additionalContext":"post-hook-extra-context"}"#,
                "timeout_secs": 15
            }
        ]),
    );

    let (mut client, _) = Client::open(&profile);
    client.store_key("mock", "wa-test-key");
    let ws_id = client.open_workspace(workspace.path());

    let session_id = new_session(&mut client, &ws_id, None);
    let turn_id = client.prompt(&session_id, "Đọc README.md");
    let done = client.wait_for_turn_end(&session_id, &turn_id, Duration::from_secs(30));
    assert_eq!(done["state"], "completed");

    // Verify PreToolUse stdin JSON payload fields (DES-G5-110).
    let stdin_raw = fs::read_to_string(workspace.path().join("pre_stdin.json"))
        .expect("pre_stdin.json written");
    let stdin_json: Value =
        serde_json::from_str(stdin_raw.trim_start_matches('\u{feff}')).expect("valid stdin json");
    assert_eq!(stdin_json["session_id"], session_id);
    assert_eq!(stdin_json["turn_id"], turn_id);
    assert_eq!(stdin_json["hook_event_name"], "PreToolUse");
    assert_eq!(stdin_json["tool_name"], "read_file");
    assert_eq!(stdin_json["tool_input"]["path"], "README.md");
    assert!(
        stdin_json["tool_use_id"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    assert!(stdin_json["cwd"].as_str().is_some_and(|s| !s.is_empty()));

    // Verify PostToolUse additionalContext reached the model on step 2.
    let requests = mock.requests();
    assert_eq!(requests.len(), 2, "expected 2 model requests");
    let second_req_text = requests[1].to_string();
    assert!(
        second_req_text.contains("post-hook-extra-context"),
        "PostToolUse additionalContext missing from model request: {second_req_text}"
    );
    client.close();

    // Verify UserPromptSubmit block stops turn BEFORE calling the model.
    write_profile_hooks(
        &profile,
        json!([{
            "event": "UserPromptSubmit",
            "type": "command",
            "command": r#"echo {"decision":"block","reason":"chặn prompt nhạy cảm"}"#,
            "timeout_secs": 15
        }]),
    );
    let (mut client, _) = Client::open(&profile);
    client.store_key("mock", "wa-test-key");
    let ws_id = client.open_workspace(workspace.path());

    let req_count_before = mock.requests().len();
    let ses2 = new_session(&mut client, &ws_id, None);
    let turn2 = client.prompt(&ses2, "Prompt bị chặn");
    let done2 = client.wait_for_turn_end(&ses2, &turn2, Duration::from_secs(30));
    assert_eq!(done2["state"], "failed");
    assert_eq!(
        mock.requests().len(),
        req_count_before,
        "blocked UserPromptSubmit must prevent model call"
    );
    let ran2 = hook_ran_activities(&client, &ses2);
    assert!(
        ran2.iter().any(|e| {
            e["title"]
                .as_str()
                .is_some_and(|t| t.starts_with("UserPromptSubmit · "))
                && e["ok"] == false
        }),
        "expected blocked UserPromptSubmit activity: {ran2:?}"
    );
    client.close();
    assert!(
        session_log_hook_ran(&profile, &ses2)
            .iter()
            .any(|e| e["event"] == "UserPromptSubmit" && e["outcome"] == "blocked"),
        "expected blocked UserPromptSubmit HookRan in session log"
    );
}

#[test]
fn oversized_referenced_script_warns_blocks_approval_and_never_runs() {
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool("read_file", json!({ "path": "README.md" }))]),
        MockStep::Text("Xong.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);

    let mut big = String::from("@echo off\r\necho ran_big>>hook_runs.txt\r\n");
    while big.len() <= 1024 * 1024 {
        big.push_str("rem padding padding padding\r\n");
    }
    let hook_config = r#"{
      "hooks": { "PreToolUse": [ { "matcher": "read_file", "hooks": [ {
        "type": "command", "command": "./scripts/big.cmd", "timeout": 15
      } ] } ] }
    }"#;
    let workspace = WorkspaceFixture::new(&[
        ("README.md", "big script\n"),
        (".claude/settings.json", hook_config),
        ("scripts/big.cmd", &big),
    ]);

    let (mut client, _) = Client::open(&profile);
    client.store_key("mock", "wa-test-key");
    let ws_id = client.open_workspace(workspace.path());

    let list = client.call("hook.list", json!({ "workspace_id": ws_id }));
    let hook = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["command"] == "./scripts/big.cmd")
        .expect("oversized hook in list")
        .clone();
    let warnings = hook["warnings"].as_array().expect("warnings");
    assert!(
        warnings
            .iter()
            .any(|w| w.as_str().is_some_and(|s| s.contains("lớn hơn 1 MiB"))),
        "expected oversized warning: {hook}"
    );
    assert_eq!(hook["approved"], false);
    let hash = hook["hash"].as_str().expect("hash").to_string();

    let approve = client.error(
        "hook.approve",
        json!({ "workspace_id": ws_id, "hook_id": hook["hook_id"], "approved_hash": hash }),
    );
    assert_eq!(approve["code"], "invalid_params", "{approve}");
    assert!(
        approve["message"]
            .as_str()
            .is_some_and(|m| m.contains("lớn hơn 1 MiB")),
        "oversized approval must explain why: {approve}"
    );

    let list_after = client.call("hook.list", json!({ "workspace_id": ws_id }));
    let after = list_after["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["hook_id"] == hook["hook_id"])
        .unwrap();
    assert_eq!(
        after["approved"], false,
        "oversized approval must not be stored"
    );
    assert!(after.get("approved_hash").is_none());

    let session_id = new_session(&mut client, &ws_id, None);
    let turn = client.prompt(&session_id, "Đọc README.md");
    let done = client.wait_for_turn_end(&session_id, &turn, Duration::from_secs(30));
    assert_eq!(done["state"], "completed");
    assert!(
        !workspace.path().join("hook_runs.txt").exists(),
        "oversized hook must never run"
    );
    client.close();
}

#[test]
fn pathext_extensionless_command_is_hashed_and_edit_invalidates_approval() {
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool("read_file", json!({ "path": "README.md" }))]),
        MockStep::Text("Xong.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);

    let hook_config = r#"{
      "hooks": { "PreToolUse": [ { "matcher": "read_file", "hooks": [ {
        "type": "command", "command": "check", "timeout": 15
      } ] } ] }
    }"#;
    let check_v1 = "@echo off\r\necho ran_v1>>hook_runs.txt\r\nexit /b 0\r\n";
    let workspace = WorkspaceFixture::new(&[
        ("README.md", "pathext\n"),
        (".claude/settings.json", hook_config),
        ("check.cmd", check_v1),
    ]);

    let (mut client, _) = Client::open(&profile);
    client.store_key("mock", "wa-test-key");
    let ws_id = client.open_workspace(workspace.path());

    let list = client.call("hook.list", json!({ "workspace_id": ws_id }));
    let hook = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["command"] == "check")
        .expect("pathext hook in list")
        .clone();
    let script_paths: Vec<&str> = hook["scripts"]
        .as_array()
        .expect("scripts")
        .iter()
        .filter_map(|s| s["path"].as_str())
        .collect();
    assert_eq!(script_paths, vec!["check.cmd"], "{hook}");
    assert_eq!(hook["approved"], false);
    let hash_v1 = hook["hash"].as_str().expect("hash").to_string();

    client.call(
        "hook.approve",
        json!({ "workspace_id": ws_id, "hook_id": hook["hook_id"], "approved_hash": hash_v1 }),
    );

    let session_id = new_session(&mut client, &ws_id, None);
    let turn = client.prompt(&session_id, "Đọc README.md");
    let done = client.wait_for_turn_end(&session_id, &turn, Duration::from_secs(30));
    assert_eq!(done["state"], "completed");
    let runs = fs::read_to_string(workspace.path().join("hook_runs.txt"))
        .expect("pathext hook ran check.cmd");
    assert!(runs.contains("ran_v1"), "{runs}");

    // Editing the PATHEXT-resolved script invalidates the approval.
    workspace.write(
        "check.cmd",
        "@echo off\r\necho ran_v2>>hook_runs.txt\r\nexit /b 0\r\n",
    );
    let list2 = client.call("hook.list", json!({ "workspace_id": ws_id }));
    let hook2 = list2["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["hook_id"] == hook["hook_id"])
        .unwrap();
    assert_eq!(hook2["approved"], false, "{hook2}");
    assert_ne!(hook2["hash"], hash_v1);
    client.close();
}

#[test]
fn settings_junction_outside_workspace_yields_no_hooks_and_warning() {
    use std::os::windows::process::CommandExt as _;

    let mock = MockProvider::start(vec![MockStep::Text("ok".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);

    let workspace = WorkspaceFixture::new(&[("README.md", "escape\n")]);
    let outside = tempfile::tempdir().expect("outside tempdir");
    let outside_claude = outside.path().join(".claude");
    fs::create_dir_all(&outside_claude).unwrap();
    fs::write(
        outside_claude.join("settings.json"),
        r#"{"hooks":{"PreToolUse":[{"hooks":[{"type":"command","command":"echo must-not-load"}]}]}}"#,
    )
    .unwrap();

    // Skip when a junction cannot be created (no permission in this environment).
    let link = workspace.path().join(".claude");
    let created = std::process::Command::new("cmd")
        .creation_flags(0x08000000) // CREATE_NO_WINDOW
        .args(["/c", "mklink", "/J"])
        .arg(&link)
        .arg(&outside_claude)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false);
    if !created {
        return;
    }

    let (mut client, _) = Client::open(&profile);
    client.store_key("mock", "wa-test-key");
    let ws_id = client.open_workspace(workspace.path());

    let list = client.call("hook.list", json!({ "workspace_id": ws_id }));
    let hooks = list["items"].as_array().expect("hooks");
    assert!(
        hooks.iter().all(|h| h["source"] != "workspace"),
        "escaped settings must yield no workspace hooks: {list}"
    );
    let warnings = list["warnings"].as_array().expect("warnings");
    assert!(
        warnings.iter().any(|w| {
            w.as_str()
                .is_some_and(|s| s.contains(".claude/settings.json trỏ ra ngoài workspace, bỏ qua"))
        }),
        "expected containment warning: {list}"
    );
    client.close();
}

#[test]
fn continue_false_on_first_sequential_tool_prevents_second_tool() {
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![
            tool(
                "write_file",
                json!({ "path": "first.txt", "content": "one\n" }),
            ),
            tool(
                "write_file",
                json!({ "path": "second.txt", "content": "two\n" }),
            ),
        ]),
        MockStep::Text("Xong.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);

    let stop_ps1 = r#"
$raw = [Console]::In.ReadToEnd()
$n = 0
if (Test-Path "hook_calls.txt") { $n = [int](Get-Content "hook_calls.txt" -Raw) }
$n += 1
Set-Content -Path "hook_calls.txt" -Value $n -Encoding ascii
if ($n -eq 1) { Write-Output '{"continue":false,"stopReason":"stop after first"}' } else { Write-Output '{}' }
"#;
    let workspace = WorkspaceFixture::new(&[
        ("README.md", "continue false\n"),
        ("stop_after_first.ps1", stop_ps1),
    ]);

    write_profile_hooks(
        &profile,
        json!([{
            "event": "PreToolUse",
            "matcher": "write_file",
            "type": "command",
            "command": "powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File stop_after_first.ps1",
            // Enough time for PowerShell to start on a slow CI runner.
            "timeout_secs": 45
        }]),
    );

    let (mut client, _) = Client::open(&profile);
    client.store_key("mock", "wa-test-key");
    let ws_id = client.open_workspace(workspace.path());

    let session_id = new_session(&mut client, &ws_id, None);
    let turn = client.prompt(&session_id, "Ghi hai tệp");
    let done = client.wait_for_turn_end(&session_id, &turn, Duration::from_secs(120));
    assert_eq!(done["state"], "completed", "{done}");

    let calls =
        fs::read_to_string(workspace.path().join("hook_calls.txt")).expect("hook call counter");
    assert_eq!(
        calls.trim(),
        "1",
        "second tool must not reach the hook either"
    );
    assert!(!workspace.path().join("first.txt").exists());
    assert!(
        !workspace.path().join("second.txt").exists(),
        "continue:false on the first call must stop the batch"
    );
    assert_eq!(
        mock.requests().len(),
        1,
        "hook-stopped turn must not call the model again"
    );
    client.close();
}

fn walk_jsonl(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(walk_jsonl(&path));
        } else if path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            out.push(path);
        }
    }
    out
}
