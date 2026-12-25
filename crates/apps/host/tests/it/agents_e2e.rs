use crate::common;

use std::path::Path;
use std::time::Duration;

use common::v4::{Client, session_records};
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

/// `(tool name, result text)` pairs from the tool messages of one provider
/// request, matched through the assistant message's tool calls.
fn tool_results_by_name(request: &Value) -> Vec<(String, String)> {
    let messages = request["messages"].as_array().cloned().unwrap_or_default();
    let mut names = std::collections::HashMap::new();
    for message in &messages {
        if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
            for call in calls {
                if let (Some(id), Some(name)) =
                    (call["id"].as_str(), call["function"]["name"].as_str())
                {
                    names.insert(id.to_string(), name.to_string());
                }
            }
        }
    }
    messages
        .iter()
        .filter(|message| message["role"].as_str() == Some("tool"))
        .map(|message| {
            let name = names
                .get(message["tool_call_id"].as_str().unwrap_or_default())
                .cloned()
                .unwrap_or_default();
            let text = message["content"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| message["content"].to_string());
            (name, text)
        })
        .collect()
}

fn result_for<'a>(results: &'a [(String, String)], tool: &str) -> &'a str {
    results
        .iter()
        .find(|(name, _)| name == tool)
        .map(|(_, text)| text.as_str())
        .unwrap_or_else(|| panic!("no tool result for {tool}: {results:?}"))
}

fn subagent_started(host: &mut Client, parent: &str, timeout: Duration) -> Value {
    host.event_where_within(
        &format!("session:{parent}"),
        "item.added",
        timeout,
        |item| item["body"]["type"] == "subagent" && item["body"]["state"] == "running",
    )["body"]
        .clone()
}

fn subagent_finished(host: &mut Client, parent: &str, timeout: Duration) -> Value {
    host.event_where_within(
        &format!("session:{parent}"),
        "item.updated",
        timeout,
        |item| item["body"]["type"] == "subagent" && item["complete"] == true,
    )["body"]
        .clone()
}

fn permission_requested(host: &mut Client, session: &str, timeout: Duration) -> Value {
    host.event_where_within("approval", "approval.requested", timeout, |approval| {
        approval["source"]["session_id"] == session
    })
}

fn allow_permission(host: &mut Client, approval: &Value) {
    host.call(
        "approval.decide",
        json!({
            "approval_id": approval["approval_id"], "decision": "allow", "remember": false,
        }),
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
  echo --json --sandbox workspace-write --skip-git-repo-check -C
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

fn worktree_repo() -> tempfile::TempDir {
    // Keep Git's excludes local to the fixture even when the user's global
    // ignore file is inaccessible to the runtime process.
    windagent_testkit::git_repo_with_config(
        &[("README.md", "hello\n")],
        &[("core.excludesFile", ".git/info/exclude")],
    )
}

fn set_check_command(host: &mut Client, command: &str) {
    host.update_setting("agent", |agent| {
        agent["worktree_check_command"] = json!(command);
    });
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
    profile.write_catalog_no_auth(&[
        ("mock-1".to_string(), parent_provider.port),
        ("mock-2".to_string(), child_provider.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("a.txt", "a\n")]);
    let (mut host, _) = Client::open(&profile);
    let workspace_id = host.open_workspace(workspace.path());
    let session = host.new_session(&workspace_id, "mock-1");
    let topic = format!("session:{session}");
    host.subscribe(&[&topic, "approval"]);
    let turn = host.prompt(&session, "nhờ agent con sửa");
    let started = subagent_started(&mut host, &session, Duration::from_secs(20));
    let child_id = started["session_id"]
        .as_str()
        .expect("child id")
        .to_string();
    let finish = subagent_finished(&mut host, &session, Duration::from_secs(20));
    assert_eq!(finish["session_id"].as_str(), Some(child_id.as_str()));
    host.wait_for_turn_end(&session, &turn, Duration::from_secs(20));
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("child.txt")).expect("child file"),
        "từ agent con\n"
    );
    let child_topic = format!("session:{child_id}");
    host.subscribe_from_start(&child_topic);
    host.event_where(&child_topic, "item.added", |item| {
        item["body"]["type"] == "change"
    });
    host.event_where(&child_topic, "item.text", |delta| delta["text"] == "đã ghi");
    assert!(session_records(&profile, &child_id).iter().any(|record| {
        record["type"] == "changeset_recorded" && record["payload"]["source"] == "subagent"
    }));
    let parent_requests = parent_provider.requests();
    assert!(
        parent_requests.len() >= 2,
        "parent model should see the child's final message"
    );
    let last = request_text(parent_requests.last().expect("request"));
    assert!(last.contains("đã ghi"), "{last}");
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
    profile.write_catalog_no_auth(&[
        ("mock-1".to_string(), parent_provider.port),
        ("mock-2".to_string(), child_provider.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("a.txt", "a\n")]);
    let (mut host, _) = Client::open(&profile);
    let workspace_id = host.open_workspace(workspace.path());
    let session = host.new_session(&workspace_id, "mock-1");
    let topic = format!("session:{session}");
    host.subscribe(&[&topic, "approval"]);
    let turn = host.prompt(&session, "chạy agent con");
    let started = subagent_started(&mut host, &session, Duration::from_secs(10));
    let child_id = started["session_id"]
        .as_str()
        .expect("child id")
        .to_string();
    host.call(
        "turn.cancel",
        json!({ "session_id": session, "turn_id": turn }),
    );
    host.subscribe_from_start(&format!("session:{child_id}"));
    let child_completed = host.wait_next_turn_end(&child_id, Duration::from_secs(10));
    assert_eq!(child_completed["state"], "cancelled");
    let parent_completed = host.wait_for_turn_end(&session, &turn, Duration::from_secs(10));
    assert_eq!(parent_completed["state"], "cancelled");
    let finished = subagent_finished(&mut host, &session, Duration::from_secs(10));
    assert_eq!(finished["state"], "cancelled");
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
    profile.write_catalog_no_auth(&[
        ("mock-1".to_string(), parent_provider.port),
        ("mock-2".to_string(), child_provider.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("a.txt", "a\n")]);
    let (mut host, _) = Client::open(&profile);
    let workspace_id = host.open_workspace(workspace.path());
    let session = host.new_session(&workspace_id, "mock-1");
    let topic = format!("session:{session}");
    host.subscribe(&[&topic, "approval"]);
    let turn = host.prompt(&session, "chạy ba agent con");
    let mut children = Vec::new();
    for _ in 0..3 {
        let started = subagent_started(&mut host, &session, Duration::from_secs(20));
        children.push(started["session_id"].as_str().expect("child").to_string());
    }
    host.wait_for_turn_end(&session, &turn, Duration::from_secs(20));
    let finished: Vec<Value> = host
        .topic_events(&topic)
        .into_iter()
        .filter(|params| {
            params["type"] == "item.updated"
                && params["data"]["body"]["type"] == "subagent"
                && params["data"]["complete"] == true
        })
        .collect();
    assert_eq!(finished.len(), 3);
    for child in children {
        assert!(finished.iter().any(|params| {
            params["data"]["body"]["session_id"].as_str() == Some(child.as_str())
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
    profile.write_catalog_no_auth(&[("mock-1".to_string(), parent_provider.port)]);
    let workspace = WorkspaceFixture::new(&[("a.txt", "a\n")]);
    let path = scripts.path().to_string_lossy().into_owned();
    let (mut host, _) = Client::open_with_env(
        &profile,
        &[
            ("PATH", path),
            ("OPENAI_API_KEY", "canary-openai".to_string()),
            ("WINDAGENT_TEST_SECRET", "canary-windagent".to_string()),
        ],
    );
    let workspace_id = host.open_workspace(workspace.path());
    let session = host.new_session(&workspace_id, "mock-1");
    let topic = format!("session:{session}");
    host.subscribe(&[&topic, "approval"]);

    let turn = host.prompt(&session, "chạy codex");
    let permission = permission_requested(&mut host, &session, Duration::from_secs(20));
    assert_eq!(permission["category"], "external_agent");
    allow_permission(&mut host, &permission);
    host.wait_for_turn_end(&session, &turn, Duration::from_secs(30));
    assert!(
        workspace.path().join("codex.txt").is_file(),
        "external agent edit missing"
    );
    let child = host
        .topic_events(&topic)
        .into_iter()
        .find(|params| {
            params["type"] == "item.updated"
                && params["data"]["body"]["type"] == "subagent"
                && params["data"]["complete"] == true
        })
        .and_then(|params| {
            params["data"]["body"]["session_id"]
                .as_str()
                .map(str::to_string)
        })
        .expect("child id");
    let child_topic = format!("session:{child}");
    host.subscribe_from_start(&child_topic);
    let change = host.event_where(&child_topic, "item.added", |item| {
        item["body"]["type"] == "change"
    });
    let child_updates = session_records(&profile, &child);
    let applied = child_updates
        .iter()
        .find(|params| {
            params["type"] == "changeset_recorded"
                && params["payload"]["source"] == "external_agent"
                && params["payload"]["changeset_id"] == change["body"]["change_id"]
        })
        .expect("external changeset_applied");
    assert!(
        applied["payload"]["files"]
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

    let turn = host.prompt(&session, "chạy codex lần hai");
    host.wait_for_turn_end(&session, &turn, Duration::from_secs(30));
    let asks = host
        .topic_events("approval")
        .into_iter()
        .filter(|params| {
            params["type"] == "approval.requested"
                && params["data"]["source"]["session_id"] == session
                && params["data"]["category"] == "external_agent"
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
    profile.write_catalog_no_auth(&[("mock-1".to_string(), parent_provider.port)]);
    let workspace = WorkspaceFixture::new(&[("a.txt", "a\n")]);
    let path = scripts.path().to_string_lossy().into_owned();
    let (mut host, _) = Client::open_with_env(&profile, &[("PATH", path)]);
    let workspace_id = host.open_workspace(workspace.path());
    let session = host.new_session(&workspace_id, "mock-1");
    let topic = format!("session:{session}");
    host.subscribe(&[&topic, "approval"]);
    let turn = host.prompt(&session, "chạy codex");
    let permission = permission_requested(&mut host, &session, Duration::from_secs(20));
    allow_permission(&mut host, &permission);
    host.wait_for_turn_end(&session, &turn, Duration::from_secs(30));
    assert!(!workspace.path().join("refused.txt").exists());
    let last = request_text(parent_provider.requests().last().expect("request"));
    assert!(last.contains("chưa được hỗ trợ"), "{last}");
}

#[test]
fn worktree_child_merges_and_cleans_up() {
    let repo = worktree_repo();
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
    profile.write_catalog_no_auth(&[
        ("mock-1".to_string(), parent_provider.port),
        ("mock-2".to_string(), child_provider.port),
    ]);
    let (mut host, _) = Client::open(&profile);
    let workspace_id = host.open_workspace(repo.path());
    let session = host.new_session(&workspace_id, "mock-1");
    let topic = format!("session:{session}");
    host.subscribe(&[&topic, "approval"]);
    set_check_command(&mut host, "exit 0");
    let turn = host.prompt(&session, "dùng worktree");
    host.wait_for_turn_end(&session, &turn, Duration::from_secs(60));
    let merged = std::fs::read_to_string(repo.path().join("wt.txt"));
    assert_eq!(
        merged.as_deref().ok(),
        Some("merged\n"),
        "{merged:?}; git status: {}; tool results: {:?}",
        windagent_testkit::git::stdout(
            repo.path(),
            &["status", "--porcelain", "--untracked-files=all"]
        ),
        tool_results_by_name(parent_provider.requests().last().expect("request"))
    );
    let updates = host.topic_events(&topic);
    assert!(updates.iter().any(|params| {
        params["type"] == "item.added" && params["data"]["body"]["type"] == "change"
    }));
    assert!(session_records(&profile, &session).iter().any(|record| {
        record["type"] == "changeset_recorded" && record["payload"]["source"] == "subagent"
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
    let repo = worktree_repo();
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
    profile.write_catalog_no_auth(&[
        ("mock-1".to_string(), parent_provider.port),
        ("mock-2".to_string(), child_provider.port),
    ]);
    let (mut host, _) = Client::open(&profile);
    let workspace_id = host.open_workspace(repo.path());
    let session = host.new_session(&workspace_id, "mock-1");
    let topic = format!("session:{session}");
    host.subscribe(&[&topic, "approval"]);
    set_check_command(&mut host, "exit 0");
    let turn = host.prompt(&session, "dùng worktree");
    let started = subagent_started(&mut host, &session, Duration::from_secs(60));
    let child_id = started["session_id"]
        .as_str()
        .expect("child id")
        .to_string();
    host.wait_for_turn_end(&session, &turn, Duration::from_secs(60));
    host.close();

    let (mut restarted, _) = Client::open(&profile);
    let loaded = restarted.call(
        "session.get",
        json!({ "session_id": child_id, "limit": 500 }),
    );
    let items = loaded["items"].as_array().expect("items");
    assert!(
        items
            .iter()
            .any(|item| item["body"]["type"] == "user_message"),
        "child history is empty: {loaded}"
    );
    let parent = restarted.call(
        "session.get",
        json!({ "session_id": session, "limit": 500 }),
    );
    let started = parent["items"]
        .as_array()
        .and_then(|items| {
            items.iter().find(|item| {
                item["body"]["type"] == "subagent" && item["body"]["session_id"] == child_id
            })
        })
        .expect("replayed subagent_started");
    assert!(
        started["body"]["started_ms"].is_number(),
        "replayed events carry the start timestamp: {parent}"
    );
    restarted.close();
}

#[test]
fn failing_worktree_check_rolls_the_merge_back() {
    let repo = worktree_repo();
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
    profile.write_catalog_no_auth(&[
        ("mock-1".to_string(), parent_provider.port),
        ("mock-2".to_string(), child_provider.port),
    ]);
    let (mut host, _) = Client::open(&profile);
    let workspace_id = host.open_workspace(repo.path());
    let session = host.new_session(&workspace_id, "mock-1");
    let topic = format!("session:{session}");
    host.subscribe(&[&topic, "approval"]);
    set_check_command(&mut host, "exit 1");
    let turn = host.prompt(&session, "dùng worktree");
    host.wait_for_turn_end(&session, &turn, Duration::from_secs(60));
    assert!(
        !repo.path().join("bad.txt").exists(),
        "failing check must revert the merged ChangeSet"
    );
    let requests = parent_provider.requests();
    let last = requests.last().expect("request");
    assert!(
        request_text(last).contains("hoàn tác"),
        "tool results: {:?}",
        tool_results_by_name(last)
    );
}

#[test]
fn two_worktrees_writing_the_same_file_conflict_without_partial_apply() {
    let repo = worktree_repo();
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
    profile.write_catalog_no_auth(&[
        ("mock-1".to_string(), parent_provider.port),
        ("mock-2".to_string(), child_provider.port),
    ]);
    let (mut host, _) = Client::open(&profile);
    let workspace_id = host.open_workspace(repo.path());
    let session = host.new_session(&workspace_id, "mock-1");
    let topic = format!("session:{session}");
    host.subscribe(&[&topic, "approval"]);
    set_check_command(&mut host, "exit 0");
    let turn = host.prompt(&session, "hai worktree");
    host.wait_for_turn_end(&session, &turn, Duration::from_secs(90));
    let content = std::fs::read_to_string(repo.path().join("same.txt"));
    assert_eq!(
        content.as_deref().ok(),
        Some("same\n"),
        "{content:?}; tool results: {:?}",
        tool_results_by_name(parent_provider.requests().last().expect("request"))
    );
    let last = request_text(parent_provider.requests().last().expect("request"));
    assert!(last.contains("Xung đột"), "{last}");
    // Only the unmerged worktree stays: it holds the child's only copy.
    let kept: Vec<_> = std::fs::read_dir(profile.root().join("worktrees"))
        .expect("worktrees")
        .map(|entry| entry.expect("entry").path())
        .collect();
    assert_eq!(kept.len(), 1, "{kept:?}");
    let content = std::fs::read_to_string(kept[0].join("same.txt")).expect("kept work");
    assert_eq!(content, "same\n");
    let id = kept[0].file_name().expect("id").to_string_lossy();
    assert!(
        last.contains("còn nguyên tại") && last.contains(&*id),
        "{last}"
    );
    let listed = host.call("worktree.list", json!({}));
    let rows = listed["items"].to_string();
    assert!(rows.contains(&*id) && rows.contains("leftover"), "{listed}");
}

#[test]
fn plan_mode_child_is_a_read_only_reviewer() {
    let parent_provider = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "spawn_agent",
            json!({
                "agent": "internal",
                "task": "review diff",
                "model_ref": "mock-2/mock-2",
                "isolation": "shared",
                "mode": "plan",
            }),
        )]),
        MockStep::Text("xong".to_string()),
    ]);
    // The reviewer tries every mutating avenue; only the read must succeed.
    let child_provider = MockProvider::start(vec![
        MockStep::ToolCalls(vec![
            tool("read_file", json!({"path": "a.txt"})),
            tool(
                "edit",
                json!({"path": "a.txt", "old_string": "reviewer-canary", "new_string": "hacked"}),
            ),
            tool(
                "write_file",
                json!({"path": "hacked.txt", "content": "hacked\n"}),
            ),
            tool(
                "run_command",
                json!({"command": "echo hacked > pwn.txt", "shell": "pwsh"}),
            ),
            tool("write_plan", json!({"title": "P", "body": "- [ ] việc"})),
            tool("memory", json!({"action": "view"})),
            tool(
                "spawn_agent",
                json!({"agent": "internal", "task": "nested", "isolation": "shared"}),
            ),
        ]),
        MockStep::Text("reviewer xong".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[
        ("mock-1".to_string(), parent_provider.port),
        ("mock-2".to_string(), child_provider.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("a.txt", "reviewer-canary gốc\n")]);
    let (mut host, _) = Client::open(&profile);
    let workspace_id = host.open_workspace(workspace.path());
    let session = host.new_session(&workspace_id, "mock-1");
    let topic = format!("session:{session}");
    host.subscribe(&[&topic, "approval"]);
    let turn = host.prompt(&session, "nhờ reviewer đọc-only");
    let started = subagent_started(&mut host, &session, Duration::from_secs(20));
    let child_id = started["session_id"]
        .as_str()
        .expect("child id")
        .to_string();
    let finish = subagent_finished(&mut host, &session, Duration::from_secs(20));
    assert_eq!(finish["state"], "completed");
    host.wait_for_turn_end(&session, &turn, Duration::from_secs(20));

    // Nothing was written, anywhere.
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("a.txt")).expect("a.txt"),
        "reviewer-canary gốc\n"
    );
    assert!(!workspace.path().join("hacked.txt").exists());
    assert!(!workspace.path().join("pwn.txt").exists());
    assert!(!workspace.path().join(".windagent/plans").exists());

    // read_file saw the shared workspace file; every write attempt was refused.
    let child_requests = child_provider.requests();
    assert!(child_requests.len() >= 2, "{child_requests:?}");
    let results = tool_results_by_name(&child_requests[1]);
    assert!(
        result_for(&results, "read_file").contains("reviewer-canary"),
        "{results:?}"
    );
    // Hồ sơ Review (P2.1): mọi công cụ ghi/thực thi/spawn đều không có trong
    // registry của reviewer, không chỉ bị mode gate chặn lúc thực thi.
    for name in [
        "edit",
        "write_file",
        "run_command",
        "write_plan",
        "memory",
        "spawn_agent",
    ] {
        assert!(
            result_for(&results, name).contains("Công cụ không tồn tại"),
            "{name}: {results:?}"
        );
    }

    // No permission prompt, no changeset; the verdict reached the parent.
    let child_topic = format!("session:{child_id}");
    host.subscribe_from_start(&child_topic);
    host.wait_next_turn_end(&child_id, Duration::from_secs(20));
    assert!(!host.topic_events(&child_topic).iter().any(|event| {
        event["type"] == "item.added" && event["data"]["body"]["type"] == "change"
    }));
    assert!(!host.topic_events("approval").iter().any(|event| {
        event["type"] == "approval.requested" && event["data"]["source"]["session_id"] == child_id
    }));
    let last = request_text(parent_provider.requests().last().expect("request"));
    assert!(last.contains("reviewer xong"), "{last}");
}

#[test]
fn external_agent_with_plan_mode_is_refused_before_any_prompt() {
    let scripts = tempfile::tempdir().expect("scripts");
    fake_codex(scripts.path(), "0.48.2", "codex.txt", "codex");
    let parent_provider = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "spawn_agent",
            json!({
                "agent": "codex",
                "task": "sửa",
                "model_ref": "mock-1/mock-1",
                "isolation": "shared",
                "mode": "plan",
            }),
        )]),
        MockStep::Text("xong".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock-1".to_string(), parent_provider.port)]);
    let workspace = WorkspaceFixture::new(&[("a.txt", "a\n")]);
    let path = scripts.path().to_string_lossy().into_owned();
    let (mut host, _) = Client::open_with_env(&profile, &[("PATH", path)]);
    let workspace_id = host.open_workspace(workspace.path());
    let session = host.new_session(&workspace_id, "mock-1");
    let topic = format!("session:{session}");
    host.subscribe(&[&topic, "approval"]);
    let turn = host.prompt(&session, "chạy codex plan");
    host.wait_for_turn_end(&session, &turn, Duration::from_secs(20));

    // Refused as invalid params: no first-use prompt, no child, no run.
    let updates = host.topic_events(&topic);
    assert!(
        !updates.iter().any(|params| {
            params["type"] == "item.added" && params["data"]["body"]["type"] == "subagent"
        }),
        "{updates:?}"
    );
    assert!(!host.topic_events("approval").iter().any(|event| {
        event["type"] == "approval.requested" && event["data"]["source"]["session_id"] == session
    }));
    assert!(!workspace.path().join("codex.txt").exists());
    let requests = parent_provider.requests();
    assert!(requests.len() >= 2, "{requests:?}");
    let results = tool_results_by_name(&requests[1]);
    let refused = result_for(&results, "spawn_agent");
    assert!(refused.contains("Tham số không hợp lệ"), "{refused}");
    assert!(refused.contains("internal"), "{refused}");
    assert!(refused.contains("codex"), "{refused}");
}

/// TC-M1-009 with the real Codex CLI. Ignored by default because it uses the
/// machine's own Codex login and network; run with `--ignored` to verify.
#[test]
#[ignore = "uses the real Codex CLI login and network (TC-M1-009)"]
fn tc_m1_009_real_codex_creates_a_reviewable_changeset() {
    if windagent_agent_external::detect("codex").is_none() {
        eprintln!("SKIP TC-M1-009: codex is not on PATH");
        return;
    }
    let repo = windagent_testkit::git_repo(&[("README.md", "hello\n")]);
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
    profile.write_catalog_no_auth(&[("mock-1".to_string(), parent_provider.port)]);
    let (mut host, _) = Client::open(&profile);
    let workspace_id = host.open_workspace(repo.path());
    let session = host.new_session(&workspace_id, "mock-1");
    let topic = format!("session:{session}");
    host.subscribe(&[&topic, "approval"]);
    let turn = host.prompt(&session, "chạy Codex thật");
    let permission = permission_requested(&mut host, &session, Duration::from_secs(60));
    allow_permission(&mut host, &permission);
    host.wait_for_turn_end(&session, &turn, Duration::from_secs(600));
    assert!(
        repo.path().join("tc009.txt").is_file(),
        "real Codex must create tc009.txt"
    );
    let updates = host.topic_events(&topic);
    let child = updates
        .iter()
        .find(|params| {
            params["type"] == "item.updated"
                && params["data"]["body"]["type"] == "subagent"
                && params["data"]["complete"] == true
        })
        .and_then(|params| {
            params["data"]["body"]["session_id"]
                .as_str()
                .map(str::to_string)
        })
        .expect("child session");
    let topic = format!("session:{child}");
    host.subscribe_from_start(&topic);
    let change = host.event_where(&topic, "item.added", |item| {
        item["body"]["type"] == "change"
    });
    assert!(session_records(&profile, &child).iter().any(|record| {
        record["type"] == "changeset_recorded"
            && record["payload"]["source"] == "external_agent"
            && record["payload"]["changeset_id"] == change["body"]["change_id"]
    }));
}

#[test]
fn external_agent_with_model_uses_loopback_and_records_usage() {
    let scripts = tempfile::tempdir().expect("scripts");
    write_script(
        scripts.path(),
        "claude.cmd",
        r#"@echo off
if "%~1"=="--version" (
  echo 2.1.337 Claude Code
  exit /b 0
)
if "%~1"=="--help" (
  echo --print --output-format stream-json --permission-mode acceptEdits --verbose
  exit /b 0
)
powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "%~dp0claude_call.ps1"
exit /b %ERRORLEVEL%
"#,
    );
    write_script(
        scripts.path(),
        "claude_call.ps1",
        r#"$ErrorActionPreference = "Stop"
$base = $env:ANTHROPIC_BASE_URL
$token = $env:ANTHROPIC_AUTH_TOKEN
if (-not $base -or -not $token) { throw "missing loopback env" }
Set-Content -Path "loopback_url.txt" -Value $base -NoNewline
$body = @{
  model = "sonnet"
  max_tokens = 64
  stream = $false
  messages = @(@{ role = "user"; content = "hello loopback" })
} | ConvertTo-Json -Depth 10 -Compress
$resp = Invoke-RestMethod -Uri "$base/v1/messages" -Method Post -Headers @{ "x-api-key" = $token; "anthropic-version" = "2023-06-01" } -ContentType "application/json" -Body $body
$text = $resp.content[0].text
Set-Content -Path "loopback_reply.txt" -Value $text -NoNewline
Write-Output '{"type":"result","subtype":"success","result":"loopback e2e done","is_error":false}'
"#,
    );

    let parent_provider = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "spawn_agent",
            spawn_call("claude_code", "gọi loopback", "mock-1", isolation_shared()),
        )]),
        MockStep::Text("xong".to_string()),
    ]);
    let external_upstream =
        MockProvider::start(vec![MockStep::Text("reply-through-loopback".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[
        ("mock-1".to_string(), parent_provider.port),
        ("mock-2".to_string(), external_upstream.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("a.txt", "a\n")]);
    let system_path = std::env::var("PATH").unwrap_or_default();
    let path = format!("{};{system_path}", scripts.path().to_string_lossy());
    let (mut host, _) = Client::open_with_env(&profile, &[("PATH", path)]);

    // Configure claude_code to route through the loopback gateway to mock-2.
    host.update_setting("external_agents", |settings| {
        settings["items"] = json!([{
            "agent": "claude_code",
            "enabled": true,
            "model_ref": { "provider_id": "mock-2", "model_id": "mock-2" }
        }]);
    });

    let workspace_id = host.open_workspace(workspace.path());
    let session = host.new_session(&workspace_id, "mock-1");
    let topic = format!("session:{session}");
    host.subscribe(&[&topic, "approval"]);
    let turn = host.prompt(&session, "chạy claude qua loopback");
    let permission = permission_requested(&mut host, &session, Duration::from_secs(20));
    allow_permission(&mut host, &permission);
    host.wait_for_turn_end(&session, &turn, Duration::from_secs(45));

    // Verify the external agent actually called the loopback gateway and
    // received the translated reply from mock-2.
    let reply = std::fs::read_to_string(workspace.path().join("loopback_reply.txt"))
        .expect("loopback_reply.txt");
    assert_eq!(reply, "reply-through-loopback");

    // Verify loopback stopped after the external agent exited.
    let loopback_url = std::fs::read_to_string(workspace.path().join("loopback_url.txt"))
        .expect("loopback_url.txt");
    let port: u16 = loopback_url
        .trim()
        .rsplit(':')
        .next()
        .expect("port")
        .parse()
        .expect("u16 port");
    assert!(
        std::net::TcpStream::connect(("127.0.0.1", port)).is_err(),
        "loopback port {port} should be closed after external agent exits"
    );

    // Verify usage/summary recorded the external_agent call against mock-2.
    let mut found_external_usage = false;
    for _ in 0..20 {
        let summary = host.call(
            "usage.summary",
            json!({
                "from_ms": 0,
                "to_ms": 4_102_444_800_000u64
            }),
        );
        if let Some(groups) = summary["providers"].as_array()
            && groups.iter().any(|g| {
                g["provider_id"] == "mock-2" && g["totals"]["calls"].as_u64().unwrap_or(0) >= 1
            })
        {
            found_external_usage = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        found_external_usage,
        "usage/summary must include external_agent call on mock-2"
    );
}

/// Live end-to-end check of REQ-M2-001 (run by hand, needs the owner's machine):
/// the real `claude` / `codex` CLI is launched by WindAgent with `model` set, talks to the
/// loopback gateway, and the gateway forwards to the real NVIDIA provider using
/// the Dev credential from Credential Manager (`WindAgentV2.Dev/nvidia`).
/// Run: `cargo test -p windagent-runtime-host --test it agents_e2e::live_ -- --ignored --nocapture --test-threads=1`
fn live_external_agent_through_loopback_to_nvidia(agent: &str) {
    let parent_provider = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "spawn_agent",
            spawn_call(
                agent,
                "Trả lời đúng một dòng: LOOPBACK-OK. Không dùng công cụ nào.",
                "mock-1",
                isolation_shared(),
            ),
        )]),
        MockStep::Text("xong".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock-1".to_string(), parent_provider.port)]);
    let workspace = WorkspaceFixture::new(&[("a.txt", "a\n")]);
    let (mut host, _) = Client::open_live(&profile);
    host.update_setting("external_agents", |settings| {
        settings["items"] = json!([{
            "agent": agent,
            "enabled": true,
            "model_ref": { "provider_id": "nvidia", "model_id": "minimaxai/minimax-m3.1-flash" }
        }]);
    });

    let workspace_id = host.open_workspace(workspace.path());
    let session = host.new_session(&workspace_id, "mock-1");
    let topic = format!("session:{session}");
    host.subscribe(&[&topic, "approval"]);
    let started = std::time::Instant::now();
    let turn = host.prompt(&session, "chạy CLI thật qua loopback");
    let permission = permission_requested(&mut host, &session, Duration::from_secs(20));
    allow_permission(&mut host, &permission);
    let finished = subagent_finished(&mut host, &session, Duration::from_secs(300));
    println!(
        "LIVE {agent} subagent_finished after {} ms: {}",
        started.elapsed().as_millis(),
        finished
    );
    let child = finished["session_id"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    for update in session_records(&profile, &child) {
        let kind = update["type"].as_str().unwrap_or_default();
        if kind != "item_delta" && kind != "turn_completed" {
            continue;
        }
        println!("LIVE {agent} child {kind}: {}", update["payload"]);
    }
    assert_eq!(
        finished["state"], "completed",
        "the {agent} child run must complete"
    );
    host.wait_for_turn_end(&session, &turn, Duration::from_secs(60));

    let summary = host.call(
        "usage.summary",
        json!({ "from_ms": 0, "to_ms": 4_102_444_800_000u64 }),
    );
    println!("LIVE {agent} usage by provider: {}", summary["providers"]);
    let nvidia_calls = summary["providers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|group| group["provider_id"] == "nvidia")
        .map(|group| group["totals"]["calls"].as_u64().unwrap_or(0))
        .sum::<u64>();
    assert!(nvidia_calls >= 1, "the loopback must have called nvidia");
}

#[test]
#[ignore = "live: real claude CLI and the NVIDIA provider; run manually"]
fn live_claude_code_through_loopback_to_nvidia() {
    live_external_agent_through_loopback_to_nvidia("claude_code");
}

#[test]
#[ignore = "live: real codex CLI and the NVIDIA provider; run manually"]
fn live_codex_through_loopback_to_nvidia() {
    live_external_agent_through_loopback_to_nvidia("codex");
}
