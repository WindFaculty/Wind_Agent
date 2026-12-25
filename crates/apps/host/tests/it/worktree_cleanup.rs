//! F17 (TASK-ORCH-017): worktree listing and guarded cleanup with temporary git
//! repositories. API v4 only offers the safe part, so this asks the host's own
//! functions.

use crate::common;

use std::path::{Path, PathBuf};

use common::in_process::InProcess;
use common::v4::Client;
use common::{ProfileFixture, WorkspaceFixture, error_code};
use serde_json::{Value, json};
use windagent_disk::ProfileRoot;
use windagent_orchestration_api::{
    OrchDispatch, OrchDispatchState, OrchIsolation, OrchRun, OrchTask, OrchTaskState, OrchWorker,
    OrchWorkerState,
};
use windagent_run::WorktreeRow;
use windagent_runtime_host::runs::cleanup;
use windagent_runtime_host::work::WorkStore;
use windagent_scm_api::WorktreeState;
use windagent_types::{OrchDispatchId, OrchRunId, OrchTaskId, RunId, SafeU64, SessionId};

fn request(client: &Client<InProcess>, what: &str, params: Value) -> Value {
    fn answer<T: serde::Serialize>(result: Result<T, windagent_types::ErrorCode>) -> Value {
        match result {
            Ok(result) => json!({ "result": result }),
            Err(code) => json!({ "error": { "data": code } }),
        }
    }
    let state = &client.host.state;
    client.host.runtime.block_on(async {
        match what {
            "list" => {
                let params = serde_json::from_value(params).expect("list params");
                answer(cleanup::list_worktrees(state, params).await)
            }
            "preview" => {
                let params = serde_json::from_value(params).expect("preview params");
                answer(cleanup::preview_cleanup(state, params).await)
            }
            _ => {
                let params = serde_json::from_value(params).expect("apply params");
                answer(cleanup::apply_cleanup(state, params).await)
            }
        }
    })
}

fn git(dir: &Path, args: &[&str]) -> String {
    windagent_testkit::git::stdout_with_config(
        dir,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
        ],
        args,
    )
}

fn schedules_path(profile: &ProfileFixture) -> PathBuf {
    ProfileRoot::new(profile.root().to_path_buf()).work_db()
}

fn worktree_dir(profile: &ProfileFixture, id: &str) -> PathBuf {
    profile.root().join("worktrees").join(id)
}

fn add_worktree(repo: &Path, profile: &ProfileFixture, id: &str) -> PathBuf {
    let path = worktree_dir(profile, id);
    git(
        repo,
        &[
            "worktree",
            "add",
            "--detach",
            path.to_string_lossy().as_ref(),
            "HEAD",
        ],
    );
    path
}

#[allow(clippy::too_many_arguments)]
fn insert_row(
    store: &WorkStore,
    id: &str,
    path: &Path,
    state: WorktreeState,
    created_at_ms: i64,
    base_head_sha: &str,
    run_id: Option<&str>,
) {
    store
        .runs()
        .insert_worktree(&WorktreeRow {
            worktree_id: id.to_string(),
            run_id: run_id.map(RunId::from),
            workspace_id: None,
            path: path.to_string_lossy().into_owned(),
            base_head_sha: base_head_sha.to_string(),
            state,
            changeset_id: None,
            created_at_ms,
            finished_at_ms: None,
        })
        .unwrap();
}

fn entry<'a>(entries: &'a Value, id: &str) -> &'a Value {
    entries
        .as_array()
        .and_then(|list| list.iter().find(|entry| entry["worktree_id"] == id))
        .unwrap_or_else(|| panic!("missing worktree {id}: {entries}"))
}

#[test]
fn worktree_list_preview_and_apply_keep_unmerged_dirty_and_active_worktrees() {
    let profile = ProfileFixture::new();
    let workspace = WorkspaceFixture::new(&[
        ("README.md", "demo\n"),
        (".gitignore", "node_modules\ntarget/\n*.log\n"),
    ]);
    let repo = workspace.path();
    git(repo, &["init", "-q", "-b", "main"]);
    git(repo, &["add", "README.md", ".gitignore"]);
    git(repo, &["commit", "-q", "-m", "initial commit"]);
    let main_head = git(repo, &["rev-parse", "HEAD"]);
    std::fs::create_dir_all(profile.root().join("worktrees")).unwrap();
    // A big directory reachable only through a junction must not be counted.
    std::fs::create_dir_all(repo.join("node_modules")).unwrap();
    std::fs::write(
        repo.join("node_modules/big.bin"),
        vec![7u8; 2 * 1024 * 1024],
    )
    .unwrap();

    let day = 86_400_000i64;
    let now = windagent_clock::now_ms();
    let old = now - 10 * day;
    let young = now - 1_000;

    let path_clean = add_worktree(repo, &profile, "wt-clean");
    let path_dirty = add_worktree(repo, &profile, "wt-dirty");
    let path_ahead = add_worktree(repo, &profile, "wt-ahead");
    let path_active = add_worktree(repo, &profile, "wt-active");
    let path_new = add_worktree(repo, &profile, "wt-new");
    let path_run = add_worktree(repo, &profile, "wt-run");
    let path_inuse = add_worktree(repo, &profile, "wt-inuse");
    let path_dirty2 = add_worktree(repo, &profile, "wt-dirty2");
    let path_gone = worktree_dir(&profile, "wt-gone");

    // Content / state fixtures.
    // Ignored content so the worktree stays clean while contributing to size.
    std::fs::write(path_clean.join("clean.log"), vec![1u8; 100]).unwrap();
    std::fs::create_dir_all(path_clean.join("target/debug")).unwrap();
    std::fs::write(path_clean.join("target/debug/out"), vec![1u8; 512 * 1024]).unwrap();
    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &path_clean.join("node_modules").to_string_lossy(),
                &repo.join("node_modules").to_string_lossy(),
            ])
            .output()
            .expect("mklink");
        assert!(status.status.success(), "mklink /J failed");
    }
    std::fs::write(path_dirty.join("dirty.txt"), "uncommitted\n").unwrap();
    std::fs::write(path_ahead.join("ahead.txt"), "committed\n").unwrap();
    git(&path_ahead, &["add", "ahead.txt"]);
    git(
        &path_ahead,
        &["commit", "-q", "-m", "worktree ahead commit"],
    );

    let store = WorkStore::open(&schedules_path(&profile)).unwrap();
    insert_row(
        &store,
        "wt-clean",
        &path_clean,
        WorktreeState::Leftover,
        old,
        &main_head,
        None,
    );
    insert_row(
        &store,
        "wt-dirty",
        &path_dirty,
        WorktreeState::Leftover,
        old,
        &main_head,
        None,
    );
    insert_row(
        &store,
        "wt-ahead",
        &path_ahead,
        WorktreeState::Leftover,
        old,
        &main_head,
        None,
    );
    insert_row(
        &store,
        "wt-active",
        &path_active,
        WorktreeState::Leftover,
        old,
        &main_head,
        None,
    );
    insert_row(
        &store,
        "wt-new",
        &path_new,
        WorktreeState::Leftover,
        young,
        &main_head,
        None,
    );
    insert_row(
        &store,
        "wt-run",
        &path_run,
        WorktreeState::Leftover,
        old,
        &main_head,
        Some("run-x"),
    );
    insert_row(
        &store,
        "wt-inuse",
        &path_inuse,
        WorktreeState::Leftover,
        old,
        &main_head,
        None,
    );
    insert_row(
        &store,
        "wt-dirty2",
        &path_dirty2,
        WorktreeState::Leftover,
        old,
        &main_head,
        None,
    );
    insert_row(
        &store,
        "wt-gone",
        &path_gone,
        WorktreeState::Discarded,
        old,
        &main_head,
        None,
    );

    // An orchestration dispatch actively using wt-active keeps it in use.
    let run_id = OrchRunId::from("run_active");
    store
        .insert_orch_run(&OrchRun {
            id: run_id.clone(),
            objective: "active".into(),
            coordinator_session_id: SessionId::from("sess"),
            created_ms: SafeU64::new(1),
            updated_ms: SafeU64::new(1),
        })
        .unwrap();
    let task_id = OrchTaskId::from("task_active");
    store
        .insert_orch_task(&OrchTask {
            id: task_id.clone(),
            run_id: run_id.clone(),
            kind: Default::default(),
            parent_id: None,
            title: "active task".into(),
            spec: "spec".into(),
            deps: vec![],
            state: OrchTaskState::Dispatched,
            result: None,
            note: None,
            attempt: SafeU64::new(1),
            created_ms: SafeU64::new(1),
            updated_ms: SafeU64::new(1),
        })
        .unwrap();
    store
        .insert_orch_dispatch(&OrchDispatch {
            id: OrchDispatchId::from("disp_active"),
            run_id: run_id.clone(),
            task_id: task_id.clone(),
            retry_of: None,
            state: OrchDispatchState::Dispatched,
            worker: OrchWorker {
                agent: "internal".into(),
                model_ref: None,
                effort: None,
                kind: None,
                isolation: OrchIsolation::Worktree,
                worktree_id: Some("wt-active".into()),
                session_id: None,
                state: OrchWorkerState::Ready,
                last_error: None,
            },
            depth: SafeU64::new(1),
            outcome: None,
            summary: None,
            files_modified: vec![],
            changeset_id: None,
            created_ms: SafeU64::new(1),
            updated_ms: SafeU64::new(1),
        })
        .unwrap();
    drop(store);

    let host = Client::in_process(&profile);

    // ---- worktree/list ----
    let listed = request(&host, "list", json!({}));
    assert!(listed.get("error").is_none(), "{listed}");
    let entries = &listed["result"]["worktrees"];
    assert_eq!(entries.as_array().map(Vec::len), Some(9), "{listed}");

    let clean = entry(entries, "wt-clean");
    assert_eq!(clean["exists"], true);
    assert_eq!(clean["state"], "leftover");
    assert_eq!(clean["target_skipped"], true);
    assert!(
        clean["size_bytes"].as_u64().unwrap() < 512 * 1024,
        "{clean}"
    );
    assert!(clean["size_bytes"].as_u64().unwrap() >= 100, "{clean}");
    let clean_git = &clean["git"];
    assert_eq!(clean_git["head_sha"], main_head.as_str());
    assert!(clean_git["branch"].is_null(), "{clean_git}");
    assert_eq!(clean_git["dirty"], false);
    assert_eq!(clean_git["unmerged_commits"], 0);
    assert!(
        clean["age_ms"].as_u64().unwrap() >= 9 * day as u64,
        "{clean}"
    );

    let dirty = entry(entries, "wt-dirty");
    assert_eq!(dirty["git"]["dirty"], true);
    assert_eq!(dirty["git"]["untracked_files"], 1);
    let ahead = entry(entries, "wt-ahead");
    assert_eq!(ahead["git"]["unmerged_commits"], 1);
    assert_eq!(
        ahead["git"]["unmerged_subjects"],
        json!(["worktree ahead commit"])
    );
    assert_eq!(ahead["git"]["dirty"], false);

    let active = entry(entries, "wt-active");
    assert_eq!(active["in_use"], true);
    assert_eq!(active["orch_run_id"], "run_active");
    assert_eq!(active["orch_dispatch_id"], "disp_active");
    assert_eq!(active["orch_task_id"], "task_active");
    assert_eq!(entry(entries, "wt-clean")["in_use"], false);

    let with_run = entry(entries, "wt-run");
    assert_eq!(with_run["run_id"], "run-x");
    assert_eq!(with_run["in_use"], false);
    assert!(entry(entries, "wt-new")["age_ms"].as_u64().unwrap() < 60_000);
    let gone = entry(entries, "wt-gone");
    assert_eq!(gone["exists"], false);
    assert!(gone["git"].is_null(), "{gone}");
    assert_eq!(gone["size_bytes"], 0);

    // ---- preview: defaults (older than 7 days, leftover+discarded, dirty kept) ----
    let preview = request(&host, "preview", json!({ "older_than_days": 7 }));
    assert!(preview.get("error").is_none(), "{preview}");
    let preview = &preview["result"];
    assert_eq!(preview["rules"]["older_than_days"], 7);
    assert_eq!(preview["rules"]["include_dirty"], false);
    assert_eq!(preview["rules"]["states"], json!(["leftover", "discarded"]));
    let mut eligible: Vec<String> = preview["eligible_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap().to_string())
        .collect();
    eligible.sort();
    assert_eq!(
        eligible,
        vec!["wt-clean", "wt-dirty2", "wt-gone", "wt-inuse", "wt-run"]
    );
    let entries = &preview["entries"];
    assert!(
        entries
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["worktree_id"] != "wt-new"),
        "young worktree must not match the 7-day rule: {entries}"
    );
    let dirty_entry = entry(entries, "wt-dirty");
    assert_eq!(dirty_entry["eligible"], false);
    assert_eq!(dirty_entry["keep_reason"], "dirty");
    assert_eq!(dirty_entry["git"]["dirty"], true);
    assert_eq!(
        entry(entries, "wt-ahead")["keep_reason"],
        "unmerged_commits"
    );
    assert_eq!(entry(entries, "wt-active")["keep_reason"], "in_use");
    assert_eq!(entry(entries, "wt-clean")["eligible"], true);
    assert_eq!(entry(entries, "wt-gone")["eligible"], true);
    let total = preview["total_eligible_bytes"].as_u64().unwrap();
    assert!(total >= 100, "{preview}");
    let token1 = preview["preview_token"].as_str().unwrap().to_string();

    // ---- preview: include_dirty opts dirty worktrees in ----
    let with_dirty = request(
        &host,
        "preview",
        json!({ "older_than_days": 7, "include_dirty": true }),
    );
    assert!(with_dirty.get("error").is_none(), "{with_dirty}");
    let dirty_opt_in = entry(&with_dirty["result"]["entries"], "wt-dirty");
    assert_eq!(dirty_opt_in["eligible"], true);
    assert_eq!(dirty_opt_in["git"]["dirty"], true);
    assert!(
        with_dirty["result"]["eligible_ids"]
            .as_array()
            .unwrap()
            .contains(&json!("wt-dirty"))
    );

    // ---- preview: state filter and age filter ----
    let discarded_only = request(
        &host,
        "preview",
        json!({ "older_than_days": 7, "states": ["discarded"] }),
    );
    assert_eq!(
        discarded_only["result"]["eligible_ids"],
        json!(["wt-gone"]),
        "{discarded_only}"
    );
    let leftover_only = request(
        &host,
        "preview",
        json!({ "older_than_days": 7, "states": ["leftover"] }),
    );
    assert!(
        !leftover_only["result"]["eligible_ids"]
            .as_array()
            .unwrap()
            .contains(&json!("wt-gone")),
        "{leftover_only}"
    );
    let too_old = request(&host, "preview", json!({ "older_than_days": 30 }));
    assert_eq!(too_old["result"]["eligible_ids"], json!([]), "{too_old}");
    let bad_state = request(&host, "preview", json!({ "states": ["creating"] }));
    assert_eq!(error_code(&bad_state), "invalid_params", "{bad_state}");

    // ---- apply: token / id validation deletes nothing ----
    let bad_token = request(
        &host,
        "apply",
        json!({ "preview_token": "nope", "worktree_ids": ["wt-clean"] }),
    );
    assert_eq!(error_code(&bad_token), "lifecycle_conflict", "{bad_token}");
    let not_eligible = request(
        &host,
        "apply",
        json!({ "preview_token": token1, "worktree_ids": ["wt-dirty"] }),
    );
    assert_eq!(
        error_code(&not_eligible),
        "invalid_params",
        "{not_eligible}"
    );
    assert!(path_clean.exists() && path_dirty.exists());
    let empty_ids = request(
        &host,
        "apply",
        json!({ "preview_token": token1, "worktree_ids": [] }),
    );
    assert_eq!(error_code(&empty_ids), "invalid_params", "{empty_ids}");

    // Changes after the preview are re-checked at apply time.
    std::fs::write(path_clean.join("late.txt"), "late commit\n").unwrap();
    git(&path_clean, &["add", "late.txt"]);
    git(&path_clean, &["commit", "-q", "-m", "late worktree commit"]);
    // A new active dispatch makes wt-inuse in use after the preview.
    {
        let store = WorkStore::open(&schedules_path(&profile)).unwrap();
        let run_id = OrchRunId::from("run_late");
        store
            .insert_orch_run(&OrchRun {
                id: run_id.clone(),
                objective: "late".into(),
                coordinator_session_id: SessionId::from("sess"),
                created_ms: SafeU64::new(2),
                updated_ms: SafeU64::new(2),
            })
            .unwrap();
        let task_id = OrchTaskId::from("task_late");
        store
            .insert_orch_task(&OrchTask {
                id: task_id.clone(),
                run_id: run_id.clone(),
                kind: Default::default(),
                parent_id: None,
                title: "late".into(),
                spec: "spec".into(),
                deps: vec![],
                state: OrchTaskState::Dispatched,
                result: None,
                note: None,
                attempt: SafeU64::new(1),
                created_ms: SafeU64::new(2),
                updated_ms: SafeU64::new(2),
            })
            .unwrap();
        store
            .insert_orch_dispatch(&OrchDispatch {
                id: OrchDispatchId::from("disp_late"),
                run_id,
                task_id,
                retry_of: None,
                state: OrchDispatchState::Dispatched,
                worker: OrchWorker {
                    agent: "internal".into(),
                    model_ref: None,
                    effort: None,
                    kind: None,
                    isolation: OrchIsolation::Worktree,
                    worktree_id: Some("wt-inuse".into()),
                    session_id: None,
                    state: OrchWorkerState::Ready,
                    last_error: None,
                },
                depth: SafeU64::new(1),
                outcome: None,
                summary: None,
                files_modified: vec![],
                changeset_id: None,
                created_ms: SafeU64::new(2),
                updated_ms: SafeU64::new(2),
            })
            .unwrap();
    }

    let applied = request(
        &host,
        "apply",
        json!({
            "preview_token": token1,
            "worktree_ids": ["wt-clean", "wt-inuse", "wt-run", "wt-gone"]
        }),
    );
    assert!(applied.get("error").is_none(), "{applied}");
    let result = &applied["result"];
    let mut deleted: Vec<String> = result["deleted"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap().to_string())
        .collect();
    deleted.sort();
    assert_eq!(deleted, vec!["wt-gone", "wt-run"]);
    let kept = result["kept"].as_array().unwrap();
    let kept_clean = kept
        .iter()
        .find(|item| item["worktree_id"] == "wt-clean")
        .expect("wt-clean kept");
    assert_eq!(kept_clean["reason"], "unmerged_commits");
    assert_eq!(kept_clean["unmerged_commits"], 1);
    assert_eq!(
        kept_clean["head_sha"],
        json!(git(&path_clean, &["rev-parse", "HEAD"]))
    );
    assert_eq!(
        kept_clean["unmerged_subjects"],
        json!(["late worktree commit"])
    );
    let kept_inuse = kept
        .iter()
        .find(|item| item["worktree_id"] == "wt-inuse")
        .expect("wt-inuse kept");
    assert_eq!(kept_inuse["reason"], "in_use");
    assert!(result["failed"].as_array().unwrap().is_empty(), "{result}");

    // Deleted worktrees are gone from disk, git and registry; kept ones remain.
    assert!(!path_run.exists() && !path_gone.exists());
    assert!(path_clean.exists() && path_clean.join("late.txt").exists());
    assert!(path_inuse.exists());
    assert!(!git(repo, &["worktree", "list"]).contains("wt-run"));
    let store = WorkStore::open(&schedules_path(&profile)).unwrap();
    assert_eq!(
        store.runs().get_worktree("wt-run").unwrap().unwrap().state,
        WorktreeState::Discarded
    );
    assert_eq!(
        store
            .runs()
            .get_worktree("wt-clean")
            .unwrap()
            .unwrap()
            .state,
        WorktreeState::Leftover
    );
    drop(store);
    // The junction target in the main checkout is untouched.
    assert_eq!(
        std::fs::metadata(repo.join("node_modules/big.bin"))
            .unwrap()
            .len(),
        2 * 1024 * 1024
    );

    // The token is single-use.
    let reused = request(
        &host,
        "apply",
        json!({ "preview_token": token1, "worktree_ids": ["wt-clean"] }),
    );
    assert_eq!(error_code(&reused), "lifecycle_conflict", "{reused}");

    // ---- include_dirty=true deletes a dirty worktree; default re-checks dirty ----
    let dirty_preview = request(
        &host,
        "preview",
        json!({ "older_than_days": 7, "include_dirty": true, "states": ["leftover"] }),
    );
    assert!(dirty_preview.get("error").is_none(), "{dirty_preview}");
    let dirty_token = dirty_preview["result"]["preview_token"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        dirty_preview["result"]["eligible_ids"]
            .as_array()
            .unwrap()
            .contains(&json!("wt-dirty2"))
    );
    // wt-dirty2 becomes dirty after a default-rules preview, but here the
    // user opted into dirty cleanup.
    std::fs::write(path_dirty2.join("new-dirty.txt"), "x").unwrap();
    let applied_dirty = request(
        &host,
        "apply",
        json!({ "preview_token": dirty_token, "worktree_ids": ["wt-dirty", "wt-dirty2"] }),
    );
    assert!(applied_dirty.get("error").is_none(), "{applied_dirty}");
    let mut deleted_dirty: Vec<String> = applied_dirty["result"]["deleted"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap().to_string())
        .collect();
    deleted_dirty.sort();
    assert_eq!(deleted_dirty, vec!["wt-dirty", "wt-dirty2"]);
    assert!(!path_dirty.exists() && !path_dirty2.exists());

    // A clean worktree that turns dirty after a default preview is kept.
    let path_late_dirty = add_worktree(repo, &profile, "wt-late-dirty");
    {
        let store = WorkStore::open(&schedules_path(&profile)).unwrap();
        insert_row(
            &store,
            "wt-late-dirty",
            &path_late_dirty,
            WorktreeState::Leftover,
            old,
            &main_head,
            None,
        );
    }
    let late_preview = request(
        &host,
        "preview",
        json!({ "older_than_days": 7, "states": ["leftover"] }),
    );
    let late_token = late_preview["result"]["preview_token"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        late_preview["result"]["eligible_ids"]
            .as_array()
            .unwrap()
            .contains(&json!("wt-late-dirty")),
        "{late_preview}"
    );
    std::fs::write(path_late_dirty.join("late-dirty.txt"), "uncommitted").unwrap();
    let applied_late = request(
        &host,
        "apply",
        json!({ "preview_token": late_token, "worktree_ids": ["wt-late-dirty"] }),
    );
    assert!(applied_late.get("error").is_none(), "{applied_late}");
    assert_eq!(
        applied_late["result"]["deleted"],
        json!([]),
        "{applied_late}"
    );
    assert_eq!(
        applied_late["result"]["kept"][0]["worktree_id"],
        "wt-late-dirty"
    );
    assert_eq!(applied_late["result"]["kept"][0]["reason"], "dirty");
    assert!(path_late_dirty.join("late-dirty.txt").exists());

    host.close();
}
