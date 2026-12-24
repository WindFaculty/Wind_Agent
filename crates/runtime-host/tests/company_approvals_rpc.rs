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
    ApprovalEntry, BackgroundSettings, Budget, BudgetPeriod, BudgetScope, CompanySettings,
    CompanyTask, CompanyTaskId, DepartmentId, EmployeeId, Goal, GoalId, GoalState,
    OrchestrationSettings, PermissionCategory, RunId, SafeU64, TaskKind, TaskState, WorkspaceId,
    WorktreeState,
};
use windagent_runtime_host::scheduler::WorktreeRow;
use windagent_runtime_host::scheduler::company_orch::ensure_migrated;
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

fn write_settings_file(profile: &ProfileFixture, core: bool) {
    let mut settings = windagent_runtime_host::base::settings::default_settings();
    settings.background = Some(BackgroundSettings::default());
    settings.budgets = vec![Budget {
        id: "bg".to_string(),
        scope: BudgetScope::Background,
        provider_id: None,
        scope_id: None,
        period: BudgetPeriod::Month,
        limit_usd: "100".to_string(),
    }];
    settings.orchestration = Some(OrchestrationSettings {
        enabled: true,
        min_free_disk_gb: SafeU64::new(0),
        ..OrchestrationSettings::default()
    });
    settings.company = Some(CompanySettings {
        enabled: true,
        orchestration_core: core,
        require_background_budget: true,
        ..CompanySettings::default()
    });
    let config = profile.root().join("config");
    fs::create_dir_all(&config).expect("config dir");
    fs::write(
        config.join("settings.json"),
        serde_json::to_string(&settings).expect("settings json"),
    )
    .expect("write settings.json");
}

fn set_core_flag(host: &mut HostProcess, core: bool) {
    let mut settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    let object = settings.as_object_mut().expect("settings object");
    let company = object
        .entry("company".to_string())
        .or_insert_with(|| json!({}));
    company["enabled"] = json!(true);
    company["orchestration_core"] = json!(core);
    let saved = host.request("settings/update", json!({ "settings": settings }));
    assert!(saved.get("error").is_none(), "{saved}");
}

#[test]
fn core_disabled_after_migration_hides_legacy_and_returns_lifecycle_conflict_with_message() {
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
    enable_core(&mut host);
    // The approval now lives in orch_approvals; a later stale legacy row must
    // not be shown once the migration marker is applied.
    store
        .insert_company_approval(&escalation_entry("stale-legacy", "work-stale"), None)
        .unwrap();

    set_core_flag(&mut host, false);
    let listed = host.request("approvals/list", json!({}));
    let keys: Vec<String> = listed["result"]["approvals"]
        .as_array()
        .expect("approvals")
        .iter()
        .map(|entry| entry["action_key"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(keys, vec!["company-review-review-1"], "{listed}");

    let blocked = host.request(
        "approvals/decide",
        json!({
            "run_id": "company-review-work-1",
            "action_key": "company-review-review-1",
            "decision": "allow",
        }),
    );
    assert_eq!(error_code(&blocked), "lifecycle_conflict", "{blocked}");
    let message = blocked["error"]["message"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(
        message.contains("company.orchestration_core") && message.contains("rollback"),
        "lifecycle_conflict must explain why: {blocked}"
    );
    {
        let conn =
            rusqlite::Connection::open(profile.root().join("usage").join("schedules.sqlite"))
                .expect("open scheduler db");
        let work_state: String = conn
            .query_row(
                "SELECT company_state FROM orch_company_task_meta \
                 WHERE company_task_id='work-1' AND is_current=1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(work_state, "review", "blocked decide must not touch work");
    }
    let listed = host.request("approvals/list", json!({}));
    assert_eq!(
        listed["result"]["approvals"].as_array().map(Vec::len),
        Some(1),
        "{listed}"
    );

    // Re-enabling the core lets the same approval be decided.
    set_core_flag(&mut host, true);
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
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn core_merge_failure_marks_company_approval_denied_with_reason() {
    let profile = ProfileFixture::new();
    let mut host = spawn_host(&profile);
    let repo = git_repo(&[("README.md", "base\n")]);
    let workspace_id = host.open_workspace(repo.path());

    let store = store_for(&profile);
    let workspace = WorkspaceId::from(workspace_id.as_str());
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
    // Worktree "wt-missing" has no registry row, so the merge fails.
    store
        .insert_task(&work_task("work-1", "wt-missing"))
        .unwrap();
    store
        .insert_company_approval(
            &escalation_entry("company-review-review-1", "work-1"),
            Some(&workspace),
        )
        .unwrap();
    enable_core(&mut host);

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
fn startup_backfills_approvals_for_previously_migrated_ph22_database() {
    let profile = ProfileFixture::new();
    write_settings_file(&profile, true);
    let root = ProfileRoot::new(profile.root().to_path_buf());
    {
        let store = SchedulerStore::open(&root.schedules_path()).unwrap();
        let workspace = WorkspaceId::from("ws-startup");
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
        let mut task = work_task("work-1", "wt-unused");
        task.worktree_id = None;
        store.insert_task(&task).unwrap();
        store
            .insert_company_approval(
                &escalation_entry("company-review-review-1", "work-1"),
                Some(&workspace),
            )
            .unwrap();
        ensure_migrated(&store, &root, Some(&workspace)).unwrap();
    }
    // Simulate the previous PH22 version: main marker applied, approvals
    // sub-marker missing, legacy table still holding the row.
    {
        let conn = rusqlite::Connection::open(root.schedules_path()).unwrap();
        conn.execute(
            "DELETE FROM company_orch_migration WHERE id='orch_approvals'",
            [],
        )
        .unwrap();
        conn.execute("DELETE FROM orch_approvals WHERE kind='company_review'", [])
            .unwrap();
    }

    profile.write_catalog(&[]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let listed = host.request("approvals/list", json!({}));
    let entries = listed["result"]["approvals"].as_array().expect("approvals");
    assert_eq!(entries.len(), 1, "{listed}");
    assert_eq!(entries[0]["action_key"], "company-review-review-1");
    assert_eq!(entries[0]["review_of"], "work-1");
    assert_eq!(entries[0]["requested_by"], "reviewer");
    let backups: Vec<String> = fs::read_dir(root.backups_dir())
        .expect("backups dir")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("company-orch-approvals-"))
        .collect();
    assert_eq!(
        backups.len(),
        1,
        "startup backfill must take a backup: {backups:?}"
    );
    {
        let conn = rusqlite::Connection::open(root.schedules_path()).unwrap();
        let status: String = conn
            .query_row(
                "SELECT status FROM company_orch_migration WHERE id='orch_approvals'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(status, "applied");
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
    let tasks = host.request("company/task/list", json!({}));
    let work = tasks["result"]["tasks"]
        .as_array()
        .and_then(|tasks| tasks.iter().find(|task| task["id"] == "work-1"))
        .cloned()
        .expect("work task");
    assert_eq!(work["state"], "failed", "{work}");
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
    enable_core(&mut host);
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

#[test]
fn rollback_restores_legacy_company_approvals_after_migration() {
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
    drop(store);
    enable_core(&mut host);
    let listed = host.request("approvals/list", json!({ "workspace_id": workspace_id }));
    assert_eq!(
        listed["result"]["approvals"].as_array().map(Vec::len),
        Some(1),
        "{listed}"
    );

    let scheduled = host.request("company/orchestration_core.rollback", json!({}));
    assert!(scheduled.get("error").is_none(), "{scheduled}");
    assert_eq!(scheduled["result"]["restart_required"], true, "{scheduled}");
    assert_eq!(host.shutdown().code(), Some(0));
    let marker = profile
        .root()
        .join("config")
        .join("company-orch-restore.json");
    assert!(
        marker.is_file(),
        "rollback marker must exist before restart"
    );

    // Restart restores the backup: the old company_approvals row is back and
    // the legacy path decides it.
    let mut host = spawn_host(&profile);
    assert!(
        !marker.exists(),
        "restore marker must be consumed on restart"
    );
    let listed = host.request("approvals/list", json!({ "workspace_id": workspace_id }));
    let entries = listed["result"]["approvals"].as_array().expect("approvals");
    assert_eq!(entries.len(), 1, "{listed}");
    assert_eq!(entries[0]["action_key"], "company-review-review-1");
    assert!(entries[0]["dispatch_id"].is_null(), "{listed}");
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
    let listed = host.request("approvals/list", json!({}));
    assert_eq!(
        listed["result"]["approvals"].as_array().map(Vec::len),
        Some(0),
        "{listed}"
    );
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn startup_backfills_approvals_when_core_flag_off_and_decide_is_lifecycle_conflict() {
    let profile = ProfileFixture::new();
    write_settings_file(&profile, false);
    let root = ProfileRoot::new(profile.root().to_path_buf());
    let workspace = WorkspaceId::from("ws-off");
    {
        let store = SchedulerStore::open(&root.schedules_path()).unwrap();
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
        let mut task = work_task("work-1", "wt-unused");
        task.worktree_id = None;
        store.insert_task(&task).unwrap();
        store
            .insert_company_approval(
                &escalation_entry("company-review-review-1", "work-1"),
                Some(&workspace),
            )
            .unwrap();
        ensure_migrated(&store, &root, Some(&workspace)).unwrap();
    }
    {
        let conn = rusqlite::Connection::open(root.schedules_path()).unwrap();
        conn.execute(
            "DELETE FROM company_orch_migration WHERE id='orch_approvals'",
            [],
        )
        .unwrap();
        conn.execute("DELETE FROM orch_approvals WHERE kind='company_review'", [])
            .unwrap();
    }

    profile.write_catalog(&[]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let listed = host.request("approvals/list", json!({}));
    let entries = listed["result"]["approvals"].as_array().expect("approvals");
    assert_eq!(entries.len(), 1, "{listed}");
    assert_eq!(entries[0]["action_key"], "company-review-review-1");
    let backups: Vec<String> = fs::read_dir(root.backups_dir())
        .expect("backups dir")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("company-orch-approvals-"))
        .collect();
    assert_eq!(backups.len(), 1, "{backups:?}");
    let decided = host.request(
        "approvals/decide",
        json!({
            "run_id": "company-review-work-1",
            "action_key": "company-review-review-1",
            "decision": "allow",
        }),
    );
    assert_eq!(error_code(&decided), "lifecycle_conflict", "{decided}");
    let message = decided["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains("company.orchestration_core"), "{decided}");
    assert_eq!(host.shutdown().code(), Some(0));
}
