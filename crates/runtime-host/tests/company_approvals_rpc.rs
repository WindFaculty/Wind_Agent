#![cfg(windows)]

//! Phase-5 review escalation approvals over the real RPC surface: deciding a
//! company approval merges or discards the parked worktree, removes the
//! entry, and `approvals/list` filters company approvals by workspace.

mod common;

use std::{
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
};

use common::{HostProcess, ProfileFixture, error_code, sha256_hex};
use serde_json::json;
use windagent_protocol::v3::{
    ApprovalEntry, CompanyTask, CompanyTaskId, DepartmentId, EmployeeId, Goal, GoalId, GoalState,
    PermissionCategory, RunId, SafeU64, TaskKind, TaskState, WorkspaceId, WorktreeState,
};
use windagent_runtime_host::scheduler::WorktreeRow;
use windagent_runtime_host::scheduler::store::SchedulerStore;
use windagent_store::ProfileRoot;

fn git_repo(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("repo temp");
    let root = dir.path();
    for (path, content) in files {
        let target = root.join(path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).expect("fixture dir");
        }
        fs::write(&target, content).expect("fixture file");
    }
    let run = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .creation_flags(0x08000000)
            .args(args)
            .current_dir(root)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .status()
            .expect("git");
        assert!(status.success(), "git {args:?} failed");
    };
    run(&["init", "--quiet"]);
    run(&["add", "."]);
    run(&["commit", "--quiet", "-m", "init"]);
    dir
}

fn store_for(profile: &ProfileFixture) -> SchedulerStore {
    SchedulerStore::open(&ProfileRoot::new(profile.root().to_path_buf()).schedules_path())
        .expect("open scheduler store")
}

fn spawn_host(profile: &ProfileFixture) -> HostProcess {
    profile.write_catalog(&[]);
    let mut host = HostProcess::spawn(profile);
    host.initialize();
    host
}

/// PH22: enables company.orchestration_core, which runs the one-way migration
/// on the fixtures seeded so far.
fn enable_core(host: &mut HostProcess) {
    let mut settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    let object = settings.as_object_mut().expect("settings object");
    let company = object
        .entry("company".to_string())
        .or_insert_with(|| json!({}));
    company["enabled"] = json!(true);
    company["orchestration_core"] = json!(true);
    let saved = host.request("settings/update", json!({ "settings": settings }));
    assert!(saved.get("error").is_none(), "{saved}");
}

fn work_task(id: &str, worktree_id: &str) -> CompanyTask {
    CompanyTask {
        id: CompanyTaskId::from(id),
        project_id: None,
        goal_id: GoalId::from("goal-1"),
        parent_id: None,
        kind: TaskKind::Work,
        title: format!("Task {id}"),
        brief: "do the work".to_string(),
        acceptance: vec!["it works".to_string()],
        assignee: Some(EmployeeId::from("eng-1")),
        department_id: Some(DepartmentId::from("eng")),
        state: TaskState::Review,
        depends_on: Vec::new(),
        checkout: None,
        review_of: None,
        worktree_id: Some(worktree_id.to_string()),
        changeset_id: None,
        review: None,
        attempt: SafeU64::new(1),
        created_ms: SafeU64::new(1),
        updated_ms: SafeU64::new(1),
    }
}

fn escalation_entry(action_key: &str, work_id: &str) -> ApprovalEntry {
    ApprovalEntry {
        run_id: RunId::from(format!("company-review-{work_id}")),
        session_id: None,
        schedule_id: None,
        category: PermissionCategory::ExternalAgent,
        reason: format!("Review escalated for task {work_id}"),
        details: "stuck".to_string(),
        action_key: action_key.to_string(),
        since_at_ms: SafeU64::new(1),
        dispatch_id: None,
        task_id: Some(CompanyTaskId::from(format!("review-{work_id}"))),
        review_of: Some(CompanyTaskId::from(work_id)),
        requested_by: Some(EmployeeId::from("reviewer")),
    }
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
    store: &SchedulerStore,
    workspace_id: &str,
    worktree_id: &str,
    path: &Path,
    work_id: &str,
    action_key: &str,
) {
    let workspace = WorkspaceId::from(workspace_id);
    store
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
    store.insert_task(&work_task(work_id, worktree_id)).unwrap();
    if store.get_goal(&GoalId::from("goal-1")).unwrap().is_none() {
        store
            .insert_goal(&Goal {
                id: GoalId::from("goal-1"),
                parent_id: None,
                title: "Goal".to_string(),
                statement: "Statement".to_string(),
                done_criteria: Vec::new(),
                owner: "owner".to_string(),
                state: GoalState::Active,
                created_ms: SafeU64::new(1),
                updated_ms: SafeU64::new(1),
            })
            .unwrap();
    }
    store
        .insert_company_approval(&escalation_entry(action_key, work_id), Some(&workspace))
        .unwrap();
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

fn company_approval_allow_merges_once_and_clears_entry_mode(core: bool) {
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
    if core {
        enable_core(&mut host);
    }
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

fn company_approval_deny_fails_work_and_discards_worktree_mode(core: bool) {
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
    if core {
        enable_core(&mut host);
    }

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
        store.get_worktree("wt-deny").unwrap().unwrap().state,
        WorktreeState::Discarded
    );
    assert_eq!(host.shutdown().code(), Some(0));
}

fn approvals_list_filters_company_approvals_by_workspace_mode(core: bool) {
    let profile = ProfileFixture::new();
    let mut host = spawn_host(&profile);
    let first_repo = git_repo(&[("one.txt", "one\n")]);
    let second_repo = git_repo(&[("two.txt", "two\n")]);
    let first_ws = host.open_workspace(first_repo.path());
    let second_ws = host.open_workspace(second_repo.path());

    let store = store_for(&profile);
    let first_ws_id = WorkspaceId::from(first_ws.as_str());
    let second_ws_id = WorkspaceId::from(second_ws.as_str());
    store
        .insert_company_approval(&escalation_entry("key-ws-1", "work-1"), Some(&first_ws_id))
        .unwrap();
    store
        .insert_company_approval(&escalation_entry("key-ws-2", "work-2"), Some(&second_ws_id))
        .unwrap();
    store
        .insert_company_approval(&escalation_entry("key-legacy", "work-legacy"), None)
        .unwrap();
    if core {
        enable_core(&mut host);
    }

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
    assert_eq!(all, vec!["key-legacy", "key-ws-1", "key-ws-2"], "{all:?}");
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn company_approval_allow_merges_once_and_clears_entry() {
    for core in [false, true] {
        company_approval_allow_merges_once_and_clears_entry_mode(core);
    }
}

#[test]
fn company_approval_deny_fails_work_and_discards_worktree() {
    for core in [false, true] {
        company_approval_deny_fails_work_and_discards_worktree_mode(core);
    }
}

#[test]
fn approvals_list_filters_company_approvals_by_workspace() {
    for core in [false, true] {
        approvals_list_filters_company_approvals_by_workspace_mode(core);
    }
}
