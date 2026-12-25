//! Core orchestration worker controls through the real host with mock
//! providers (no network, no real model): pause mid-turn survives a host
//! restart and resumes the same session; reassign keeps the old worker's files
//! and history; the read model leaves missing data empty. Worktree-specific
//! cases live in `orchestration_control_worktree.rs`.

use crate::common;
use crate::control_support;

use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{MockStep, ToolCallSpec, tool};
use control_support::*;
use serde_json::json;
use windagent_orchestration_api::{
    OrchDispatchState, OrchIsolation, OrchTaskState, OrchWorkerState,
};
use windagent_runtime_host::orchestration::control::{
    ReassignWorkerInput, pause_worker, reassign_worker, resume_worker,
};
use windagent_runtime_host::orchestration::orch_view::{
    OrchTaskViewState, OrchWorkerViewState, read_task, read_worker,
};
use windagent_runtime_host::orchestration::worker_log::list_worker_log;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn paused_worker_survives_host_restart_and_resumes_same_session() {
    // SAFETY: test-only debug flag read by HostState::new in this process.
    unsafe { std::env::set_var("WINDAGENT_TEST_CREDENTIALS", "memory") };
    let release = Arc::new(AtomicBool::new(false));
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
        MockStep::ToolCalls(vec![tool(
            "orch_done",
            json!({
                "outcome": "succeeded",
                "summary": "Xong sau khi tiếp tục",
                "files_modified": ["first.txt", "second.txt"],
            }),
        )]),
    ]);
    let repo = git_repo(&[("README.md", "base\n")]);
    let profile = tempfile::tempdir().expect("profile temp");
    write_settings(profile.path(), &[MOCK_A]);

    let state1 = open_host(profile.path()).await;
    register_provider(&state1, MOCK_A, mock.get().port).await;
    let (_workspace_id, coordinator) = open_workspace_with_coordinator(&state1, repo.path()).await;
    let (worker_id, task_id, _run_id) = seed_worker(
        &state1,
        &coordinator,
        OrchIsolation::Shared,
        model_ref(MOCK_A),
        "Tạo first.txt rồi second.txt",
    );
    state1.pump_parallel().await;

    // The worker is mid model call (WaitFor) when the owner pauses it.
    wait_for(Duration::from_secs(30), || async {
        mock.get().requests().len() >= 2
    })
    .await;
    let running = read_worker(&state1, &worker_id)
        .await
        .expect("read worker")
        .expect("worker exists");
    assert_eq!(running.state, OrchWorkerViewState::Running);
    let session_before = running.session_id.clone().expect("worker session");
    assert_eq!(running.activity.as_deref(), Some("Đang làm việc"));
    assert!(running.started_ms.is_some());

    let paused = pause_worker(&state1, &worker_id, now())
        .await
        .expect("pause");
    assert_eq!(paused.worker.state, OrchWorkerState::Ready);
    let view = read_worker(&state1, &worker_id).await.unwrap().unwrap();
    assert_eq!(view.state, OrchWorkerViewState::Pausing);
    assert_eq!(
        view.activity.as_deref(),
        Some("Đang dừng sau bước đang làm")
    );
    // Release the model call: the turn ends and the runner parks the worker.
    release.store(true, Ordering::SeqCst);
    wait_for(Duration::from_secs(30), || async {
        state1.orchestration_workers.live_executors().is_empty()
    })
    .await;

    // The turn ended and the worker parked: the file written so far stays,
    // the resumed turn has not run yet.
    assert_eq!(
        fs::read_to_string(repo.path().join("first.txt")).unwrap(),
        "old worker file\n"
    );
    assert!(!repo.path().join("second.txt").exists());
    let logs = log_texts(&state1, &worker_id);
    assert!(logs.contains(&"Bắt đầu làm việc".to_string()), "{logs:?}");
    assert!(logs.contains(&"Bạn tạm dừng".to_string()), "{logs:?}");
    wait_for(Duration::from_secs(10), || async {
        log_texts(&state1, &worker_id).contains(&"Đã tạm dừng".to_string())
    })
    .await;
    let parked = read_worker(&state1, &worker_id).await.unwrap().unwrap();
    assert_eq!(parked.state, OrchWorkerViewState::Paused);
    assert_eq!(
        parked.activity.as_deref(),
        Some("Tạm dừng theo yêu cầu của bạn")
    );

    // Host restart on the same profile: the worker is still paused.
    state1.shutdown().await;
    drop(state1);
    tokio::time::sleep(Duration::from_millis(200)).await;

    let state2 = open_host(profile.path()).await;
    register_provider(&state2, MOCK_A, mock.get().port).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let stored = state2
        .scheduler
        .store()
        .get_orch_worker(&worker_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        stored.state,
        OrchWorkerState::Ready,
        "paused worker is not marked unknown by restart reconcile"
    );
    let after_restart = read_worker(&state2, &worker_id).await.unwrap().unwrap();
    assert_eq!(after_restart.state, OrchWorkerViewState::Paused);
    assert!(state2.orchestration_workers.live_executors().is_empty());

    // Resume reopens the same session and finishes the task.
    state2
        .ensure_session(&coordinator)
        .await
        .expect("coordinator");
    let resumed = resume_worker(&state2, &worker_id, now())
        .await
        .expect("resume");
    assert_eq!(resumed.worker.state, OrchWorkerState::Ready);
    wait_for(Duration::from_secs(40), || async {
        read_task(&state2, &task_id)
            .await
            .ok()
            .flatten()
            .is_some_and(|task| task.state == OrchTaskViewState::Completed)
    })
    .await;
    // The runner removes its executor right after the completion commits.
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
    assert_eq!(final_view.session_id, Some(session_before.clone()));
    assert!(final_view.started_ms.is_some());
    assert!(final_view.finished_ms.is_some());
    assert_eq!(final_view.spec, "Tạo first.txt rồi second.txt");
    assert_eq!(final_view.runner, "internal");
    assert_eq!(
        final_view.activity.as_deref(),
        Some("Hoàn thành: Xong sau khi tiếp tục")
    );
    assert!(final_view.calls >= 3, "calls {}", final_view.calls);
    let usage = final_view.usage.expect("token usage from mock calls");
    assert!(usage.input_tokens >= 6, "{usage:?}");
    assert!(usage.output_tokens >= 10, "{usage:?}");
    assert!(final_view.cost_usd.is_none(), "no price metadata, no guess");
    let files: Vec<&str> = final_view
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect();
    assert!(files.contains(&"first.txt"), "{files:?}");
    assert!(files.contains(&"second.txt"), "{files:?}");

    // The resumed model call carried the earlier session history.
    let requests = mock.get().requests();
    assert!(requests.len() >= 4, "requests {}", requests.len());
    let resumed_request = requests[2].to_string();
    assert!(
        resumed_request.contains("first.txt"),
        "resumed session keeps earlier turns: {resumed_request}"
    );
    let logs = log_texts(&state2, &worker_id);
    assert!(logs.contains(&"Bạn cho tiếp tục".to_string()), "{logs:?}");
    assert!(
        logs.iter().any(|line| line.starts_with("Hoàn thành")),
        "{logs:?}"
    );
    assert_eq!(
        list_worker_log(state2.scheduler.store(), &worker_id, None, Some(1))
            .unwrap()
            .items[0]
            .text,
        "Hoàn thành: Xong sau khi tiếp tục"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reassign_stops_old_worker_keeps_files_and_starts_new_model_worker() {
    // SAFETY: test-only debug flag read by HostState::new in this process.
    unsafe { std::env::set_var("WINDAGENT_TEST_CREDENTIALS", "memory") };
    let release_old = Arc::new(AtomicBool::new(false));
    let mock_a = Mocks::start(vec![
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({ "path": "keep.txt", "content": "của worker cũ\n" }),
        )]),
        MockStep::WaitFor(Arc::clone(&release_old), "dở dang".to_string()),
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
                "summary": "Đã giao lại và xong",
                "files_modified": ["keep.txt", "second.txt"],
            }),
        )]),
    ]);
    let repo = git_repo(&[("README.md", "base\n")]);
    let profile = tempfile::tempdir().expect("profile temp");
    write_settings(profile.path(), &[MOCK_A, MOCK_B]);

    let state = open_host(profile.path()).await;
    register_provider(&state, MOCK_A, mock_a.get().port).await;
    register_provider(&state, MOCK_B, mock_b.get().port).await;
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

    let old_session = read_worker(&state, &old_id)
        .await
        .unwrap()
        .unwrap()
        .session_id
        .expect("old session");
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
    .expect("reassign");
    assert_eq!(outcome.previous.id, old_id);
    assert_eq!(outcome.previous.state, OrchDispatchState::Failed);
    assert_eq!(
        outcome.previous.summary.as_deref(),
        Some("Giao lại cho worker khác")
    );
    assert_eq!(outcome.previous.worker.state, OrchWorkerState::Stopped);
    assert_ne!(outcome.worker.id, old_id);
    assert_eq!(outcome.worker.retry_of, Some(old_id.clone()));
    assert_eq!(outcome.worker.worker.agent, "internal");
    assert_eq!(outcome.worker.worker.model_ref, Some(model_ref(MOCK_B)));
    assert_eq!(
        outcome.worker.worker.worktree_id,
        outcome.previous.worker.worktree_id
    );
    assert_eq!(outcome.task.id, task_id);
    assert_eq!(outcome.task.state, OrchTaskState::Dispatched);
    let new_id = outcome.worker.id.clone();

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

    // Old worker history stays readable: row, session and log.
    let old_view = read_worker(&state, &old_id).await.unwrap().unwrap();
    assert_eq!(old_view.state, OrchWorkerViewState::Stopped);
    assert_eq!(old_view.session_id, Some(old_session));
    assert!(old_view.finished_ms.is_some());
    assert_eq!(
        old_view.activity.as_deref(),
        Some("Đã giao lại cho worker khác")
    );
    assert!(old_view.calls >= 1);
    let old_logs = log_texts(&state, &old_id);
    assert!(
        old_logs.contains(&"Giao lại cho worker khác".to_string()),
        "{old_logs:?}"
    );
    wait_for(Duration::from_secs(10), || async {
        read_worker(&state, &new_id)
            .await
            .ok()
            .flatten()
            .is_some_and(|view| {
                view.state == OrchWorkerViewState::Succeeded && view.files.len() >= 2
            })
    })
    .await;
    let new_view = read_worker(&state, &new_id).await.unwrap().unwrap();
    assert_eq!(new_view.state, OrchWorkerViewState::Succeeded);
    assert_eq!(new_view.runner, "internal");
    let new_files: Vec<&str> = new_view
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect();
    assert!(new_files.contains(&"keep.txt"), "{new_files:?}");
    assert!(new_files.contains(&"second.txt"), "{new_files:?}");
    let task = read_task(&state, &task_id).await.unwrap().unwrap();
    let worker_ids: Vec<&str> = task.workers.iter().map(|w| w.worker_id.as_str()).collect();
    assert_eq!(worker_ids, vec![old_id.as_str(), new_id.as_str()]);
    assert!(task.started_ms.is_some());
    assert!(task.finished_ms.is_some());
    assert_eq!(task.progress, Some(1.0));
    assert_eq!(
        new_view.activity.as_deref(),
        Some("Hoàn thành: Đã giao lại và xong")
    );
}

/// A worker that still has steps to take: the owner pauses it during a model
/// call that asks for a tool.
struct MidTurn {
    state: Arc<windagent_runtime_host::state::HostState>,
    mock: Mocks,
    next_call: Arc<Mutex<Option<Vec<ToolCallSpec>>>>,
    repo: tempfile::TempDir,
    _profile: tempfile::TempDir,
    worker_id: windagent_types::OrchDispatchId,
    task_id: windagent_types::OrchTaskId,
}

impl MidTurn {
    async fn start() -> Self {
        // SAFETY: test-only debug flag read by HostState::new in this process.
        unsafe { std::env::set_var("WINDAGENT_TEST_CREDENTIALS", "memory") };
        let next_call = Arc::new(Mutex::new(None));
        let mock = Mocks::start(vec![
            MockStep::ToolCallsWhen(Arc::clone(&next_call)),
            MockStep::ToolCalls(vec![tool(
                "orch_done",
                json!({
                    "outcome": "succeeded",
                    "summary": "Xong",
                    "files_modified": ["first.txt"],
                }),
            )]),
        ]);
        let repo = git_repo(&[("README.md", "base\n")]);
        let profile = tempfile::tempdir().expect("profile temp");
        write_settings(profile.path(), &[MOCK_A]);
        let state = open_host(profile.path()).await;
        register_provider(&state, MOCK_A, mock.get().port).await;
        let (_, coordinator) = open_workspace_with_coordinator(&state, repo.path()).await;
        let (worker_id, task_id, _) = seed_worker(
            &state,
            &coordinator,
            OrchIsolation::Shared,
            model_ref(MOCK_A),
            "Tạo first.txt",
        );
        state.pump_parallel().await;
        wait_for(Duration::from_secs(30), || async {
            !mock.get().requests().is_empty()
        })
        .await;
        Self {
            state,
            mock,
            next_call,
            repo,
            _profile: profile,
            worker_id,
            task_id,
        }
    }

    /// Lets the model call end; it asks to write `first.txt`.
    fn release(&self) {
        *self.next_call.lock().expect("next call") = Some(vec![tool(
            "write_file",
            json!({ "path": "first.txt", "content": "bước một\n" }),
        )]);
    }

    async fn completed(&self) {
        wait_for(Duration::from_secs(40), || async {
            read_task(&self.state, &self.task_id)
                .await
                .ok()
                .flatten()
                .is_some_and(|task| task.state == OrchTaskViewState::Completed)
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_stops_a_worker_after_the_step_it_is_in() {
    let run = MidTurn::start().await;
    pause_worker(&run.state, &run.worker_id, now())
        .await
        .expect("pause");
    run.release();
    wait_for(Duration::from_secs(30), || async {
        run.state.orchestration_workers.live_executors().is_empty()
    })
    .await;
    assert!(run.repo.path().join("first.txt").exists(), "the step ends");
    assert_eq!(run.mock.get().requests().len(), 1, "no further model call");
    let view = read_worker(&run.state, &run.worker_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(view.state, OrchWorkerViewState::Paused);

    resume_worker(&run.state, &run.worker_id, now())
        .await
        .expect("resume");
    run.completed().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pause_withdrawn_during_the_step_leaves_the_turn_alone() {
    let run = MidTurn::start().await;
    pause_worker(&run.state, &run.worker_id, now())
        .await
        .expect("pause");
    let resumed = resume_worker(&run.state, &run.worker_id, now())
        .await
        .expect("resume while pausing");
    assert_eq!(resumed.worker.state, OrchWorkerState::Ready);
    run.release();
    run.completed().await;
    let requests = run.mock.get().requests();
    assert!(
        !requests
            .iter()
            .any(|request| request.to_string().contains("worker resumed")),
        "the worker goes on in the same turn"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn read_worker_leaves_missing_data_empty() {
    // SAFETY: test-only debug flag read by HostState::new in this process.
    unsafe { std::env::set_var("WINDAGENT_TEST_CREDENTIALS", "memory") };
    let profile = tempfile::tempdir().expect("profile temp");
    write_settings(profile.path(), &[MOCK_A]);
    let state = open_host(profile.path()).await;
    let repo = git_repo(&[("README.md", "base\n")]);
    let (_workspace_id, coordinator) = open_workspace_with_coordinator(&state, repo.path()).await;
    let (worker_id, task_id, _run_id) = seed_worker(
        &state,
        &coordinator,
        OrchIsolation::Shared,
        model_ref(MOCK_A),
        "Chưa chạy",
    );
    let view = read_worker(&state, &worker_id).await.unwrap().unwrap();
    assert_eq!(view.state, OrchWorkerViewState::Queued);
    assert_eq!(view.activity, None);
    assert_eq!(view.started_ms, None);
    assert_eq!(view.finished_ms, None);
    assert_eq!(view.calls, 0);
    assert_eq!(view.usage, None);
    assert_eq!(view.cost_usd, None);
    assert!(view.files.is_empty());
    assert_eq!(view.progress, None);
    assert_eq!(view.session_id, None);
    assert_eq!(view.approval_id, None);
    assert_eq!(view.spec, "Chưa chạy");
    let task = read_task(&state, &task_id).await.unwrap().unwrap();
    assert_eq!(task.started_ms, None);
    assert_eq!(task.finished_ms, None);
    assert_eq!(task.progress, None);
    assert_eq!(task.workers.len(), 1);
}
