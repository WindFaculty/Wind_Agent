#![cfg(any())]
//! U22 (PH22): one-way migration of legacy company tasks into the
//! orchestration core, with backup, idempotency, refusal on active claims,
//! rollback on error and restore from backup.

use std::fs;

use windagent_company_api::{
    CompanyTask, Department, Goal, GoalState, Project, ProjectState, ReviewVerdict,
    ReviewedCriterion, TaskCheckout, TaskKind, TaskReview, TaskState,
};
use windagent_orchestration_api::{OrchTaskKind, OrchTaskState};
use windagent_policy_api::PermissionCategory;
use windagent_run_api::ApprovalEntry;
use windagent_runtime_host::scheduler::company_orch::{
    ApprovalsMigrationOutcome, MigrationOutcome, ensure_approvals_migrated, ensure_migrated,
    list_company_tasks,
};
use windagent_runtime_host::work::WorkStore;
use windagent_store::ProfileRoot;
use windagent_types::{
    ChangeSetId, CompanyTaskId, DepartmentId, EmployeeId, GoalId, ModelId, ModelRef, ProjectId,
    ProviderId, RunId, SafeU64, WorkspaceId,
};

fn stamp(value: u64) -> SafeU64 {
    SafeU64::new(value)
}

fn task(id: &str, kind: TaskKind, state: TaskState) -> CompanyTask {
    CompanyTask {
        id: CompanyTaskId::from(id),
        project_id: Some(ProjectId::from("proj-1")),
        goal_id: GoalId::from("goal-1"),
        parent_id: None,
        kind,
        title: format!("Task {id}"),
        brief: format!("brief {id}"),
        acceptance: vec!["works".to_string()],
        assignee: Some(EmployeeId::from("eng-1")),
        department_id: Some(DepartmentId::from("eng")),
        state,
        depends_on: Vec::new(),
        checkout: None,
        review_of: None,
        worktree_id: None,
        changeset_id: None,
        review: None,
        attempt: SafeU64::new(0),
        created_ms: stamp(100),
        updated_ms: stamp(100),
    }
}

fn review(verdict: ReviewVerdict) -> TaskReview {
    TaskReview {
        reviewer: EmployeeId::from("reviewer"),
        reviewer_model: Some(ModelRef {
            provider_id: ProviderId::from("mock"),
            model_id: ModelId::from("mock"),
        }),
        verdict,
        criteria: vec![ReviewedCriterion {
            criterion: "works".to_string(),
            met: verdict == ReviewVerdict::Approved,
            evidence: "test".to_string(),
        }],
        blocking: if verdict == ReviewVerdict::Approved {
            Vec::new()
        } else {
            vec!["fix it".to_string()]
        },
        non_blocking: Vec::new(),
        decided_ms: stamp(200),
    }
}

fn seed_org(store: &WorkStore) {
    store
        .upsert_department(&Department {
            id: DepartmentId::from("eng"),
            name: "Engineering".to_string(),
            parent_id: None,
            path: "eng".to_string(),
            enabled: true,
        })
        .unwrap();
    store
        .upsert_department(&Department {
            id: DepartmentId::from("review"),
            name: "Review".to_string(),
            parent_id: None,
            path: "review".to_string(),
            enabled: true,
        })
        .unwrap();
    store
        .insert_goal(&Goal {
            id: GoalId::from("goal-1"),
            parent_id: None,
            title: "Ship it".to_string(),
            statement: "Deliver".to_string(),
            done_criteria: vec!["done".to_string()],
            owner: "owner".to_string(),
            state: GoalState::Active,
            created_ms: stamp(1),
            updated_ms: stamp(1),
        })
        .unwrap();
    store
        .upsert_project(&Project {
            id: ProjectId::from("proj-1"),
            goal_id: GoalId::from("goal-1"),
            name: "Ship it".to_string(),
            instructions_path: String::new(),
            state: ProjectState::Active,
        })
        .unwrap();
    store
        .schedules()
        .insert(&windagent_schedule::ScheduleRow {
            id: windagent_types::ScheduleId::from("sched-company"),
            name: "Company: eng-1".to_string(),
            enabled: true,
            paused: false,
            trigger: windagent_schedule_api::ScheduleTrigger::Every {
                every_seconds: SafeU64::new(60),
            },
            workspace_id: windagent_types::WorkspaceId::from("ws-1"),
            prompt: "heartbeat".to_string(),
            model_ref: None,
            mode: windagent_session_api::SessionMode::Normal,
            isolation: windagent_run_api::RunIsolation::Worktree,
            delegate_agents: Vec::new(),
            mcp_servers: Vec::new(),
            per_run_max_turns: None,
            per_run_max_tokens: None,
            per_run_timeout_secs: None,
            next_run_at_ms: None,
            last_run_at_ms: None,
            last_outcome: None,
            run_count: 0,
            skipped_count: 0,
            created_at_ms: 1,
            updated_at_ms: 1,
            employee_id: Some(EmployeeId::from("eng-1")),
            task_kinds: vec![TaskKind::Work],
            policy: Default::default(),
            session_reuse: windagent_schedule_api::SessionReuse::Fresh,
            runs_today: 0,
            runs_day_key: None,
        })
        .unwrap();
}

fn sample_tasks() -> Vec<CompanyTask> {
    let mut ceo = task("task-ceo", TaskKind::Synthesis, TaskState::Done);
    ceo.assignee = Some(EmployeeId::from("ceo"));
    ceo.department_id = Some(DepartmentId::from("eng"));

    let mut ready = task("task-ready", TaskKind::Work, TaskState::Ready);
    ready.parent_id = Some(CompanyTaskId::from("task-ceo"));

    let backlog = task("task-backlog", TaskKind::Work, TaskState::Backlog);

    let blocked = task("task-blocked", TaskKind::Work, TaskState::Blocked);

    let mut done = task("task-done", TaskKind::Work, TaskState::Done);
    done.depends_on = vec![CompanyTaskId::from("task-ready")];
    done.changeset_id = Some(ChangeSetId::from("cs-1"));
    done.attempt = stamp(1);

    let mut failed = task("task-failed", TaskKind::Work, TaskState::Failed);
    failed.depends_on = vec![CompanyTaskId::from("task-ready")];

    let cancelled = task("task-cancelled", TaskKind::Work, TaskState::Cancelled);

    let mut review_wait = task("task-review-wait", TaskKind::Work, TaskState::Review);
    review_wait.depends_on = vec![CompanyTaskId::from("task-ready")];
    review_wait.worktree_id = Some("wt-1".to_string());
    review_wait.attempt = stamp(1);

    let mut review_task = task("task-review", TaskKind::Review, TaskState::Done);
    review_task.review_of = Some(CompanyTaskId::from("task-review-wait"));
    review_task.assignee = Some(EmployeeId::from("reviewer"));
    review_task.department_id = Some(DepartmentId::from("review"));
    review_task.review = Some(review(ReviewVerdict::ChangesRequested));

    let mut review_approved = task("task-review-approved", TaskKind::Review, TaskState::Done);
    review_approved.review_of = Some(CompanyTaskId::from("task-done"));
    review_approved.assignee = Some(EmployeeId::from("reviewer"));
    review_approved.department_id = Some(DepartmentId::from("review"));
    review_approved.review = Some(review(ReviewVerdict::Approved));

    // Ready but with an unmet dependency: orchestration state must be pending
    // while the company projection keeps `ready`.
    let mut ready_waiting = task("task-ready-waiting", TaskKind::Work, TaskState::Ready);
    ready_waiting.depends_on = vec![CompanyTaskId::from("task-blocked")];

    vec![
        ceo,
        ready,
        backlog,
        blocked,
        done,
        failed,
        cancelled,
        review_wait,
        review_task,
        review_approved,
        ready_waiting,
    ]
}

fn seed_tasks(store: &WorkStore) -> Vec<CompanyTask> {
    let tasks = sample_tasks();
    for task in &tasks {
        store.insert_task(task).unwrap();
    }
    tasks
}

fn open_store(root: &ProfileRoot) -> WorkStore {
    WorkStore::open(&root.schedules_path()).unwrap()
}

#[test]
fn migration_maps_tasks_deps_states_reviews_and_is_idempotent() {
    let temp = tempfile::tempdir().unwrap();
    let root = ProfileRoot::new(temp.path().to_path_buf());
    let store = open_store(&root);
    seed_org(&store);
    let before = seed_tasks(&store);
    let before_list = store.list_tasks(None, None).unwrap();

    let outcome = ensure_migrated(&store, &root, None).unwrap();
    let MigrationOutcome::Applied {
        backup_path,
        counts,
    } = outcome
    else {
        panic!("expected first migration to apply");
    };
    assert!(std::path::Path::new(&backup_path).is_file());
    assert_eq!(counts["tasks"], before.len());
    assert_eq!(counts["goals"], 1);
    assert_eq!(counts["reviews"], 2);

    // Backup opens and contains the original company rows.
    let backup_store = WorkStore::open(std::path::Path::new(&backup_path)).unwrap();
    assert_eq!(
        backup_store.list_tasks(None, None).unwrap().len(),
        before.len()
    );

    // One Run per goal, with coordinator placeholder (host creates the real
    // session at startup/ensure).
    let runs = store.list_orch_runs().unwrap();
    assert_eq!(runs.len(), 1);
    assert!(runs[0].objective.contains("Ship it"));

    // Company projection matches before/after.
    let after = list_company_tasks(&store, None, None).unwrap();
    assert_eq!(after.len(), before.len());
    for original in &before_list {
        let mapped = after
            .iter()
            .find(|task| task.id == original.id)
            .unwrap_or_else(|| panic!("missing migrated task {}", original.id));
        assert_eq!(mapped.kind, original.kind, "{}", original.id);
        assert_eq!(mapped.state, original.state, "{}", original.id);
        assert_eq!(mapped.depends_on, original.depends_on, "{}", original.id);
        assert_eq!(mapped.review, original.review, "{}", original.id);
        assert_eq!(mapped.review_of, original.review_of, "{}", original.id);
        assert_eq!(mapped.worktree_id, original.worktree_id, "{}", original.id);
        assert_eq!(
            mapped.changeset_id, original.changeset_id,
            "{}",
            original.id
        );
        assert_eq!(mapped.attempt, original.attempt, "{}", original.id);
        assert_eq!(mapped.title, original.title, "{}", original.id);
        assert_eq!(mapped.brief, original.brief, "{}", original.id);
        assert_eq!(mapped.assignee, original.assignee, "{}", original.id);
        assert_eq!(
            mapped.department_id, original.department_id,
            "{}",
            original.id
        );
        assert_eq!(mapped.project_id, original.project_id, "{}", original.id);
        assert_eq!(mapped.goal_id, original.goal_id, "{}", original.id);
        assert_eq!(mapped.parent_id, original.parent_id, "{}", original.id);
        assert_eq!(mapped.acceptance, original.acceptance, "{}", original.id);
    }

    // Orchestration rows: count, kinds, mapped deps, review dependency edge,
    // pending vs ready computation.
    let orch_tasks = store.list_orch_tasks(&runs[0].id, None).unwrap();
    assert_eq!(orch_tasks.len(), before.len());
    let orch_by_title: std::collections::HashMap<&str, _> = orch_tasks
        .iter()
        .map(|task| (task.title.as_str(), task))
        .collect();
    let orch_ready = orch_by_title["Task task-ready"];
    assert_eq!(orch_ready.kind, OrchTaskKind::Work);
    assert_eq!(orch_ready.state, OrchTaskState::Ready);
    let orch_done = orch_by_title["Task task-done"];
    assert_eq!(orch_done.state, OrchTaskState::Completed);
    assert_eq!(orch_done.deps.len(), 1);
    assert_eq!(orch_done.deps[0], orch_ready.id);
    let orch_backlog = orch_by_title["Task task-backlog"];
    assert_eq!(orch_backlog.state, OrchTaskState::Blocked);
    let orch_blocked = orch_by_title["Task task-blocked"];
    assert_eq!(orch_blocked.state, OrchTaskState::Blocked);
    let orch_failed = orch_by_title["Task task-failed"];
    assert_eq!(orch_failed.state, OrchTaskState::Failed);
    let orch_cancelled = orch_by_title["Task task-cancelled"];
    assert_eq!(orch_cancelled.state, OrchTaskState::Failed);
    let orch_review_wait = orch_by_title["Task task-review-wait"];
    assert_eq!(orch_review_wait.state, OrchTaskState::Completed);
    let orch_review = orch_by_title["Task task-review"];
    assert_eq!(orch_review.kind, OrchTaskKind::Review);
    assert!(
        orch_review.deps.contains(&orch_review_wait.id),
        "review task must depend on its work task"
    );
    let orch_review_approved = orch_by_title["Task task-review-approved"];
    assert_eq!(orch_review_approved.kind, OrchTaskKind::Review);
    let orch_ready_waiting = orch_by_title["Task task-ready-waiting"];
    assert_eq!(orch_ready_waiting.state, OrchTaskState::Pending);

    // Idempotent: a second run does nothing.
    let second = ensure_migrated(&store, &root, None).unwrap();
    assert_eq!(second, MigrationOutcome::AlreadyApplied);
    assert_eq!(store.list_orch_runs().unwrap().len(), 1);
    assert_eq!(
        list_company_tasks(&store, None, None).unwrap().len(),
        before.len()
    );
}

#[test]
fn migration_refuses_active_company_claims_and_runs() {
    let temp = tempfile::tempdir().unwrap();
    let root = ProfileRoot::new(temp.path().to_path_buf());
    let store = open_store(&root);
    seed_org(&store);
    let mut claimed = task("task-claimed", TaskKind::Work, TaskState::Claimed);
    claimed.checkout = Some(TaskCheckout {
        run_id: windagent_types::RunId::from("run-active"),
        employee_id: EmployeeId::from("eng-1"),
        claim_token: "tok".to_string(),
        lease_expires_at_ms: stamp(9_999),
    });
    store.insert_task(&claimed).unwrap();

    let error = ensure_migrated(&store, &root, None).unwrap_err();
    assert!(error.contains("lifecycle_conflict"), "{error}");
    assert!(error.contains("claimed/in_progress"), "{error}");
    assert!(store.list_orch_runs().unwrap().is_empty());
    // No backup was produced before the refusal.
    let backups = root.backups_dir();
    assert!(!backups.exists() || fs::read_dir(&backups).unwrap().next().is_none());
    assert_eq!(store.list_tasks(None, None).unwrap().len(), 1);
}

#[test]
fn migration_failure_rolls_back_and_keeps_old_tables() {
    let temp = tempfile::tempdir().unwrap();
    let root = ProfileRoot::new(temp.path().to_path_buf());
    let store = open_store(&root);
    seed_org(&store);
    seed_tasks(&store);
    // Orphan task pointing at a missing goal fails the transaction after the
    // valid rows were inserted inside it.
    let mut orphan = task("task-orphan", TaskKind::Work, TaskState::Ready);
    orphan.goal_id = GoalId::from("goal-missing");
    store.insert_task(&orphan).unwrap();

    let error = ensure_migrated(&store, &root, None).unwrap_err();
    assert!(error.contains("company_migration_orphan_task"), "{error}");
    // Transaction rolled back: no orchestration rows and old tables intact.
    assert!(store.list_orch_runs().unwrap().is_empty());
    assert_eq!(
        store.list_tasks(None, None).unwrap().len(),
        sample_tasks().len() + 1
    );
    // A backup was taken before the failed attempt.
    let backups: Vec<_> = fs::read_dir(root.backups_dir())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(backups.len(), 1);
    assert!(WorkStore::open(&backups[0]).is_ok());
}

#[test]
fn rollback_restores_backup_and_legacy_tables() {
    let temp = tempfile::tempdir().unwrap();
    let root = ProfileRoot::new(temp.path().to_path_buf());
    let store = open_store(&root);
    seed_org(&store);
    let before = seed_tasks(&store);
    let outcome = ensure_migrated(&store, &root, None).unwrap();
    let MigrationOutcome::Applied { backup_path, .. } = outcome else {
        panic!("expected migration");
    };
    drop(store);

    // Restore procedure: copy the backup over schedules.sqlite and drop WAL.
    let db = root.schedules_path();
    fs::copy(&backup_path, &db).unwrap();
    let _ = fs::remove_file(db.with_extension("sqlite-wal"));
    let _ = fs::remove_file(db.with_extension("sqlite-shm"));

    let restored = open_store(&root);
    assert_eq!(restored.list_orch_runs().unwrap().len(), 0);
    let tasks = restored.list_tasks(None, None).unwrap();
    assert_eq!(tasks.len(), before.len());
    // Marker is gone: the migration can run again on the restored DB.
    let rerun = ensure_migrated(&restored, &root, None).unwrap();
    assert!(matches!(rerun, MigrationOutcome::Applied { .. }));
}

#[test]
fn migration_prunes_old_backups_to_five_and_only_matching_names() {
    let temp = tempfile::tempdir().unwrap();
    let root = ProfileRoot::new(temp.path().to_path_buf());
    let store = open_store(&root);
    let backups = root.backups_dir();
    fs::create_dir_all(&backups).unwrap();
    for name in [
        "company-orch-1000.sqlite",
        "company-orch-1001.sqlite",
        "company-orch-1002.sqlite",
        "company-orch-1003.sqlite",
        "company-orch-1004.sqlite",
        "company-orch-1005.sqlite",
        "company-orch-1006-1.sqlite",
        "company-orch-note.sqlite",
        "company-orch-999.sqlite.bak",
        "other.sqlite",
    ] {
        fs::write(backups.join(name), b"x").unwrap();
    }
    fs::create_dir(backups.join("company-orch-1007.sqlite")).unwrap();

    let outcome = ensure_migrated(&store, &root, None).unwrap();
    let MigrationOutcome::Applied { backup_path, .. } = outcome else {
        panic!("expected migration");
    };
    assert!(std::path::Path::new(&backup_path).is_file());
    let matching: Vec<String> = fs::read_dir(&backups)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| {
            name.starts_with("company-orch-")
                && name.ends_with(".sqlite")
                && name != "company-orch-note.sqlite"
        })
        .collect();
    assert_eq!(matching.len(), 5, "{matching:?}");
    for kept in [
        "company-orch-1003.sqlite",
        "company-orch-1004.sqlite",
        "company-orch-1005.sqlite",
        "company-orch-1006-1.sqlite",
    ] {
        assert!(backups.join(kept).is_file(), "{kept}");
    }
    for removed in [
        "company-orch-1000.sqlite",
        "company-orch-1001.sqlite",
        "company-orch-1002.sqlite",
    ] {
        assert!(!backups.join(removed).exists(), "{removed}");
    }
    // Non-matching files and directories are never touched.
    for untouched in [
        "company-orch-note.sqlite",
        "company-orch-999.sqlite.bak",
        "other.sqlite",
    ] {
        assert!(backups.join(untouched).is_file(), "{untouched}");
    }
    assert!(backups.join("company-orch-1007.sqlite").is_dir());
}

fn sample_escalation_entry(work_id: &str, review_id: &str) -> ApprovalEntry {
    ApprovalEntry {
        run_id: RunId::from(format!("company-review-{review_id}")),
        session_id: None,
        schedule_id: None,
        category: PermissionCategory::ExternalAgent,
        reason: format!("Review escalated for task {work_id}"),
        details: "blocking note".to_string(),
        action_key: format!("company-review-{review_id}"),
        since_at_ms: stamp(321),
        dispatch_id: None,
        task_id: Some(CompanyTaskId::from(review_id)),
        review_of: Some(CompanyTaskId::from(work_id)),
        requested_by: Some(EmployeeId::from("reviewer")),
    }
}

#[test]
fn approvals_submigration_backfills_previously_migrated_db_with_backup_and_marker() {
    let temp = tempfile::tempdir().unwrap();
    let root = ProfileRoot::new(temp.path().to_path_buf());
    let store = open_store(&root);
    seed_org(&store);
    let before = seed_tasks(&store);
    let workspace = WorkspaceId::from("ws-1");
    let entry = sample_escalation_entry("task-review-wait", "task-review");
    store
        .insert_company_approval(&entry, Some(&workspace))
        .unwrap();

    let MigrationOutcome::Applied { counts, .. } = ensure_migrated(&store, &root, None).unwrap()
    else {
        panic!("expected main migration to apply");
    };
    assert_eq!(counts["tasks"], before.len());
    assert_eq!(counts["approvals"], 1);

    // Simulate a database migrated by the previous PH22 version: the main
    // marker is applied, the approvals sub-marker is missing and the legacy
    // approval row has not been moved yet (the old table is untouched).
    drop(store);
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
    let backups_before: Vec<_> = fs::read_dir(root.backups_dir())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(backups_before.len(), 1, "{backups_before:?}");

    let store = open_store(&root);
    let outcome = ensure_approvals_migrated(&store, &root).unwrap();
    let ApprovalsMigrationOutcome::Applied {
        backup_path,
        migrated,
    } = outcome
    else {
        panic!("expected approvals backfill to apply, got {outcome:?}");
    };
    assert_eq!(migrated, 1);
    let backup = std::path::Path::new(&backup_path);
    assert!(backup.is_file(), "backup must be written before migrating");
    assert!(
        backup
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("company-orch-approvals-"),
        "{backup_path}"
    );
    {
        let conn = rusqlite::Connection::open(backup).unwrap();
        let check: String = conn
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap();
        assert_eq!(check, "ok");
        let legacy: i64 = conn
            .query_row("SELECT COUNT(*) FROM company_approvals", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(legacy, 1);
    }

    let conn = rusqlite::Connection::open(root.schedules_path()).unwrap();
    let row = conn
        .query_row(
            "SELECT kind, run_id, task_id, review_of, requested_by, category, reason, details, \
             created_ms, workspace_id, tool, scope, scope_reason, state, message_id, dispatch_id, \
             schedule_id, session_id, decided_by, decided_ms \
             FROM orch_approvals WHERE action_key=?1",
            [entry.action_key.as_str()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, i64>(8)?,
                    row.get::<_, Option<String>>(9)?,
                    row.get::<_, String>(10)?,
                    row.get::<_, String>(11)?,
                    row.get::<_, Option<String>>(12)?,
                    row.get::<_, String>(13)?,
                    row.get::<_, Option<String>>(14)?,
                    row.get::<_, Option<String>>(15)?,
                    row.get::<_, Option<String>>(16)?,
                    row.get::<_, Option<String>>(17)?,
                    row.get::<_, Option<String>>(18)?,
                    row.get::<_, Option<i64>>(19)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(row.0, "company_review");
    assert_eq!(row.1, entry.run_id.as_str());
    assert_eq!(row.2.as_deref(), Some("task-review"));
    assert_eq!(row.3.as_deref(), Some("task-review-wait"));
    assert_eq!(row.4.as_deref(), Some("reviewer"));
    assert_eq!(row.5, "external_agent");
    assert_eq!(row.6, entry.reason);
    assert_eq!(row.7, "blocking note");
    assert_eq!(row.8, 321);
    assert_eq!(row.9.as_deref(), Some("ws-1"));
    assert_eq!(row.10, "company_review");
    assert_eq!(row.11, "human_only");
    assert_eq!(row.12.as_deref(), Some("company review escalation"));
    assert_eq!(row.13, "pending");
    assert_eq!(row.14, None, "company approval has no worker mail");
    assert_eq!(row.15, None, "company approval has no worker dispatch");
    assert_eq!(row.16, None);
    assert_eq!(row.17, None);
    assert_eq!(row.18, None);
    assert_eq!(row.19, None);

    // Legacy row stays as snapshot; sub-marker records the applied backfill.
    let legacy: i64 = conn
        .query_row("SELECT COUNT(*) FROM company_approvals", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(legacy, 1);
    let (status, marker_backup, counts_json): (String, String, String) = conn
        .query_row(
            "SELECT status, backup_path, counts_json FROM company_orch_migration \
             WHERE id='orch_approvals'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(status, "applied");
    assert_eq!(marker_backup, backup_path);
    let counts: serde_json::Value = serde_json::from_str(&counts_json).unwrap();
    assert_eq!(counts["approvals"], 1);
    drop(conn);

    // Idempotent: second call does nothing and creates no extra backup.
    assert_eq!(
        ensure_approvals_migrated(&store, &root).unwrap(),
        ApprovalsMigrationOutcome::AlreadyApplied
    );
    assert_eq!(
        ensure_migrated(&store, &root, None).unwrap(),
        MigrationOutcome::AlreadyApplied
    );
    let backups_after: Vec<_> = fs::read_dir(root.backups_dir())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(backups_after.len(), 2, "{backups_after:?}");
}

#[test]
fn approvals_submigration_failure_rolls_back_and_can_retry() {
    let temp = tempfile::tempdir().unwrap();
    let root = ProfileRoot::new(temp.path().to_path_buf());
    let store = open_store(&root);
    let workspace = WorkspaceId::from("ws-1");
    let entry = sample_escalation_entry("work-1", "review-1");
    store
        .insert_company_approval(&entry, Some(&workspace))
        .unwrap();
    ensure_migrated(&store, &root, None).unwrap();
    drop(store);

    {
        let conn = rusqlite::Connection::open(root.schedules_path()).unwrap();
        conn.execute(
            "DELETE FROM company_orch_migration WHERE id='orch_approvals'",
            [],
        )
        .unwrap();
        conn.execute("DELETE FROM orch_approvals WHERE kind='company_review'", [])
            .unwrap();
        // A pending company_review row with the same action_key makes the
        // backfill insert fail on the partial unique index.
        conn.execute(
            "INSERT INTO orch_approvals (id, kind, run_id, task_id, dispatch_id, session_id, \
             workspace_id, message_id, schedule_id, action_key, tool, category, reason, details, \
             action_summary, scope, scope_reason, judge_request_json, state, decide_token, \
             decided_by, decision_reason, judge_json, created_ms, decided_ms, consumed_ms, \
             review_of, requested_by) \
             VALUES ('appr_conflict', 'company_review', 'run-x', NULL, NULL, NULL, 'ws-1', NULL, \
             NULL, ?1, 'company_review', 'external_agent', 'conflict', 'conflict', 'conflict', \
             'human_only', NULL, NULL, 'pending', NULL, NULL, NULL, NULL, 1, NULL, NULL, NULL, NULL)",
            [entry.action_key.as_str()],
        )
        .unwrap();
    }

    let store = open_store(&root);
    let error = ensure_approvals_migrated(&store, &root).unwrap_err();
    assert!(
        error.contains("company_approvals_migration_insert_failed"),
        "{error}"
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
        assert_eq!(status, "failed");
        let company_rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM orch_approvals WHERE kind='company_review'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            company_rows, 1,
            "transaction rolled back the backfill insert"
        );
        let legacy: i64 = conn
            .query_row("SELECT COUNT(*) FROM company_approvals", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(legacy, 1);
        // The pre-migration backup exists and holds the legacy row.
        let backups: Vec<_> = fs::read_dir(root.backups_dir())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name().is_some_and(|name| {
                    name.to_string_lossy()
                        .starts_with("company-orch-approvals-")
                })
            })
            .collect();
        assert_eq!(backups.len(), 1, "{backups:?}");
        let backup_conn = rusqlite::Connection::open(&backups[0]).unwrap();
        let backup_legacy: i64 = backup_conn
            .query_row("SELECT COUNT(*) FROM company_approvals", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(backup_legacy, 1);
        conn.execute("DELETE FROM orch_approvals WHERE id='appr_conflict'", [])
            .unwrap();
    }

    // A failed attempt does not block a later retry once the conflict is gone.
    let outcome = ensure_approvals_migrated(&store, &root).unwrap();
    let ApprovalsMigrationOutcome::Applied { migrated, .. } = outcome else {
        panic!("expected retry to apply, got {outcome:?}");
    };
    assert_eq!(migrated, 1);
    assert_eq!(
        ensure_approvals_migrated(&store, &root).unwrap(),
        ApprovalsMigrationOutcome::AlreadyApplied
    );
}
