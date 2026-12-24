#![cfg(windows)]

//! Review escalation approvals over the real RPC surface: deciding a
//! company approval merges or discards the parked worktree, removes the
//! entry, and `approvals/list` filters company approvals by workspace.

mod common;

use std::{
    fs,
    path::{Path, PathBuf},
};

use common::company::{seed_escalation, seed_task};
use common::{HostProcess, ProfileFixture, error_code, sha256_hex};
use serde_json::json;
use windagent_company_api::TaskState;
use windagent_run::WorktreeRow;
use windagent_runtime_host::work::WorkStore;
use windagent_scm_api::WorktreeState;
use windagent_store::ProfileRoot;
use windagent_testkit::git_repo;
use windagent_types::WorkspaceId;

fn store_for(profile: &ProfileFixture) -> WorkStore {
    WorkStore::open(&ProfileRoot::new(profile.root().to_path_buf()).schedules_path())
        .expect("open scheduler store")
}

fn spawn_host(profile: &ProfileFixture) -> HostProcess {
    profile.write_catalog(&[]);
    let mut host = HostProcess::spawn(profile);
    host.initialize();
    host
}

fn write_worktree(
    profile: &ProfileFixture,
    worktree_id: &str,
    work_id: &str,
    before_files: &[(&str, &str)],
    changed_file: (&str, &str),
) -> PathBuf {
    let path = profile.root().join("worktrees").join(worktree_id);
    fs::create_dir_all(path.join(".windagent/review")).expect("worktree dirs");
    for (file, content) in before_files {
        let target = path.join(file);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).expect("before file dirs");
        }
        fs::write(&target, content).expect("worktree before file");
    }
    let changed_path = path.join(changed_file.0);
    if let Some(parent) = changed_path.parent() {
        fs::create_dir_all(parent).expect("changed file dirs");
    }
    fs::write(&changed_path, changed_file.1).expect("worktree changed file");
    let mut before = serde_json::Map::new();
    for (file, content) in before_files {
        before.insert(
            file.to_string(),
            json!([sha256_hex(content.as_bytes()), content.len()]),
        );
    }
    fs::write(
        path.join(".windagent/review")
            .join(format!("{work_id}.before.json")),
        serde_json::to_vec(&before).expect("before json"),
    )
    .expect("before json write");
    path
}

fn seed_worktree(
    store: &WorkStore,
    workspace_id: &str,
    worktree_id: &str,
    path: &Path,
    work_id: &str,
    action_key: &str,
) {
    let workspace = WorkspaceId::from(workspace_id);
    store
        .runs()
        .insert_worktree(&WorktreeRow {
            worktree_id: worktree_id.to_string(),
            run_id: None,
            workspace_id: Some(workspace.clone()),
            path: path.to_string_lossy().into_owned(),
            base_head_sha: String::new(),
            state: WorktreeState::Ready,
            changeset_id: None,
            created_at_ms: 1,
            finished_at_ms: None,
        })
        .unwrap();
    seed_task(store, work_id, TaskState::Review, Some(worktree_id));
    seed_escalation(store, action_key, work_id, Some(&workspace));
}

fn task_state(host: &mut HostProcess, work_id: &str) -> String {
    let result = host.request("company/task/list", json!({ "goal_id": "goal-1" }));
    assert!(result.get("error").is_none(), "{result}");
    result["result"]["tasks"]
        .as_array()
        .and_then(|tasks| {
            tasks
                .iter()
                .find(|task| task["id"] == work_id)
                .and_then(|task| task["state"].as_str())
        })
        .unwrap_or("missing")
        .to_string()
}

#[test]
fn company_approval_allow_merges_once_and_clears_entry() {
    let profile = ProfileFixture::new();
    let mut host = spawn_host(&profile);
    let repo = git_repo(&[("README.md", "base\n")]);
    let workspace_id = host.open_workspace(repo.path());

    let store = store_for(&profile);
    let worktree = write_worktree(
        &profile,
        "wt-approve",
        "work-1",
        &[("README.md", "base\n")],
        ("merged.txt", "merged once\n"),
    );
    seed_worktree(
        &store,
        &workspace_id,
        "wt-approve",
        &worktree,
        "work-1",
        "company-review-review-1",
    );
    let listed = host.request("approvals/list", json!({ "workspace_id": workspace_id }));
    assert_eq!(
        listed["result"]["approvals"].as_array().map(Vec::len),
        Some(1),
        "{listed}"
    );
    assert_eq!(task_state(&mut host, "work-1"), "review");

    let decided = host.request(
        "approvals/decide",
        json!({
            "run_id": "company-review-work-1",
            "action_key": "company-review-review-1",
            "decision": "allow",
        }),
    );
    assert!(decided.get("error").is_none(), "{decided}");
    assert_eq!(
        fs::read_to_string(repo.path().join("merged.txt")).expect("merged file"),
        "merged once\n"
    );
    assert_eq!(task_state(&mut host, "work-1"), "done");
    assert!(!worktree.exists(), "worktree discarded after merge");
    let listed = host.request("approvals/list", json!({}));
    assert_eq!(
        listed["result"]["approvals"].as_array().map(Vec::len),
        Some(0),
        "{listed}"
    );

    // The entry is gone: a second decide and an unknown key both error as before.
    let again = host.request(
        "approvals/decide",
        json!({
            "run_id": "company-review-work-1",
            "action_key": "company-review-review-1",
            "decision": "allow",
        }),
    );
    assert!(again.get("error").is_some(), "{again}");
    let unknown = host.request(
        "approvals/decide",
        json!({
            "run_id": "missing-run",
            "action_key": "unknown-key",
            "decision": "allow",
        }),
    );
    assert_eq!(error_code(&unknown), "not_found", "{unknown}");
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn company_approval_deny_fails_work_and_discards_worktree() {
    let profile = ProfileFixture::new();
    let mut host = spawn_host(&profile);
    let repo = git_repo(&[("README.md", "base\n")]);
    let workspace_id = host.open_workspace(repo.path());

    let store = store_for(&profile);
    let worktree = write_worktree(
        &profile,
        "wt-deny",
        "work-1",
        &[("README.md", "base\n")],
        ("rejected.txt", "must not merge\n"),
    );
    seed_worktree(
        &store,
        &workspace_id,
        "wt-deny",
        &worktree,
        "work-1",
        "company-review-review-1",
    );

    let decided = host.request(
        "approvals/decide",
        json!({
            "run_id": "company-review-work-1",
            "action_key": "company-review-review-1",
            "decision": "deny",
        }),
    );
    assert!(decided.get("error").is_none(), "{decided}");
    assert_eq!(task_state(&mut host, "work-1"), "failed");
    assert!(!repo.path().join("rejected.txt").exists());
    assert!(!worktree.exists(), "worktree discarded on deny");
    let listed = host.request("approvals/list", json!({}));
    assert_eq!(
        listed["result"]["approvals"].as_array().map(Vec::len),
        Some(0),
        "{listed}"
    );
    assert_eq!(
        store.runs().get_worktree("wt-deny").unwrap().unwrap().state,
        WorktreeState::Discarded
    );
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn approvals_list_filters_company_approvals_by_workspace() {
    let profile = ProfileFixture::new();
    let mut host = spawn_host(&profile);
    let first_repo = git_repo(&[("one.txt", "one\n")]);
    let second_repo = git_repo(&[("two.txt", "two\n")]);
    let first_ws = host.open_workspace(first_repo.path());
    let second_ws = host.open_workspace(second_repo.path());

    let store = store_for(&profile);
    let first_ws_id = WorkspaceId::from(first_ws.as_str());
    let second_ws_id = WorkspaceId::from(second_ws.as_str());
    seed_escalation(&store, "key-ws-1", "work-1", Some(&first_ws_id));
    seed_escalation(&store, "key-ws-2", "work-2", Some(&second_ws_id));
    seed_escalation(&store, "key-anywhere", "work-3", None);

    let keys = |host: &mut HostProcess, workspace_id: Option<&str>| -> Vec<String> {
        let params = match workspace_id {
            Some(id) => json!({ "workspace_id": id }),
            None => json!({}),
        };
        let listed = host.request("approvals/list", params);
        assert!(listed.get("error").is_none(), "{listed}");
        listed["result"]["approvals"]
            .as_array()
            .expect("approvals")
            .iter()
            .map(|entry| entry["action_key"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(keys(&mut host, Some(&first_ws)), vec!["key-ws-1"]);
    assert_eq!(keys(&mut host, Some(&second_ws)), vec!["key-ws-2"]);
    let mut all: Vec<String> = keys(&mut host, None);
    all.sort();
    assert_eq!(all, vec!["key-anywhere", "key-ws-1", "key-ws-2"], "{all:?}");
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn merge_failure_marks_company_approval_denied_with_reason() {
    let profile = ProfileFixture::new();
    let mut host = spawn_host(&profile);
    let repo = git_repo(&[("README.md", "base\n")]);
    let workspace_id = host.open_workspace(repo.path());

    let store = store_for(&profile);
    let workspace = WorkspaceId::from(workspace_id.as_str());
    // Worktree "wt-missing" has no registry row, so the merge fails.
    seed_task(&store, "work-1", TaskState::Review, Some("wt-missing"));
    seed_escalation(
        &store,
        "company-review-review-1",
        "work-1",
        Some(&workspace),
    );

    let decided = host.request(
        "approvals/decide",
        json!({
            "run_id": "company-review-work-1",
            "action_key": "company-review-review-1",
            "decision": "allow",
        }),
    );
    assert_eq!(error_code(&decided), "internal", "{decided}");
    assert_eq!(task_state(&mut host, "work-1"), "failed");
    let listed = host.request("approvals/list", json!({}));
    assert_eq!(
        listed["result"]["approvals"].as_array().map(Vec::len),
        Some(0),
        "{listed}"
    );
    {
        let conn =
            rusqlite::Connection::open(profile.root().join("usage").join("schedules.sqlite"))
                .expect("open scheduler db");
        let (state, decision_reason, decided_by): (String, Option<String>, Option<String>) = conn
            .query_row(
                "SELECT state, decision_reason, decided_by FROM orch_approvals \
                 WHERE action_key='company-review-review-1' AND kind='company_review'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(state, "denied");
        assert_eq!(decided_by.as_deref(), Some("human"));
        assert!(
            decision_reason
                .as_deref()
                .unwrap_or_default()
                .contains("merge failed: company_worktree_missing"),
            "{decision_reason:?}"
        );
    }
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn unified_inbox_lists_worker_and_company_approvals_with_distinct_shapes() {
    let profile = ProfileFixture::new();
    let mut host = spawn_host(&profile);
    let repo = git_repo(&[("README.md", "base\n")]);
    let workspace_id = host.open_workspace(repo.path());

    let store = store_for(&profile);
    let worktree = write_worktree(
        &profile,
        "wt-approve",
        "work-1",
        &[("README.md", "base\n")],
        ("merged.txt", "merged once\n"),
    );
    seed_worktree(
        &store,
        &workspace_id,
        "wt-approve",
        &worktree,
        "work-1",
        "company-review-review-1",
    );
    {
        let conn =
            rusqlite::Connection::open(profile.root().join("usage").join("schedules.sqlite"))
                .expect("open scheduler db");
        conn.execute(
            "INSERT INTO orch_approvals (id, kind, run_id, task_id, dispatch_id, session_id, \
             workspace_id, message_id, schedule_id, action_key, tool, category, reason, details, \
             action_summary, scope, scope_reason, judge_request_json, state, decide_token, \
             decided_by, decision_reason, judge_json, created_ms, decided_ms, consumed_ms, \
             review_of, requested_by) \
             VALUES ('appr_worker_test', 'worker', 'run_w', 'task_w', 'disp-w', 'sess-w', ?1, \
             'msg-w', NULL, 'worker-key', 'write_file', 'write_file', 'needs permission', 'a.txt', \
             'Write a.txt', 'human_only', NULL, NULL, 'pending', NULL, NULL, NULL, NULL, 10, NULL, \
             NULL, NULL, NULL)",
            [workspace_id.as_str()],
        )
        .expect("insert worker approval");
    }

    let listed = host.request("approvals/list", json!({ "workspace_id": workspace_id }));
    let entries = listed["result"]["approvals"].as_array().expect("approvals");
    assert_eq!(entries.len(), 2, "{listed}");
    let worker = entries
        .iter()
        .find(|entry| entry["action_key"] == "worker-key")
        .expect("worker entry");
    assert_eq!(worker["dispatch_id"], "disp-w", "{worker}");
    assert!(worker["task_id"].is_null(), "{worker}");
    assert!(worker["review_of"].is_null(), "{worker}");
    assert!(worker["requested_by"].is_null(), "{worker}");
    assert_eq!(worker["since_at_ms"], 10, "{worker}");
    let company = entries
        .iter()
        .find(|entry| entry["action_key"] == "company-review-review-1")
        .expect("company entry");
    assert!(company["dispatch_id"].is_null(), "{company}");
    assert_eq!(company["task_id"], "review-work-1", "{company}");
    assert_eq!(company["review_of"], "work-1", "{company}");
    assert_eq!(company["requested_by"], "reviewer", "{company}");

    // Deciding the company approval leaves the worker approval pending.
    let decided = host.request(
        "approvals/decide",
        json!({
            "run_id": "company-review-work-1",
            "action_key": "company-review-review-1",
            "decision": "allow",
        }),
    );
    assert!(decided.get("error").is_none(), "{decided}");
    let listed = host.request("approvals/list", json!({ "workspace_id": workspace_id }));
    let entries = listed["result"]["approvals"].as_array().expect("approvals");
    assert_eq!(entries.len(), 1, "{listed}");
    assert_eq!(entries[0]["action_key"], "worker-key", "{listed}");
    let conn = rusqlite::Connection::open(profile.root().join("usage").join("schedules.sqlite"))
        .expect("open scheduler db");
    let worker_state: String = conn
        .query_row(
            "SELECT state FROM orch_approvals WHERE id='appr_worker_test'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(worker_state, "pending");
    assert_eq!(host.shutdown().code(), Some(0));
}
