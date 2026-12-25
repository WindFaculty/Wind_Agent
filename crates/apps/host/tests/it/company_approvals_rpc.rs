#![cfg(windows)]

//! Review escalation approvals over the real API v4 surface: deciding a
//! company approval merges or discards the parked worktree, removes the
//! entry, and workspace filtering is verified against HostState.

use crate::common;

use std::{
    fs,
    path::{Path, PathBuf},
};

use common::company::{seed_escalation, seed_task};
use common::v4::Client;
use common::{ProfileFixture, sha256_hex};
use serde_json::{Value, json};
use windagent_company_api::TaskState;
use windagent_disk::ProfileRoot;
use windagent_run::WorktreeRow;
use windagent_runtime_host::orchestration::approvals::background_approval_id;
use windagent_runtime_host::work::WorkStore;
use windagent_runtime_host::{base::paths::HostPaths, scheduler, state::HostState, workspace};
use windagent_scm_api::WorktreeState;
use windagent_testkit::git_repo;
use windagent_types::{Profile, WorkspaceId};

fn store_for(profile: &ProfileFixture) -> WorkStore {
    WorkStore::open(&ProfileRoot::new(profile.root().to_path_buf()).work_db())
        .expect("open scheduler store")
}

fn spawn_client(profile: &ProfileFixture) -> Client {
    profile.write_catalog_no_auth(&[]);
    let (client, _) = Client::open(profile);
    client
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

fn task_state(client: &mut Client, work_id: &str) -> String {
    let result = client.call("company.task.list", json!({ "goal_id": "goal-1" }));
    result["items"]
        .as_array()
        .and_then(|tasks| {
            tasks
                .iter()
                .find(|task| task["task_id"] == work_id)
                .and_then(|task| task["state"].as_str())
        })
        .unwrap_or("missing")
        .to_string()
}

fn pending_approvals(client: &mut Client) -> Vec<Value> {
    let listed = client.call("approval.list", json!({ "state": "pending" }));
    listed["items"].as_array().cloned().unwrap_or_default()
}

#[test]
fn company_approval_allow_merges_once_and_clears_entry() {
    let profile = ProfileFixture::new();
    let mut client = spawn_client(&profile);
    let repo = git_repo(&[("README.md", "base\n")]);
    let workspace_id = client.open_workspace(repo.path());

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
    let approval_id =
        background_approval_id("company-review-work-1", None, "company-review-review-1");
    let pending = pending_approvals(&mut client);
    assert_eq!(pending.len(), 1, "{pending:?}");
    assert_eq!(
        pending[0]["approval_id"],
        approval_id.as_str(),
        "{pending:?}"
    );
    assert_eq!(task_state(&mut client, "work-1"), "review");

    client.call(
        "approval.decide",
        json!({
            "approval_id": approval_id,
            "decision": "allow",
        }),
    );
    assert_eq!(
        fs::read_to_string(repo.path().join("merged.txt")).expect("merged file"),
        "merged once\n"
    );
    assert_eq!(task_state(&mut client, "work-1"), "done");
    assert!(!worktree.exists(), "worktree discarded after merge");
    let pending = pending_approvals(&mut client);
    assert_eq!(pending.len(), 0, "{pending:?}");

    // The entry is gone: a second decide reports approval_expired and an unknown id is not_found.
    let again = client.error(
        "approval.decide",
        json!({
            "approval_id": approval_id,
            "decision": "allow",
        }),
    );
    assert_eq!(again["code"], "approval_expired", "{again}");
    let unknown = client.error(
        "approval.decide",
        json!({
            "approval_id": "apr_unknown_key",
            "decision": "allow",
        }),
    );
    assert_eq!(unknown["code"], "not_found", "{unknown}");
    client.close();
}

#[test]
fn company_approval_deny_fails_work_and_discards_worktree() {
    let profile = ProfileFixture::new();
    let mut client = spawn_client(&profile);
    let repo = git_repo(&[("README.md", "base\n")]);
    let workspace_id = client.open_workspace(repo.path());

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

    let pending = pending_approvals(&mut client);
    assert_eq!(pending.len(), 1, "{pending:?}");
    let approval_id = pending[0]["approval_id"]
        .as_str()
        .expect("approval id")
        .to_string();
    client.call(
        "approval.decide",
        json!({
            "approval_id": approval_id,
            "decision": "deny",
        }),
    );
    assert_eq!(task_state(&mut client, "work-1"), "failed");
    assert!(!repo.path().join("rejected.txt").exists());
    assert!(!worktree.exists(), "worktree discarded on deny");
    let pending = pending_approvals(&mut client);
    assert_eq!(pending.len(), 0, "{pending:?}");
    assert_eq!(
        store.runs().get_worktree("wt-deny").unwrap().unwrap().state,
        WorktreeState::Discarded
    );
    client.close();
}

/// `approval.list` in API v4 filters by state and session, not by workspace;
/// workspace filtering of company approvals is verified directly against HostState.
#[tokio::test(flavor = "multi_thread")]
async fn approvals_list_filters_company_approvals_by_workspace() {
    let profile = ProfileFixture::new();
    let root = profile.root();
    let paths = HostPaths::new(
        Profile::Dev,
        root.join("config"),
        root.join("data"),
        root.join("logs"),
    )
    .expect("host paths");
    let state = HostState::new(paths).expect("host state");
    let first_repo = git_repo(&[("one.txt", "one\n")]);
    let second_repo = git_repo(&[("two.txt", "two\n")]);
    let first_ws_id = workspace::ops::open(&state, &first_repo.path().to_string_lossy())
        .await
        .expect("open first workspace")
        .workspace_id;
    let second_ws_id = workspace::ops::open(&state, &second_repo.path().to_string_lossy())
        .await
        .expect("open second workspace")
        .workspace_id;

    seed_escalation(&state.work, "key-ws-1", "work-1", Some(&first_ws_id));
    seed_escalation(&state.work, "key-ws-2", "work-2", Some(&second_ws_id));
    seed_escalation(&state.work, "key-anywhere", "work-3", None);

    let keys = |workspace_id: Option<&WorkspaceId>| -> Vec<String> {
        scheduler::ops::waiting_approvals(&state, workspace_id)
            .expect("waiting approvals")
            .into_iter()
            .map(|entry| entry.action_key)
            .collect()
    };
    assert_eq!(keys(Some(&first_ws_id)), vec!["key-ws-1"]);
    assert_eq!(keys(Some(&second_ws_id)), vec!["key-ws-2"]);
    let mut all: Vec<String> = keys(None);
    all.sort();
    assert_eq!(all, vec!["key-anywhere", "key-ws-1", "key-ws-2"], "{all:?}");
    state.shutdown().await;
}

#[test]
fn merge_failure_marks_company_approval_denied_with_reason() {
    let profile = ProfileFixture::new();
    let mut client = spawn_client(&profile);
    let repo = git_repo(&[("README.md", "base\n")]);
    let workspace_id = client.open_workspace(repo.path());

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

    let pending = pending_approvals(&mut client);
    assert_eq!(pending.len(), 1, "{pending:?}");
    let approval_id = pending[0]["approval_id"]
        .as_str()
        .expect("approval id")
        .to_string();
    let decided = client.error(
        "approval.decide",
        json!({
            "approval_id": approval_id,
            "decision": "allow",
        }),
    );
    assert_eq!(decided["code"], "internal", "{decided}");
    assert_eq!(task_state(&mut client, "work-1"), "failed");
    let pending = pending_approvals(&mut client);
    assert_eq!(pending.len(), 0, "{pending:?}");
    {
        let conn = rusqlite::Connection::open(profile.root().join("data-v4").join("work.db"))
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
    client.close();
}

#[test]
fn unified_inbox_lists_worker_and_company_approvals_with_distinct_shapes() {
    let profile = ProfileFixture::new();
    let mut client = spawn_client(&profile);
    let repo = git_repo(&[("README.md", "base\n")]);
    let workspace_id = client.open_workspace(repo.path());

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
        let conn = rusqlite::Connection::open(profile.root().join("data-v4").join("work.db"))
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

    let worker_approval_id = background_approval_id("run_w", Some("disp-w"), "worker-key");
    let company_approval_id =
        background_approval_id("company-review-work-1", None, "company-review-review-1");
    let entries = pending_approvals(&mut client);
    assert_eq!(entries.len(), 2, "{entries:?}");
    let worker = entries
        .iter()
        .find(|entry| entry["approval_id"] == worker_approval_id.as_str())
        .expect("worker entry");
    assert_eq!(worker["source"]["worker_id"], "disp-w", "{worker}");
    assert_eq!(
        worker["source"]["orchestration_run_id"], "run_w",
        "{worker}"
    );
    assert!(worker["source"]["run_id"].is_null(), "{worker}");
    assert_eq!(worker["created_ms"], 10, "{worker}");
    let company = entries
        .iter()
        .find(|entry| entry["approval_id"] == company_approval_id.as_str())
        .expect("company entry");
    assert_eq!(company["category"], "merge", "{company}");
    assert_eq!(
        company["source"]["run_id"], "company-review-work-1",
        "{company}"
    );
    assert!(company["source"]["worker_id"].is_null(), "{company}");
    assert!(
        company["source"]["orchestration_run_id"].is_null(),
        "{company}"
    );
    assert!(
        company["summary"]
            .as_str()
            .unwrap_or_default()
            .contains("Review escalated for task work-1"),
        "{company}"
    );

    // Deciding the company approval leaves the worker approval pending.
    client.call(
        "approval.decide",
        json!({
            "approval_id": company_approval_id,
            "decision": "allow",
        }),
    );
    let entries = pending_approvals(&mut client);
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(
        entries[0]["approval_id"],
        worker_approval_id.as_str(),
        "{entries:?}"
    );
    let conn = rusqlite::Connection::open(profile.root().join("data-v4").join("work.db"))
        .expect("open scheduler db");
    let worker_state: String = conn
        .query_row(
            "SELECT state FROM orch_approvals WHERE id='appr_worker_test'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(worker_state, "pending");
    client.close();
}
