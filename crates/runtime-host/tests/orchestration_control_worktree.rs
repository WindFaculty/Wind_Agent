//! Worktree-isolated worker controls: pause/resume (also across a host
//! restart) keeps running in the worker's own checkout, reassign keeps the
//! checkout's files, and resume refuses a missing checkout while staying
//! paused.

mod common;
mod control_support;

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{MockStep, ToolCallSpec, tool};
use control_support::*;
use serde_json::json;
use windagent_protocol::v3::{OrchDispatchState, OrchIsolation, OrchTaskState, OrchWorkerState};
use windagent_runtime_host::orchestration::control::{
    ReassignWorkerInput, pause_worker, reassign_worker, resume_worker,
};
use windagent_runtime_host::orchestration::orch_view::{
    OrchTaskViewState, OrchWorkerViewState, read_task, read_worker,
};
use windagent_runtime_host::state::HostState;

fn worktree_path(
    state: &Arc<HostState>,
    worker: &windagent_protocol::v3::OrchDispatchId,
) -> PathBuf {
    let dispatch = state
        .scheduler
        .store()
        .get_orch_dispatch(worker)
        .unwrap()
        .expect("dispatch");
    let worktree_id = dispatch
        .worker
        .worktree_id
        .expect("worker has a worktree id");
    let row = state
        .scheduler
        .get_worktree(&worktree_id)
        .unwrap()
        .expect("worktree row");
    PathBuf::from(row.path)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn worktree_worker_pause_restart_resume_continues_in_worktree() {
    // SAFETY: test-only debug flag read by HostState::new in this process.
    unsafe { std::env::set_var("WINDAGENT_TEST_CREDENTIALS", "memory") };
    let release = Arc::new(AtomicBool::new(false));
    let done_calls: Arc<Mutex<Option<Vec<ToolCallSpec>>>> = Arc::new(Mutex::new(None));
    let mock = Mocks::start(vec![
        MockStep::ToolCallsWithUsage(vec![tool(
            "write_file",
            json!({ "path": "first.txt", "content": "old worker file\n" }),
        )]),
        MockStep::WaitFor(Arc::clone(&release), "Đang làm dở".to_string()),
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({ "path": "second.txt", "content": "resumed file\n" }),
        )]),
        MockStep::ToolCallsWhen(Arc::clone(&done_calls)),
    ]);
    let repo = git_repo(&[("README.md", "base\n")]);
    let profile = tempfile::tempdir().expect("profile temp");
    write_settings(profile.path(), &[MOCK_A]);

    let state1 = open_host(profile.path()).await;
    register_provider(&state1, MOCK_A, mock.get().port);
    let (_workspace_id, coordinator) = open_workspace_with_coordinator(&state1, repo.path()).await;
    let (worker_id, task_id, _run_id) = seed_worker(
        &state1,
        &coordinator,
        OrchIsolation::Worktree,
        model_ref(MOCK_A),
        "Tạo first.txt rồi second.txt",
    );
    state1.pump_parallel().await;
    wait_for(Duration::from_secs(30), || async {
        mock.get().requests().len() >= 2
    })
    .await;
    let session_before = read_worker(&state1, &worker_id)
        .await
        .unwrap()
        .unwrap()
        .session_id
        .expect("worker session");
    pause_worker(&state1, &worker_id, now())
        .await
        .expect("pause");
    release.store(true, Ordering::SeqCst);
    wait_for(Duration::from_secs(30), || async {
        state1.orchestration_workers.live_executors().is_empty()
    })
    .await;

    // The first turn wrote into the worktree checkout, not the main workspace.
    let worktree = worktree_path(&state1, &worker_id);
    assert_eq!(
        fs::read_to_string(worktree.join("first.txt")).unwrap(),
        "old worker file\n"
    );
    assert!(!repo.path().join("first.txt").exists());
    assert!(!repo.path().join("second.txt").exists());
    assert_eq!(
        read_worker(&state1, &worker_id)
            .await
            .unwrap()
            .unwrap()
            .state,
        OrchWorkerViewState::Paused
    );

    // Host restart: still paused, checkout still there.
    state1.shutdown().await;
    drop(state1);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let state2 = open_host(profile.path()).await;
    register_provider(&state2, MOCK_A, mock.get().port);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let stored = state2
        .scheduler
        .store()
        .get_orch_worker(&worker_id)
        .unwrap()
        .unwrap();
    assert_eq!(stored.state, OrchWorkerState::Ready);
    assert_eq!(
        read_worker(&state2, &worker_id)
            .await
            .unwrap()
            .unwrap()
            .state,
        OrchWorkerViewState::Paused
    );
    assert_eq!(
        fs::read_to_string(worktree.join("first.txt")).unwrap(),
        "old worker file\n"
    );

    // Resume continues the same session in the same worktree checkout.
    state2
        .ensure_session(&coordinator)
        .await
        .expect("coordinator");
    let resumed = resume_worker(&state2, &worker_id, now())
        .await
        .expect("resume worktree worker");
    assert_eq!(resumed.worker.state, OrchWorkerState::Ready);
    wait_for(Duration::from_secs(40), || async {
        worktree.join("second.txt").is_file() && mock.get().requests().len() >= 4
    })
    .await;
    assert_eq!(
        fs::read_to_string(worktree.join("second.txt")).unwrap(),
        "resumed file\n"
    );
    assert!(
        !repo.path().join("first.txt").exists() && !repo.path().join("second.txt").exists(),
        "nothing is merged into the main workspace before orch_done"
    );
    let mid = read_worker(&state2, &worker_id).await.unwrap().unwrap();
    assert_eq!(mid.state, OrchWorkerViewState::Running);
    assert_eq!(mid.session_id, Some(session_before.clone()));
    let resumed_request = mock.get().requests()[2].to_string();
    assert!(
        resumed_request.contains("first.txt"),
        "resumed session keeps earlier turns: {resumed_request}"
    );
    assert!(log_texts(&state2, &worker_id).contains(&"Bạn cho tiếp tục".to_string()));

    *done_calls.lock().unwrap() = Some(vec![tool(
        "orch_done",
        json!({
            "outcome": "succeeded",
            "summary": "Xong sau khi tiếp tục",
            "files_modified": ["first.txt", "second.txt"],
        }),
    )]);
    wait_for(Duration::from_secs(40), || async {
        read_task(&state2, &task_id)
            .await
            .ok()
            .flatten()
            .is_some_and(|task| task.state == OrchTaskViewState::Completed)
    })
    .await;
    wait_for(Duration::from_secs(10), || async {
        state2.orchestration_workers.live_executors().is_empty()
    })
    .await;
    assert_eq!(
        fs::read_to_string(repo.path().join("first.txt")).unwrap(),
        "old worker file\n"
    );
    assert_eq!(
        fs::read_to_string(repo.path().join("second.txt")).unwrap(),
        "resumed file\n"
    );
    let final_view = read_worker(&state2, &worker_id).await.unwrap().unwrap();
    assert_eq!(final_view.state, OrchWorkerViewState::Succeeded);
    assert_eq!(final_view.session_id, Some(session_before));
    assert_eq!(
        final_view.activity.as_deref(),
        Some("Hoàn thành: Xong sau khi tiếp tục")
    );
    assert!(final_view.calls >= 3, "calls {}", final_view.calls);
    let files: Vec<&str> = final_view
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect();
    assert!(files.contains(&"first.txt"), "{files:?}");
    assert!(files.contains(&"second.txt"), "{files:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn paused_worktree_worker_can_be_reassigned_and_keeps_files() {
    // SAFETY: test-only debug flag read by HostState::new in this process.
    unsafe { std::env::set_var("WINDAGENT_TEST_CREDENTIALS", "memory") };
    let release = Arc::new(AtomicBool::new(false));
    let mock_a = Mocks::start(vec![
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({ "path": "keep.txt", "content": "của worker cũ\n" }),
        )]),
        MockStep::WaitFor(Arc::clone(&release), "dở dang".to_string()),
    ]);
    let mock_b = Mocks::start(vec![
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({ "path": "second.txt", "content": "của worker mới\n" }),
        )]),
        MockStep::ToolCalls(vec![tool(
            "orch_done",
            json!({
                "outcome": "succeeded",
                "summary": "Thay worker tạm dừng xong",
                "files_modified": ["keep.txt", "second.txt"],
            }),
        )]),
    ]);
    let repo = git_repo(&[("README.md", "base\n")]);
    let profile = tempfile::tempdir().expect("profile temp");
    write_settings(profile.path(), &[MOCK_A, MOCK_B]);
    let state = open_host(profile.path()).await;
    register_provider(&state, MOCK_A, mock_a.get().port);
    register_provider(&state, MOCK_B, mock_b.get().port);
    let (_workspace_id, coordinator) = open_workspace_with_coordinator(&state, repo.path()).await;
    let (old_id, task_id, _run_id) = seed_worker(
        &state,
        &coordinator,
        OrchIsolation::Worktree,
        model_ref(MOCK_A),
        "Viết keep.txt và second.txt",
    );
    state.pump_parallel().await;
    wait_for(Duration::from_secs(30), || async {
        mock_a.get().requests().len() >= 2
    })
    .await;
    pause_worker(&state, &old_id, now()).await.expect("pause");
    release.store(true, Ordering::SeqCst);
    wait_for(Duration::from_secs(30), || async {
        state.orchestration_workers.live_executors().is_empty()
    })
    .await;
    assert_eq!(
        read_worker(&state, &old_id).await.unwrap().unwrap().state,
        OrchWorkerViewState::Paused
    );

    let outcome = reassign_worker(
        &state,
        &ReassignWorkerInput {
            worker_id: old_id.clone(),
            runner: None,
            model_ref: Some(model_ref(MOCK_B)),
            place: None,
        },
        now(),
    )
    .await
    .expect("reassign paused");
    assert_eq!(outcome.previous.state, OrchDispatchState::Failed);
    assert_eq!(outcome.previous.worker.state, OrchWorkerState::Stopped);
    assert_eq!(outcome.worker.retry_of, Some(old_id.clone()));
    assert_eq!(outcome.task.state, OrchTaskState::Dispatched);
    wait_for(Duration::from_secs(40), || async {
        read_task(&state, &task_id)
            .await
            .ok()
            .flatten()
            .is_some_and(|task| task.state == OrchTaskViewState::Completed)
    })
    .await;
    assert_eq!(
        fs::read_to_string(repo.path().join("keep.txt")).unwrap(),
        "của worker cũ\n"
    );
    assert_eq!(
        fs::read_to_string(repo.path().join("second.txt")).unwrap(),
        "của worker mới\n"
    );
    let old_view = read_worker(&state, &old_id).await.unwrap().unwrap();
    assert_eq!(old_view.state, OrchWorkerViewState::Stopped);
    assert_eq!(
        old_view.activity.as_deref(),
        Some("Đã giao lại cho worker khác")
    );
    state.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resume_refuses_missing_worktree_and_keeps_paused() {
    // SAFETY: test-only debug flag read by HostState::new in this process.
    unsafe { std::env::set_var("WINDAGENT_TEST_CREDENTIALS", "memory") };
    let release = Arc::new(AtomicBool::new(false));
    let mock_a = Mocks::start(vec![
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({ "path": "keep.txt", "content": "của worker cũ\n" }),
        )]),
        MockStep::WaitFor(Arc::clone(&release), "dở dang".to_string()),
    ]);
    let repo = git_repo(&[("README.md", "base\n")]);
    let profile = tempfile::tempdir().expect("profile temp");
    write_settings(profile.path(), &[MOCK_A]);
    let state = open_host(profile.path()).await;
    register_provider(&state, MOCK_A, mock_a.get().port);
    let (_workspace_id, coordinator) = open_workspace_with_coordinator(&state, repo.path()).await;
    let (worker_id, _task_id, _run_id) = seed_worker(
        &state,
        &coordinator,
        OrchIsolation::Worktree,
        model_ref(MOCK_A),
        "Viết keep.txt",
    );
    state.pump_parallel().await;
    wait_for(Duration::from_secs(30), || async {
        mock_a.get().requests().len() >= 2
    })
    .await;
    pause_worker(&state, &worker_id, now())
        .await
        .expect("pause");
    release.store(true, Ordering::SeqCst);
    wait_for(Duration::from_secs(30), || async {
        state.orchestration_workers.live_executors().is_empty()
    })
    .await;
    let worktree = worktree_path(&state, &worker_id);
    // Simulate a lost checkout by moving the temp worktree directory aside.
    let aside = worktree.with_file_name(format!(
        "{}-aside",
        worktree
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    ));
    fs::rename(&worktree, &aside).expect("move temp worktree aside");
    let refused = resume_worker(&state, &worker_id, now())
        .await
        .expect_err("resume must refuse a missing worktree");
    assert_eq!(refused.code().as_str(), "lifecycle_conflict");
    assert!(
        refused.message.contains("no longer exists"),
        "{}",
        refused.message
    );
    assert_eq!(
        read_worker(&state, &worker_id)
            .await
            .unwrap()
            .unwrap()
            .state,
        OrchWorkerViewState::Paused
    );
    let stored = state
        .scheduler
        .store()
        .get_orch_worker(&worker_id)
        .unwrap()
        .unwrap();
    assert_eq!(stored.state, OrchWorkerState::Ready);
    assert!(
        !refused.message.is_empty(),
        "refusal keeps the paused worker untouched"
    );
    state.shutdown().await;
}
