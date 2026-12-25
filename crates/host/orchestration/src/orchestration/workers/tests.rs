use tempfile::tempdir;
use windagent_types::SessionId;

use super::*;
use crate::orchestration::mailbox::{receive_batch, run_mailbox};
use crate::orchestration::service::{plan_in_store, start_helper_in_store, start_in_store};
use windagent_agent_api::orchestration::{
    OrchPlanParams, OrchPlanTask, OrchStartParams, OrchestrationWorkerContext,
};
use windagent_gateway_api::ReasoningEffort;
use windagent_host_base::work::WorkStore;
use windagent_orchestration::store::bare;
use windagent_orchestration::store::{new_orch_run_id, new_orch_task_id};
use windagent_orchestration_api::OrchTaskState;

fn open_store() -> (WorkStore, tempfile::TempDir) {
    let dir = tempdir().unwrap();
    let store = WorkStore::open(&dir.path().join("scheduler.sqlite")).unwrap();
    (store, dir)
}

fn sample_run(session: &str) -> OrchRun {
    OrchRun {
        id: new_orch_run_id(),
        objective: "worker test".to_string(),
        coordinator_session_id: SessionId::from(session),
        created_ms: SafeU64::new(1_000),
        updated_ms: SafeU64::new(1_000),
    }
}

fn sample_task(run_id: &OrchRunId, title: &str) -> OrchTask {
    OrchTask {
        id: new_orch_task_id(),
        run_id: run_id.clone(),
        kind: Default::default(),
        parent_id: None,
        title: title.to_string(),
        spec: format!("Spec for {title}"),
        deps: Vec::new(),
        state: OrchTaskState::Ready,
        result: None,
        note: None,
        attempt: SafeU64::new(0),
        created_ms: SafeU64::new(100),
        updated_ms: SafeU64::new(100),
    }
}

fn worker_spec(isolation: OrchIsolation) -> commands::WorkerSpec {
    commands::WorkerSpec {
        agent: "internal".to_string(),
        model_ref: None,
        effort: None,
        kind: None,
        isolation,
        worktree_id: None,
        vm_name: None,
    }
}

fn start_dispatch_on(store: &WorkStore, task: &OrchTask) -> OrchDispatch {
    let run = sample_run("sess_coord");
    store.insert_orch_run(&run).unwrap();
    let mut task = task.clone();
    task.run_id = run.id.clone();
    store.insert_orch_task(&task).unwrap();
    commands::start_dispatch_issued(
        store,
        &task.id,
        worker_spec(OrchIsolation::Shared),
        1,
        None,
        SafeU64::new(2_000),
    )
    .unwrap()
    .0
}

fn done_draft(
    dispatch: &OrchDispatch,
    from: &str,
    outcome: OrchOutcome,
    summary: &str,
) -> SendMessage {
    SendMessage {
        run_id: dispatch.run_id.clone(),
        from: from.to_string(),
        sender_dispatch_id: Some(dispatch.id.clone()),
        to: run_mailbox(&dispatch.run_id),
        kind: OrchMessageKind::WorkerDone,
        subject: "task done".to_string(),
        body: format!("outcome: {}\n{summary}", bare(&outcome)),
        thread_id: None,
    }
}

fn stop_to_stopping(store: &WorkStore, dispatch_id: &OrchDispatchId, now: SafeU64) {
    let outcome = store
        .with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let outcome =
                commands::stop_dispatch_tx(&tx, dispatch_id, 3, now, StopCause::Coordinator);
            if outcome.is_ok() {
                tx.commit()?;
            }
            Ok(outcome)
        })
        .unwrap();
    outcome.unwrap();
}

#[test]
fn preamble_names_scratch_dir_and_solution_check_only_for_code() {
    let task_id = OrchTaskId::from("task_1");
    let dispatch_id = OrchDispatchId::from("disp_1");
    let text = |kind, tools| {
        worker_preamble(&WorkerPreambleInput {
            task_id: &task_id,
            dispatch_id: &dispatch_id,
            task_spec: "x",
            depth: 1,
            max_depth: 1,
            base_behind: None,
            tools,
            kind,
        })
    };
    let code = text(Some(WorkerKind::Code), PreambleTools::Internal);
    assert!(code.contains(".windagent/tmp/") && code.contains("solution_check"));
    // FW10: skill bundled cũng dặn như vậy (test trong `bundled_skills`).
    assert!(code.contains("do not delete them"));
    assert!(code.contains("start the summary with \"NOT MET:\""));
    assert!(code.ends_with("=== TASK ===\nx"));
    let docs = text(Some(WorkerKind::Docs), PreambleTools::Internal);
    assert!(docs.contains(".windagent/tmp/") && !docs.contains("solution_check"));
    assert!(!text(None, PreambleTools::ExternalMcp).contains(".windagent"));
}

#[test]
fn worker_scratch_files_do_not_show_in_git_status() {
    let repo = tempdir().unwrap();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(repo.path())
            .args(args)
            .output()
            .expect("git");
        assert!(output.status.success(), "git {args:?}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    git(&["init", "-q"]);
    ignore_scratch(repo.path());
    ignore_scratch(repo.path());
    std::fs::write(repo.path().join(".windagent/tmp/gen.py"), "pass\n").unwrap();
    std::fs::write(repo.path().join("solution.py"), "pass\n").unwrap();
    assert_eq!(
        git(&["status", "--porcelain", "-uall"]).trim(),
        "?? solution.py"
    );
}

#[test]
fn only_an_explicit_read_only_task_skips_the_draft_reminder() {
    for yes in [
        "Read-only review of src/a.rs",
        "Find the bug. Do not modify files.",
        "Khảo sát và chỉ báo cáo",
    ] {
        assert!(report_only(yes), "{yes}");
    }
    for no in ["Implement solve() in solution.py", "Fix the failing test"] {
        assert!(!report_only(no), "{no}");
    }
}

#[test]
fn preamble_contains_all_required_sections_and_task_last() {
    let task_id = OrchTaskId::from("task_abc123");
    let dispatch_id = OrchDispatchId::from("disp_xyz789");
    let text = worker_preamble(&WorkerPreambleInput {
        task_id: &task_id,
        dispatch_id: &dispatch_id,
        task_spec: "Edit the file and report back.",
        depth: 1,
        max_depth: 2,
        base_behind: None,
        tools: PreambleTools::Internal,
        kind: None,
    });
    for needle in [
        "You are a dispatched worker.",
        "Your task ID is: task_abc123",
        "Your dispatch ID is: disp_xyz789",
        "The coordinator cannot see this session.",
        "finish with one orch_done",
        "Use orch_note for passive progress (up to 500 characters); it does not wake the coordinator.",
        "Ask the coordinator with orch_ask, then end your turn; you will be woken with the answer.",
        "Never use a local question prompt such as AskUserQuestion; the coordinator cannot see or answer it.",
        "Send orch_done exactly once, even on failure",
        "outcome succeeded means you finished the task even if results are bad (for example tests found bugs); failed means only that you could not finish (for example no access to the repository). List the problems in the summary.",
        "The summary is three sentences: what you did, what you found, what is left. Add files_modified only with real values.",
        "Unless the task asks you to keep waiting, if your work is waiting on CI or a review, send orch_done now and say what is still pending; task waiting instructions override this rule.",
        "Do only this task, yourself: no subagents or helper workers unless the task asks.",
        "orch_done ends your turn for this task: return to an idle prompt. Do not start other work, do not run a sleep/poll loop, and do not keep checking for mail. A direct instruction from the user takes precedence over this idle rule.",
        "If the task asks for helper workers, start them with orch_start; they report to you. Wait until every helper has settled before reporting your own, and name any that failed. Nesting is capped at depth 2.",
    ] {
        assert!(text.contains(needle), "missing {needle:?} in:\n{text}");
    }
    assert!(
        text.ends_with("=== TASK ===\nEdit the file and report back."),
        "{text}"
    );
    assert!(!text.contains("worktree HEAD"), "{text}");
}

#[test]
fn preamble_omits_helper_section_at_max_depth_and_varies_cap() {
    let task_id = OrchTaskId::from("task_a");
    let dispatch_id = OrchDispatchId::from("disp_b");
    let depth_two = worker_preamble(&WorkerPreambleInput {
        task_id: &task_id,
        dispatch_id: &dispatch_id,
        task_spec: "spec",
        depth: 2,
        max_depth: 2,
        base_behind: None,
        tools: PreambleTools::Internal,
        kind: None,
    });
    assert!(
        !depth_two.contains("If the task asks for helper workers"),
        "{depth_two}"
    );
    assert!(!depth_two.contains("orch_start"), "{depth_two}");
    assert!(!depth_two.contains("Nesting is capped"), "{depth_two}");
    assert!(depth_two.contains("orch_ask"));
    assert!(depth_two.contains("orch_done"));

    let custom_cap = worker_preamble(&WorkerPreambleInput {
        task_id: &task_id,
        dispatch_id: &dispatch_id,
        task_spec: "spec",
        depth: 1,
        max_depth: 4,
        base_behind: None,
        tools: PreambleTools::Internal,
        kind: None,
    });
    assert!(
        custom_cap.contains("Nesting is capped at depth 4."),
        "{custom_cap}"
    );
}

#[test]
fn preamble_includes_base_behind_only_when_behind_is_positive() {
    let task_id = OrchTaskId::from("task_a");
    let dispatch_id = OrchDispatchId::from("disp_b");
    let info = windagent_scm::worktree::base::BaseBehind {
        base: "main".to_string(),
        behind: 3,
        subjects: vec![
            "one".to_string(),
            "two".to_string(),
            "three".to_string(),
            "four".to_string(),
            "five".to_string(),
        ],
    };
    let text = worker_preamble(&WorkerPreambleInput {
        task_id: &task_id,
        dispatch_id: &dispatch_id,
        task_spec: "spec",
        depth: 1,
        max_depth: 2,
        base_behind: Some(&info),
        tools: PreambleTools::Internal,
        kind: None,
    });
    assert!(
        text.contains("Your worktree HEAD is 3 commits behind main."),
        "{text}"
    );
    for subject in ["one", "two", "three", "four", "five"] {
        assert!(text.contains(subject), "{text}");
    }
    assert!(
        text.contains("If any look relevant to your task, either pull them in or escalate to the coordinator before starting."),
        "{text}"
    );

    let zero = windagent_scm::worktree::base::BaseBehind {
        base: "main".to_string(),
        behind: 0,
        subjects: Vec::new(),
    };
    let no_warning = worker_preamble(&WorkerPreambleInput {
        task_id: &task_id,
        dispatch_id: &dispatch_id,
        task_spec: "spec",
        depth: 1,
        max_depth: 2,
        base_behind: Some(&zero),
        tools: PreambleTools::Internal,
        kind: None,
    });
    assert!(!no_warning.contains("worktree HEAD"), "{no_warning}");
}

#[test]
fn browser_tools_only_reach_the_web_kind_with_the_browser_enabled() {
    let has = |kind, enabled| {
        worker_tools(1, 2, kind, enabled, None)
            .names()
            .iter()
            .any(|name| name.starts_with("browser_"))
    };
    assert!(has(Some(WorkerKind::Web), true));
    assert!(!has(Some(WorkerKind::Web), false));
    for kind in [None, Some(WorkerKind::Code), Some(WorkerKind::Docs)] {
        assert!(!has(kind, true), "{kind:?}");
    }
    let web = worker_tools(1, 2, Some(WorkerKind::Web), true, None).names();
    for name in windagent_tools_web::browser::BROWSER_TOOL_NAMES {
        assert!(web.contains(&name.to_string()), "web thiếu {name}");
    }
}

#[test]
fn desktop_tools_reach_only_untyped_and_desktop_workers() {
    let service: Arc<dyn DesktopService> = crate::desktop::worker::WorkerDesktop::new(Arc::new(
        crate::desktop::worker::SharedDesktop(Arc::new(windagent_desktop_control::LocalDesktop)),
    ));
    for (kind, expected) in [
        (None, true),
        (Some(WorkerKind::Desktop), true),
        (Some(WorkerKind::Code), false),
        (Some(WorkerKind::Web), false),
    ] {
        let names = worker_tools(1, 2, kind, true, Some(service.clone())).names();
        assert_eq!(
            names.contains(&"desktop_act".to_string()),
            expected,
            "{kind:?}"
        );
    }
}

#[test]
fn worker_registry_exposes_worker_tools_and_depth_limits() {
    let depth_one = worker_registry(1, 2);
    let names = depth_one.names();
    for name in [
        "orch_ask",
        "orch_note",
        "orch_done",
        "orch_start",
        "spawn_agent",
    ] {
        assert!(
            names.contains(&name.to_string()),
            "depth1 missing {name}: {names:?}"
        );
    }
    for name in [
        "orch_plan",
        "orch_status",
        "orch_reply",
        "orch_gate",
        "orch_stop",
        "orch_retry",
    ] {
        assert!(
            !names.contains(&name.to_string()),
            "depth1 must not have {name}: {names:?}"
        );
    }
    let depth_two = worker_registry(2, 2);
    let names = depth_two.names();
    for name in ["orch_ask", "orch_note", "orch_done"] {
        assert!(
            names.contains(&name.to_string()),
            "depth2 missing {name}: {names:?}"
        );
    }
    for name in ["orch_start", "spawn_agent"] {
        assert!(
            !names.contains(&name.to_string()),
            "depth2 must not have {name}: {names:?}"
        );
    }
}

#[test]
fn mark_worker_started_moves_pending_to_dispatched_and_records_session() {
    let (store, _dir) = open_store();
    let task = sample_task(&OrchRunId::from("run_unused"), "Task");
    let dispatch = start_dispatch_on(&store, &task);
    assert_eq!(dispatch.depth, SafeU64::new(1));
    let session_id = SessionId::from("sess_worker_1");
    let started =
        mark_worker_started(&store, &dispatch.id, &session_id, SafeU64::new(3_000)).unwrap();
    assert_eq!(started.state, OrchDispatchState::Dispatched);
    assert_eq!(started.worker.state, OrchWorkerState::Ready);
    assert_eq!(started.worker.session_id.as_ref(), Some(&session_id));
    let stored = store.get_orch_dispatch(&dispatch.id).unwrap().unwrap();
    assert_eq!(stored.state, OrchDispatchState::Dispatched);
    assert_eq!(stored.worker.session_id.as_ref(), Some(&session_id));

    let again =
        mark_worker_started(&store, &dispatch.id, &session_id, SafeU64::new(3_100)).unwrap_err();
    assert_eq!(again.code(), &ErrorCode::StaleDispatch);
}

#[test]
fn complete_worker_dispatch_sends_once_and_rejects_second_done() {
    let (store, _dir) = open_store();
    let task = sample_task(&OrchRunId::from("run_unused"), "Task");
    let dispatch = start_dispatch_on(&store, &task);
    let session_id = SessionId::from("sess_worker_2");
    mark_worker_started(&store, &dispatch.id, &session_id, SafeU64::new(3_000)).unwrap();
    let request = CompleteDispatchRequest {
        method: "orch_done".to_string(),
        request_id: format!("{}:call-1", dispatch.id),
        dispatch_id: dispatch.id.clone(),
        outcome: OrchOutcome::Succeeded,
        summary: Some("Did it. Found it. Done.".to_string()),
        files_modified: vec!["a.txt".to_string()],
        changeset_id: None,
    };
    let draft = done_draft(
        &dispatch,
        "agent:internal",
        OrchOutcome::Succeeded,
        "Did it. Found it. Done.",
    );
    let outcome =
        complete_worker_dispatch(&store, &request, &draft, 3, SafeU64::new(3_500)).unwrap();
    assert!(!outcome.replayed);
    let completion = &outcome.result.completion;
    assert_eq!(completion.dispatch.state, OrchDispatchState::Completed);
    assert_eq!(completion.dispatch.worker.state, OrchWorkerState::Succeeded);
    assert_eq!(completion.task.state, OrchTaskState::Completed);
    let message = outcome.result.worker_done.as_ref().unwrap();
    assert_eq!(message.kind, OrchMessageKind::WorkerDone);
    assert_eq!(message.r#from, "agent:internal");
    assert_eq!(message.dispatch_id.as_ref(), Some(&dispatch.id));
    assert_eq!(message.to, run_mailbox(&dispatch.run_id));

    let batch = receive_batch(
        &store,
        &run_mailbox(&dispatch.run_id),
        None,
        SafeU64::new(3_600),
    )
    .unwrap()
    .expect("worker_done batch");
    assert_eq!(batch.messages.len(), 1);
    assert_eq!(batch.messages[0].id, message.id);

    // Same (method, request_id) + same payload: replay, no duplicate mail.
    let replayed =
        complete_worker_dispatch(&store, &request, &draft, 3, SafeU64::new(3_700)).unwrap();
    assert!(replayed.replayed);
    assert_eq!(
        replayed.result.completion.dispatch.id,
        completion.dispatch.id
    );
    let all = store.list_orch_messages(&dispatch.run_id, false).unwrap();
    assert_eq!(
        all.iter()
            .filter(|m| m.kind == OrchMessageKind::WorkerDone)
            .count(),
        1
    );

    // A second orch_done with a fresh request id is stale_dispatch.
    let second = CompleteDispatchRequest {
        request_id: format!("{}:call-2", dispatch.id),
        ..request.clone()
    };
    let error =
        complete_worker_dispatch(&store, &second, &draft, 3, SafeU64::new(3_800)).unwrap_err();
    assert_eq!(error.code(), &ErrorCode::StaleDispatch);
    assert_eq!(
        store
            .list_orch_messages(&dispatch.run_id, false)
            .unwrap()
            .iter()
            .filter(|m| m.kind == OrchMessageKind::WorkerDone)
            .count(),
        1
    );
}

#[test]
fn failed_completion_with_low_threshold_trips_breaker_and_escalates() {
    let (store, _dir) = open_store();
    let task = sample_task(&OrchRunId::from("run_unused"), "Task");
    let dispatch = start_dispatch_on(&store, &task);
    mark_worker_started(
        &store,
        &dispatch.id,
        &SessionId::from("sess_w"),
        SafeU64::new(3_000),
    )
    .unwrap();
    let request = CompleteDispatchRequest {
        method: "orch_worker_exit".to_string(),
        request_id: format!("{}:turn_1", dispatch.id),
        dispatch_id: dispatch.id.clone(),
        outcome: OrchOutcome::Failed,
        summary: Some("worker ended turn without orch_done: turn completed".to_string()),
        files_modified: Vec::new(),
        changeset_id: None,
    };
    let draft = done_draft(
        &dispatch,
        "system",
        OrchOutcome::Failed,
        "worker ended turn without orch_done: turn completed",
    );
    let outcome =
        complete_worker_dispatch(&store, &request, &draft, 1, SafeU64::new(3_500)).unwrap();
    let completion = &outcome.result.completion;
    assert_eq!(completion.dispatch.state, OrchDispatchState::CircuitBroken);
    assert_eq!(completion.task.state, OrchTaskState::Failed);
    assert_eq!(completion.dispatch.worker.state, OrchWorkerState::Failed);
    assert!(completion.escalation.is_some());
    let message = outcome.result.worker_done.as_ref().unwrap();
    assert_eq!(message.r#from, "system");
    assert_eq!(message.kind, OrchMessageKind::WorkerDone);
    let kinds: Vec<OrchMessageKind> = store
        .list_orch_messages(&dispatch.run_id, false)
        .unwrap()
        .iter()
        .map(|message| message.kind)
        .collect();
    assert!(kinds.contains(&OrchMessageKind::Escalation), "{kinds:?}");
    assert_eq!(
        kinds
            .iter()
            .filter(|kind| **kind == OrchMessageKind::WorkerDone)
            .count(),
        1
    );
}

#[test]
fn settle_worker_stopped_and_stop_unknown_paths() {
    let (store, _dir) = open_store();
    // Settle stopped path.
    let task = sample_task(&OrchRunId::from("run_unused"), "Task stop");
    let dispatch = start_dispatch_on(&store, &task);
    let session_id = SessionId::from("sess_stop");
    mark_worker_started(&store, &dispatch.id, &session_id, SafeU64::new(3_000)).unwrap();
    stop_to_stopping(&store, &dispatch.id, SafeU64::new(3_100));
    let settlement = WorkerStopSettlement {
        summary: "stopped by coordinator".to_string(),
        files_modified: Vec::new(),
        changeset_id: None,
        cause: StopCause::Coordinator,
    };
    let settled = settle_worker_stopped(
        &store,
        &dispatch.id,
        &settlement,
        3,
        SafeU64::new(3_200),
        None,
    )
    .unwrap();
    assert_eq!(settled.dispatch.state, OrchDispatchState::Failed);
    assert_eq!(settled.dispatch.worker.state, OrchWorkerState::Stopped);
    assert_eq!(
        settled.task.as_ref().map(|task| task.state),
        Some(OrchTaskState::Ready)
    );
    let message = settled.worker_done.as_ref().unwrap();
    assert_eq!(message.r#from, "system");
    assert_eq!(message.kind, OrchMessageKind::WorkerDone);
    assert!(message.body.contains("outcome: failed"));

    // Stop unknown path.
    let task2 = sample_task(&OrchRunId::from("run_unused"), "Task unknown");
    let dispatch2 = start_dispatch_on(&store, &task2);
    mark_worker_started(
        &store,
        &dispatch2.id,
        &SessionId::from("sess_u"),
        SafeU64::new(4_000),
    )
    .unwrap();
    stop_to_stopping(&store, &dispatch2.id, SafeU64::new(4_100));
    let (unknown, mail) = mark_worker_stop_unknown(
        &store,
        &dispatch2.id,
        "stop not confirmed",
        SafeU64::new(4_200),
    )
    .unwrap();
    assert_eq!(unknown.state, OrchDispatchState::Dispatched);
    assert_eq!(unknown.worker.state, OrchWorkerState::StopUnknown);
    let mail = mail.expect("status mail");
    assert_eq!(mail.kind, OrchMessageKind::Status);
    assert_eq!(mail.r#from, "system");
    assert!(mail.body.contains("stop not confirmed"), "{}", mail.body);
    let (_, again) = mark_worker_stop_unknown(
        &store,
        &dispatch2.id,
        "stop not confirmed",
        SafeU64::new(4_300),
    )
    .unwrap();
    assert!(again.is_none());
    assert_eq!(
        store
            .list_orch_messages(&dispatch2.run_id, false)
            .unwrap()
            .iter()
            .filter(|m| m.kind == OrchMessageKind::Status)
            .count(),
        1
    );
}

#[test]
fn fail_worker_launch_settles_pending_dispatch_once_and_rearms_stuck() {
    let (store, _dir) = open_store();
    let task = sample_task(&OrchRunId::from("run_unused"), "Task fail");
    let dispatch = start_dispatch_on(&store, &task);
    let settled = fail_worker_launch(
        &store,
        &dispatch.id,
        "worktree create failed",
        3,
        SafeU64::new(3_000),
        None,
    )
    .unwrap()
    .expect("settled");
    assert_eq!(settled.dispatch.state, OrchDispatchState::Failed);
    assert_eq!(settled.dispatch.worker.state, OrchWorkerState::Failed);
    assert_eq!(
        settled.task.as_ref().map(|task| task.state),
        Some(OrchTaskState::Ready)
    );
    let message = settled.worker_done.as_ref().unwrap();
    assert_eq!(message.r#from, "system");
    assert!(message.body.contains("worktree create failed"));
    let second =
        fail_worker_launch(&store, &dispatch.id, "again", 3, SafeU64::new(3_100), None).unwrap();
    assert!(second.is_none());
    assert_eq!(
        store
            .list_orch_messages(&dispatch.run_id, false)
            .unwrap()
            .iter()
            .filter(|m| m.kind == OrchMessageKind::WorkerDone)
            .count(),
        1
    );
}

#[test]
fn helper_start_enforces_max_depth_and_run_ownership() {
    let (store, _dir) = open_store();
    let owner = SessionId::from("sess_coord");
    let plan = plan_in_store(
        &store,
        &owner,
        OrchPlanParams {
            objective: Some("Ship".to_string()),
            run_id: None,
            tasks: vec![
                OrchPlanTask {
                    key: "a".to_string(),
                    title: "A".to_string(),
                    spec: "A".to_string(),
                    deps: Vec::new(),
                    parent_key: None,
                },
                OrchPlanTask {
                    key: "b".to_string(),
                    title: "B".to_string(),
                    spec: "B".to_string(),
                    deps: Vec::new(),
                    parent_key: None,
                },
            ],
        },
        SafeU64::new(1_000),
    )
    .unwrap();
    let task_b = plan.tasks[1].id.clone();
    let params = OrchStartParams {
        task_id: task_b.as_str().to_string(),
        agent: "internal".to_string(),
        model_ref: None,
        effort: None,
        kind: None,
        isolation: OrchIsolation::Shared,
        worktree_id: None,
    };
    let max_depth = 2;
    let depth_two = OrchestrationWorkerContext {
        run_id: plan.run_id.clone(),
        task_id: plan.tasks[0].id.clone(),
        task_title: "Task parent".to_string(),
        dispatch_id: OrchDispatchId::from("disp_parent"),
        parent_dispatch_id: None,
        depth: 2,
        max_depth,
        agent: "internal".to_string(),
    };
    let error = start_helper_in_store(
        &store,
        &depth_two,
        params.clone(),
        SafeU64::new(1_100),
        max_depth,
    )
    .unwrap_err();
    assert!(
        error.starts_with("invalid_params:") && error.contains("cannot start helper"),
        "{error}"
    );

    let depth_one = OrchestrationWorkerContext {
        depth: 1,
        ..depth_two.clone()
    };
    let started = start_helper_in_store(
        &store,
        &depth_one,
        params.clone(),
        SafeU64::new(1_200),
        max_depth,
    )
    .unwrap();
    let dispatch = store
        .get_orch_dispatch(&started.dispatch_id)
        .unwrap()
        .unwrap();
    assert_eq!(dispatch.depth, SafeU64::new(2));

    // Coordinator start with max_depth 0 is rejected; an external agent
    // (PH13) requires isolation=worktree.
    let zero = start_in_store(&store, &owner, params.clone(), SafeU64::new(1_300), 0).unwrap_err();
    assert!(
        zero.starts_with("invalid_params:") && zero.contains("max_depth"),
        "{zero}"
    );
    let external = start_in_store(
        &store,
        &owner,
        OrchStartParams {
            agent: "codex".to_string(),
            ..params.clone()
        },
        SafeU64::new(1_300),
        2,
    )
    .unwrap_err();
    assert!(
        external.starts_with("invalid_params:") && external.contains("worktree"),
        "{external}"
    );
}
#[test]
fn external_mcp_preamble_uses_ask_note_done_without_helpers_and_mentions_approval() {
    let task_id = OrchTaskId::from("task_ext");
    let dispatch_id = OrchDispatchId::from("disp_ext");
    let text = worker_preamble(&WorkerPreambleInput {
        task_id: &task_id,
        dispatch_id: &dispatch_id,
        task_spec: "Do the external task.",
        depth: 1,
        max_depth: 2,
        base_behind: None,
        tools: PreambleTools::ExternalMcp,
        kind: None,
    });
    for needle in [
        "finish with one done",
        "Use note for passive progress",
        "Ask the coordinator with ask, then end your turn",
        "Send done exactly once, even on failure",
        "If a tool permission request is paused, end your turn; you will be woken with the decision. If it is granted, retry the same action; if it is denied, do not repeat it.",
        "=== TASK ===\nDo the external task.",
    ] {
        assert!(text.contains(needle), "missing {needle:?} in:\n{text}");
    }
    assert!(
        !text.contains("If the task asks for helper workers"),
        "{text}"
    );
    assert!(!text.contains("orch_start"), "{text}");
}

#[test]
fn dispatch_effort_maps_to_reasoning_effort_and_ignores_unknown() {
    assert_eq!(ReasoningEffort::parse("low"), Some(ReasoningEffort::Low));
    assert_eq!(
        ReasoningEffort::parse(" Medium "),
        Some(ReasoningEffort::Medium)
    );
    assert_eq!(ReasoningEffort::parse("high"), Some(ReasoningEffort::High));
    assert_eq!(ReasoningEffort::parse("xhigh"), None);
}
