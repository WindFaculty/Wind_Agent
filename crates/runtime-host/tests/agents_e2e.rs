mod common;

use std::path::Path;
use std::time::Duration;

use common::*;
use serde_json::{Value, json};

fn isolation_shared() -> Value {
    json!("shared")
}

fn spawn_call(agent: &str, task: &str, model: &str, isolation: Value) -> Value {
    json!({
        "agent": agent,
        "task": task,
        "model_ref": format!("{model}/{model}"),
        "isolation": isolation,
    })
}

fn update_of(frame: &Value) -> &Value {
    &frame["params"]["update"]
}

fn subagent_finished(host: &mut HostProcess, parent: &str, timeout: Duration) -> Value {
    let frame = host
        .wait_for_session_update(parent, timeout, |update| {
            update["type"] == "subagent_finished"
        })
        .expect("subagent_finished");
    update_of(&frame).clone()
}

fn allow_permission(host: &mut HostProcess, frame: &Value) {
    let request = update_of(frame);
    let response = host.request(
        "permission/respond",
        json!({
            "request_id": request["request_id"],
            "approval_token": request["approval_token"],
            "decision": "allow_once",
        }),
    );
    assert!(
        response.get("error").is_none(),
        "permission/respond failed: {response}"
    );
}

fn set_credential(host: &mut HostProcess, provider: &str) {
    let response = host.request(
        "debug/set_test_credential",
        json!({ "provider_id": provider, "value": "mock-key" }),
    );
    assert!(
        response.get("error").is_none(),
        "set_test_credential failed: {response}"
    );
}

fn write_script(directory: &Path, name: &str, body: &str) -> std::path::PathBuf {
    std::fs::create_dir_all(directory).expect("script dir");
    let path = directory.join(name);
    std::fs::write(&path, body.replace('\n', "\r\n")).expect("script");
    path
}

fn fake_codex(directory: &Path, version: &str, output_file: &str, content: &str) {
    let body = format!(
        r#"@echo off
if "%~1"=="--version" (
  echo codex-cli {version}
  exit /b 0
)
if "%~1"=="exec" if "%~2"=="--help" (
  echo --json --sandbox workspace-write -C
  exit /b 0
)
set WINDAGENT_TEST_CREDENTIALS> env.txt
set OPENAI_API_KEY>> env.txt
set WINDAGENT_TEST_SECRET>> env.txt
echo {{"type":"item.completed","item":{{"id":"m2","type":"agent_message","text":"da sua {output_file}"}}}}
echo changed> a.txt
echo {content}> {output_file}
exit /b 0
"#
    );
    write_script(directory, "codex.cmd", &body);
}

fn git_repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("repo temp");
    let root = dir.path();
    std::fs::write(root.join("README.md"), "hello\n").expect("readme");
    let run = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .status()
            .expect("git");
        assert!(status.success(), "git {:?} failed", args);
    };
    run(&["init", "--quiet"]);
    run(&["add", "."]);
    run(&["commit", "--quiet", "-m", "init"]);
    dir
}

fn set_check_command(host: &mut HostProcess, command: Option<&str>) {
    let current = host.request("settings/get", json!({}));
    let mut settings = current["result"]["settings"].clone();
    settings["worktree_check_command"] = json!(command);
    let response = host.request("settings/update", json!({ "settings": settings }));
    assert!(
        response.get("error").is_none(),
        "settings/update: {response}"
    );
}

#[test]
fn internal_child_edits_become_a_subagent_changeset() {
    let parent_provider = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "spawn_agent",
            spawn_call("internal", "sửa tệp", "mock-2", isolation_shared()),
        )]),
        MockStep::Text("xong".to_string()),
    ]);
    let child_provider = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({"path": "child.txt", "content": "từ agent con\n"}),
        )]),
        MockStep::Text("đã ghi".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-1".to_string(), parent_provider.port),
        ("mock-2".to_string(), child_provider.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("a.txt", "a\n")]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    set_credential(&mut host, "mock-1");
    set_credential(&mut host, "mock-2");
    let workspace_id = host.open_workspace(workspace.path());
    let session = host.new_session(&workspace_id, "mock-1");
    let turn = host.prompt(&session, "nhờ agent con sửa");
    let started = host
        .wait_for_session_update(&session, Duration::from_secs(20), |update| {
            update["type"] == "subagent_started"
        })
        .expect("subagent_started");
    let child_id = update_of(&started)["child_session_id"]
        .as_str()
        .expect("child id")
        .to_string();
    let finish = subagent_finished(&mut host, &session, Duration::from_secs(20));
    assert_eq!(finish["child_session_id"].as_str(), Some(child_id.as_str()));
    host.wait_for_turn_completed(&session, Duration::from_secs(20));
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("child.txt")).expect("child file"),
        "từ agent con\n"
    );
    let child_updates = host.session_updates(&child_id);
    assert!(child_updates.iter().any(|params| {
        params["update"]["type"] == "changeset_applied" && params["update"]["source"] == "subagent"
    }));
    assert!(child_updates.iter().any(|params| {
        params["update"]["type"] == "agent_message_chunk"
            && params["update"]["text"].as_str() == Some("đã ghi")
    }));
    let parent_requests = parent_provider.requests();
    assert!(
        parent_requests.len() >= 2,
        "parent model should see the child's final message"
    );
    let last = request_text(parent_requests.last().expect("request"));
    assert!(last.contains("đã ghi"), "{last}");
    let _ = turn;
}

#[test]
fn cancelling_the_parent_cancels_the_child_turn() {
    let parent_provider = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "spawn_agent",
            spawn_call("internal", "chạy mãi", "mock-2", isolation_shared()),
        )]),
        MockStep::Text("xong".to_string()),
    ]);
    let child_provider = MockProvider::start(vec![MockStep::Stall]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-1".to_string(), parent_provider.port),
        ("mock-2".to_string(), child_provider.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("a.txt", "a\n")]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    set_credential(&mut host, "mock-1");
    set_credential(&mut host, "mock-2");
    let workspace_id = host.open_workspace(workspace.path());
    let session = host.new_session(&workspace_id, "mock-1");
    let turn = host.prompt(&session, "chạy agent con");
    let started = host
        .wait_for_session_update(&session, Duration::from_secs(10), |update| {
            update["type"] == "subagent_started"
        })
        .expect("subagent_started");
    let child_id = update_of(&started)["child_session_id"]
        .as_str()
        .expect("child id")
        .to_string();
    let response = host.request(
        "session/cancel",
        json!({ "session_id": session, "turn_id": turn }),
    );
    assert!(response.get("error").is_none(), "{response}");
    let child_completed = host.wait_for_turn_completed(&child_id, Duration::from_secs(10));
    assert_eq!(child_completed["params"]["update"]["state"], "cancelled");
    let parent_completed = host.wait_for_turn_completed(&session, Duration::from_secs(10));
    assert_eq!(parent_completed["params"]["update"]["state"], "cancelled");
    let finished = subagent_finished(&mut host, &session, Duration::from_secs(10));
    assert_eq!(finished["status"], "cancelled");
}

#[test]
fn three_subagents_of_one_step_start_in_parallel() {
    let parent_provider = MockProvider::start(vec![
        MockStep::ToolCalls(vec![
            tool(
                "spawn_agent",
                spawn_call("internal", "việc 1", "mock-2", isolation_shared()),
            ),
            tool(
                "spawn_agent",
                spawn_call("internal", "việc 2", "mock-2", isolation_shared()),
            ),
            tool(
                "spawn_agent",
                spawn_call("internal", "việc 3", "mock-2", isolation_shared()),
            ),
        ]),
        MockStep::Text("xong".to_string()),
    ]);
    let child_provider = MockProvider::start(vec![MockStep::Text("ok".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-1".to_string(), parent_provider.port),
        ("mock-2".to_string(), child_provider.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("a.txt", "a\n")]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    set_credential(&mut host, "mock-1");
    set_credential(&mut host, "mock-2");
    let workspace_id = host.open_workspace(workspace.path());
    let session = host.new_session(&workspace_id, "mock-1");
    host.prompt(&session, "chạy ba agent con");
    let mut children = Vec::new();
    for _ in 0..3 {
        let started = host
            .wait_for_session_update(&session, Duration::from_secs(20), |update| {
                update["type"] == "subagent_started"
            })
            .expect("subagent_started");
        children.push(
            update_of(&started)["child_session_id"]
                .as_str()
                .expect("child")
                .to_string(),
        );
    }
    host.wait_for_turn_completed(&session, Duration::from_secs(20));
    let finished: Vec<Value> = host
        .session_updates(&session)
        .into_iter()
        .filter(|params| params["update"]["type"] == "subagent_finished")
        .collect();
    assert_eq!(finished.len(), 3);
    for child in children {
        assert!(finished.iter().any(|params| {
            params["update"]["child_session_id"].as_str() == Some(child.as_str())
        }));
    }
}

#[test]
fn external_agent_asks_once_per_session_and_captures_changes() {
    let scripts = tempfile::tempdir().expect("scripts");
    fake_codex(scripts.path(), "0.48.2", "codex.txt", "codex");
    let parent_provider = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "spawn_agent",
            spawn_call("codex", "sửa", "mock-1", isolation_shared()),
        )]),
        MockStep::Text("xong 1".to_string()),
        MockStep::ToolCalls(vec![tool(
            "spawn_agent",
            spawn_call("codex", "sửa lần nữa", "mock-1", isolation_shared()),
        )]),
        MockStep::Text("xong 2".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock-1".to_string(), parent_provider.port)]);
    let workspace = WorkspaceFixture::new(&[("a.txt", "a\n")]);
    let path = scripts.path().to_string_lossy().into_owned();
    let mut host = HostProcess::spawn_with_env(
        &profile,
        true,
        &[
            ("PATH", path),
            ("OPENAI_API_KEY", "canary-openai".to_string()),
            ("WINDAGENT_TEST_SECRET", "canary-windagent".to_string()),
        ],
    );
    host.initialize();
    set_credential(&mut host, "mock-1");
    set_credential(&mut host, "mock-2");
    let workspace_id = host.open_workspace(workspace.path());
    let session = host.new_session(&workspace_id, "mock-1");

    host.prompt(&session, "chạy codex");
    let permission = host
        .wait_for_session_update(&session, Duration::from_secs(20), |update| {
            update["type"] == "permission_requested"
        })
        .expect("first-use permission");
    assert_eq!(update_of(&permission)["category"], "external_agent");
    allow_permission(&mut host, &permission);
    host.wait_for_turn_completed(&session, Duration::from_secs(30));
    assert!(
        workspace.path().join("codex.txt").is_file(),
        "external agent edit missing"
    );
    let child = host
        .session_updates(&session)
        .into_iter()
        .find(|params| params["update"]["type"] == "subagent_finished")
        .and_then(|params| {
            params["update"]["child_session_id"]
                .as_str()
                .map(str::to_string)
        })
        .expect("child id");
    let child_updates = host.session_updates(&child);
    let applied = child_updates
        .iter()
        .find(|params| {
            params["update"]["type"] == "changeset_applied"
                && params["update"]["source"] == "external_agent"
        })
        .expect("external changeset_applied");
    assert!(
        applied["update"]["files"]
            .as_array()
            .is_some_and(|files| { files.iter().any(|file| file["path"] == "a.txt") })
    );
    let env_dump = std::fs::read_to_string(workspace.path().join("env.txt")).expect("env dump");
    assert!(!env_dump.contains("canary-openai"), "{env_dump}");
    assert!(!env_dump.contains("canary-windagent"), "{env_dump}");
    assert!(
        !env_dump
            .to_lowercase()
            .contains("windagent_test_credentials"),
        "{env_dump}"
    );

    host.prompt(&session, "chạy codex lần hai");
    host.wait_for_turn_completed(&session, Duration::from_secs(30));
    let asks = host
        .session_updates(&session)
        .into_iter()
        .filter(|params| {
            params["update"]["type"] == "permission_requested"
                && params["update"]["category"] == "external_agent"
        })
        .count();
    assert_eq!(asks, 1, "first use must ask exactly once per session");
}

#[test]
fn unknown_external_agent_major_is_refused_without_running() {
    let scripts = tempfile::tempdir().expect("scripts");
    fake_codex(scripts.path(), "9.1.0", "refused.txt", "no");
    let parent_provider = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "spawn_agent",
            spawn_call("codex", "sửa", "mock-1", isolation_shared()),
        )]),
        MockStep::Text("xong".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock-1".to_string(), parent_provider.port)]);
    let workspace = WorkspaceFixture::new(&[("a.txt", "a\n")]);
    let path = scripts.path().to_string_lossy().into_owned();
    let mut host = HostProcess::spawn_with_env(&profile, true, &[("PATH", path)]);
    host.initialize();
    set_credential(&mut host, "mock-1");
    set_credential(&mut host, "mock-2");
    let workspace_id = host.open_workspace(workspace.path());
    let session = host.new_session(&workspace_id, "mock-1");
    host.prompt(&session, "chạy codex");
    let permission = host
        .wait_for_session_update(&session, Duration::from_secs(20), |update| {
            update["type"] == "permission_requested"
        })
        .expect("permission");
    allow_permission(&mut host, &permission);
    host.wait_for_turn_completed(&session, Duration::from_secs(30));
    assert!(!workspace.path().join("refused.txt").exists());
    let last = request_text(parent_provider.requests().last().expect("request"));
    assert!(last.contains("chưa được hỗ trợ"), "{last}");
}

#[test]
fn worktree_child_merges_and_cleans_up() {
    let repo = git_repo();
    let parent_provider = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "spawn_agent",
            spawn_call(
                "internal",
                "sửa trong worktree",
                "mock-2",
                json!("worktree"),
            ),
        )]),
        MockStep::Text("xong".to_string()),
    ]);
    let child_provider = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({"path": "wt.txt", "content": "merged\n"}),
        )]),
        MockStep::Text("đã ghi".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-1".to_string(), parent_provider.port),
        ("mock-2".to_string(), child_provider.port),
    ]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    set_credential(&mut host, "mock-1");
    set_credential(&mut host, "mock-2");
    let workspace_id = host.open_workspace(repo.path());
    let session = host.new_session(&workspace_id, "mock-1");
    set_check_command(&mut host, Some("exit 0"));
    host.prompt(&session, "dùng worktree");
    host.wait_for_turn_completed(&session, Duration::from_secs(60));
    assert_eq!(
        std::fs::read_to_string(repo.path().join("wt.txt")).expect("merged file"),
        "merged\n"
    );
    let updates = host.session_updates(&session);
    assert!(updates.iter().any(|params| {
        params["update"]["type"] == "changeset_applied" && params["update"]["source"] == "subagent"
    }));
    let worktrees = profile.root().join("worktrees");
    let left = std::fs::read_dir(&worktrees)
        .map(|entries| entries.count())
        .unwrap_or(0);
    assert_eq!(left, 0, "worktree directory must be removed");
    let last = request_text(parent_provider.requests().last().expect("request"));
    assert!(last.contains("Đã gộp worktree"), "{last}");
}

#[test]
fn worktree_child_session_reloads_after_a_host_restart() {
    let repo = git_repo();
    let parent_provider = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "spawn_agent",
            spawn_call(
                "internal",
                "sửa trong worktree",
                "mock-2",
                json!("worktree"),
            ),
        )]),
        MockStep::Text("xong".to_string()),
    ]);
    let child_provider = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({"path": "wt.txt", "content": "merged\n"}),
        )]),
        MockStep::Text("đã ghi".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-1".to_string(), parent_provider.port),
        ("mock-2".to_string(), child_provider.port),
    ]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    set_credential(&mut host, "mock-1");
    set_credential(&mut host, "mock-2");
    let workspace_id = host.open_workspace(repo.path());
    let session = host.new_session(&workspace_id, "mock-1");
    set_check_command(&mut host, Some("exit 0"));
    host.prompt(&session, "dùng worktree");
    let started = host
        .wait_for_session_update(&session, Duration::from_secs(60), |update| {
            update["type"] == "subagent_started"
        })
        .expect("subagent_started");
    let child_id = update_of(&started)["child_session_id"]
        .as_str()
        .expect("child id")
        .to_string();
    host.wait_for_turn_completed(&session, Duration::from_secs(60));
    assert_eq!(host.shutdown().code(), Some(0));

    let mut restarted = HostProcess::spawn(&profile);
    restarted.initialize();
    let loaded = restarted.request(
        "session/load",
        json!({ "session_id": child_id, "limit": 500 }),
    );
    assert!(
        loaded.get("error").is_none(),
        "session/load failed: {loaded}"
    );
    let items = loaded["result"]["items"].as_array().expect("items");
    assert!(
        items
            .iter()
            .any(|item| item["update"]["type"] == "user_message"),
        "child history is empty: {loaded}"
    );
    let parent = restarted.request(
        "session/load",
        json!({ "session_id": session, "limit": 500 }),
    );
    let started = parent["result"]["items"]
        .as_array()
        .and_then(|items| {
            items
                .iter()
                .find(|item| item["update"]["type"] == "subagent_started")
        })
        .expect("replayed subagent_started");
    assert!(
        started["update"]["started_ms"].is_number(),
        "replayed events carry the start timestamp: {parent}"
    );
    assert_eq!(restarted.shutdown().code(), Some(0));
}

#[test]
fn failing_worktree_check_rolls_the_merge_back() {
    let repo = git_repo();
    let parent_provider = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "spawn_agent",
            spawn_call(
                "internal",
                "sửa trong worktree",
                "mock-2",
                json!("worktree"),
            ),
        )]),
        MockStep::Text("xong".to_string()),
    ]);
    let child_provider = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({"path": "bad.txt", "content": "sẽ bị hoàn tác\n"}),
        )]),
        MockStep::Text("đã ghi".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-1".to_string(), parent_provider.port),
        ("mock-2".to_string(), child_provider.port),
    ]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    set_credential(&mut host, "mock-1");
    set_credential(&mut host, "mock-2");
    let workspace_id = host.open_workspace(repo.path());
    let session = host.new_session(&workspace_id, "mock-1");
    set_check_command(&mut host, Some("exit 1"));
    host.prompt(&session, "dùng worktree");
    host.wait_for_turn_completed(&session, Duration::from_secs(60));
    assert!(
        !repo.path().join("bad.txt").exists(),
        "failing check must revert the merged ChangeSet"
    );
    let last = request_text(parent_provider.requests().last().expect("request"));
    assert!(last.contains("hoàn tác"), "{last}");
}

#[test]
fn two_worktrees_writing_the_same_file_conflict_without_partial_apply() {
    let repo = git_repo();
    let parent_provider = MockProvider::start(vec![
        MockStep::ToolCalls(vec![
            tool(
                "spawn_agent",
                spawn_call("internal", "worktree 1", "mock-2", json!("worktree")),
            ),
            tool(
                "spawn_agent",
                spawn_call("internal", "worktree 2", "mock-2", json!("worktree")),
            ),
        ]),
        MockStep::Text("xong".to_string()),
    ]);
    let child_provider = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({"path": "same.txt", "content": "same\n"}),
        )]),
        MockStep::Text("đã ghi".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-1".to_string(), parent_provider.port),
        ("mock-2".to_string(), child_provider.port),
    ]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    set_credential(&mut host, "mock-1");
    set_credential(&mut host, "mock-2");
    let workspace_id = host.open_workspace(repo.path());
    let session = host.new_session(&workspace_id, "mock-1");
    set_check_command(&mut host, Some("exit 0"));
    host.prompt(&session, "hai worktree");
    host.wait_for_turn_completed(&session, Duration::from_secs(90));
    let content = std::fs::read_to_string(repo.path().join("same.txt")).expect("one merge");
    assert_eq!(content, "same\n");
    let last = request_text(parent_provider.requests().last().expect("request"));
    assert!(last.contains("Xung đột"), "{last}");
    let worktrees = profile.root().join("worktrees");
    let left = std::fs::read_dir(&worktrees)
        .map(|entries| entries.count())
        .unwrap_or(0);
    assert_eq!(left, 0);
}

/// TC-M1-009 with the real Codex CLI. Ignored by default because it uses the
/// machine's own Codex login and network; run with `--ignored` to verify.
#[test]
#[ignore = "uses the real Codex CLI login and network (TC-M1-009)"]
fn tc_m1_009_real_codex_creates_a_reviewable_changeset() {
    if windagent_agent::external::detect("codex").is_none() {
        eprintln!("SKIP TC-M1-009: codex is not on PATH");
        return;
    }
    let repo = git_repo();
    let parent_provider = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "spawn_agent",
            spawn_call(
                "codex",
                "Create a file named tc009.txt whose content is exactly: tc009. Do not modify any other file.",
                "mock-1",
                isolation_shared(),
            ),
        )]),
        MockStep::Text("xong".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock-1".to_string(), parent_provider.port)]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    set_credential(&mut host, "mock-1");
    let workspace_id = host.open_workspace(repo.path());
    let session = host.new_session(&workspace_id, "mock-1");
    host.prompt(&session, "chạy Codex thật");
    let permission = host
        .wait_for_session_update(&session, Duration::from_secs(60), |update| {
            update["type"] == "permission_requested"
        })
        .expect("first-use permission");
    allow_permission(&mut host, &permission);
    host.wait_for_turn_completed(&session, Duration::from_secs(600));
    assert!(
        repo.path().join("tc009.txt").is_file(),
        "real Codex must create tc009.txt"
    );
    let updates = host.session_updates(&session);
    let child = updates
        .iter()
        .find(|params| params["update"]["type"] == "subagent_finished")
        .and_then(|params| {
            params["update"]["child_session_id"]
                .as_str()
                .map(str::to_string)
        })
        .expect("child session");
    assert!(host.session_updates(&child).iter().any(|params| {
        params["update"]["type"] == "changeset_applied"
            && params["update"]["source"] == "external_agent"
    }));
}
