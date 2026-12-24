use tempfile::TempDir;
use tempfile::tempdir;
use windagent_orchestration_api::{OrchIsolation, OrchRun, OrchTaskState, OrchWorker};
use windagent_types::SessionId;

use super::*;

fn open_store() -> (OrchStore, TempDir) {
    let dir = tempdir().unwrap();
    let store = OrchStore::open_file(&dir.path().join("scheduler.sqlite")).unwrap();
    (store, dir)
}

fn insert_run(store: &OrchStore, id: &str) -> OrchRunId {
    let run_id = OrchRunId::from(id);
    store
        .insert_orch_run(&OrchRun {
            id: run_id.clone(),
            objective: "mailbox test".to_string(),
            coordinator_session_id: SessionId::from("sess-coord"),
            created_ms: SafeU64::new(1_000),
            updated_ms: SafeU64::new(1_000),
        })
        .unwrap();
    run_id
}

fn make_task(run_id: &OrchRunId, id: &str) -> OrchTask {
    OrchTask {
        id: OrchTaskId::from(id),
        run_id: run_id.clone(),
        kind: Default::default(),
        parent_id: None,
        title: format!("Task {id}"),
        spec: "spec".to_string(),
        deps: Vec::new(),
        state: OrchTaskState::Ready,
        result: None,
        note: None,
        attempt: SafeU64::new(0),
        created_ms: SafeU64::new(100),
        updated_ms: SafeU64::new(100),
    }
}

fn insert_dispatch(
    store: &OrchStore,
    run_id: &OrchRunId,
    id: &str,
    state: OrchDispatchState,
    worker_state: OrchWorkerState,
    agent: &str,
) -> OrchDispatchId {
    let dispatch_id = OrchDispatchId::from(id);
    store
        .insert_orch_dispatch(&OrchDispatch {
            id: dispatch_id.clone(),
            run_id: run_id.clone(),
            task_id: OrchTaskId::from("task_any"),
            retry_of: None,
            state,
            worker: OrchWorker {
                agent: agent.to_string(),
                model_ref: None,
                effort: None,
                kind: None,
                isolation: OrchIsolation::Shared,
                worktree_id: None,
                session_id: None,
                state: worker_state,
                last_error: None,
            },
            depth: SafeU64::new(0),
            outcome: None,
            summary: None,
            files_modified: Vec::new(),
            changeset_id: None,
            created_ms: SafeU64::new(100),
            updated_ms: SafeU64::new(100),
        })
        .unwrap();
    dispatch_id
}

fn coordinator_send(
    run_id: &OrchRunId,
    to: &str,
    kind: OrchMessageKind,
    subject: &str,
) -> SendMessage {
    SendMessage {
        run_id: run_id.clone(),
        from: "coordinator".to_string(),
        sender_dispatch_id: None,
        to: to.to_string(),
        kind,
        subject: subject.to_string(),
        body: format!("body of {subject}"),
        thread_id: None,
    }
}

fn worker_send(
    run_id: &OrchRunId,
    sender: &OrchDispatchId,
    agent: &str,
    to: &str,
    kind: OrchMessageKind,
    subject: &str,
) -> SendMessage {
    SendMessage {
        run_id: run_id.clone(),
        from: format!("agent:{agent}"),
        sender_dispatch_id: Some(sender.clone()),
        to: to.to_string(),
        kind,
        subject: subject.to_string(),
        body: format!("body of {subject}"),
        thread_id: None,
    }
}

fn subjects(batch: &DeliveryBatch) -> Vec<&str> {
    batch
        .messages
        .iter()
        .map(|message| message.subject.as_str())
        .collect()
}

#[test]
fn fifo_order_follows_send_order_even_with_the_same_created_ms() {
    let (store, _dir) = open_store();
    let run_id = insert_run(&store, "run_1");
    let dispatch = insert_dispatch(
        &store,
        &run_id,
        "disp_1",
        OrchDispatchState::Dispatched,
        OrchWorkerState::Ready,
        "internal",
    );
    let mailbox = dispatch_mailbox(&dispatch);
    let now = SafeU64::new(5_000);
    let first = send_message(
        &store,
        &coordinator_send(&run_id, &mailbox, OrchMessageKind::Status, "first"),
        &SendOptions::default(),
        now,
    )
    .unwrap();
    let second = send_message(
        &store,
        &coordinator_send(&run_id, &mailbox, OrchMessageKind::Status, "second"),
        &SendOptions::default(),
        now,
    )
    .unwrap();
    let third = send_message(
        &store,
        &coordinator_send(&run_id, &mailbox, OrchMessageKind::Status, "third"),
        &SendOptions::default(),
        now,
    )
    .unwrap();
    assert_eq!(first.created_ms, second.created_ms);
    assert_eq!(second.created_ms, third.created_ms);

    let batch = receive_batch(&store, &mailbox, None, SafeU64::new(6_000))
        .unwrap()
        .expect("batch");
    assert_eq!(subjects(&batch), vec!["first", "second", "third"]);
    assert_eq!(
        batch
            .messages
            .iter()
            .map(|m| m.id.clone())
            .collect::<Vec<_>>(),
        vec![first.id.clone(), second.id.clone(), third.id.clone()]
    );
    ack_batch(&store, &mailbox, &batch.batch_id, SafeU64::new(6_100)).unwrap();

    // New messages sent in the same millisecond keep their order too.
    send_message(
        &store,
        &coordinator_send(&run_id, &mailbox, OrchMessageKind::Status, "fourth"),
        &SendOptions::default(),
        now,
    )
    .unwrap();
    send_message(
        &store,
        &coordinator_send(&run_id, &mailbox, OrchMessageKind::Status, "fifth"),
        &SendOptions::default(),
        now,
    )
    .unwrap();
    let next = receive_batch(&store, &mailbox, None, SafeU64::new(7_000))
        .unwrap()
        .expect("second batch");
    assert_eq!(subjects(&next), vec!["fourth", "fifth"]);
}

#[test]
fn acked_batch_is_never_redelivered_and_ack_is_idempotent() {
    let (store, _dir) = open_store();
    let run_id = insert_run(&store, "run_1");
    let dispatch = insert_dispatch(
        &store,
        &run_id,
        "disp_1",
        OrchDispatchState::Dispatched,
        OrchWorkerState::Ready,
        "internal",
    );
    let mailbox = dispatch_mailbox(&dispatch);
    send_message(
        &store,
        &coordinator_send(&run_id, &mailbox, OrchMessageKind::Status, "one"),
        &SendOptions::default(),
        SafeU64::new(1_000),
    )
    .unwrap();
    let batch = receive_batch(&store, &mailbox, None, SafeU64::new(2_000))
        .unwrap()
        .expect("batch");
    assert_eq!(subjects(&batch), vec!["one"]);
    let acked = ack_batch(&store, &mailbox, &batch.batch_id, SafeU64::new(2_100)).unwrap();
    assert_eq!(acked.messages[0].acknowledged_ms, Some(SafeU64::new(2_100)));
    assert!(
        receive_batch(&store, &mailbox, None, SafeU64::new(2_200))
            .unwrap()
            .is_none(),
        "an acknowledged batch must not come back"
    );
    // Acking again keeps the first acknowledgement timestamp.
    let again = ack_batch(&store, &mailbox, &batch.batch_id, SafeU64::new(9_000)).unwrap();
    assert_eq!(again.messages[0].acknowledged_ms, Some(SafeU64::new(2_100)));
    let stored = store
        .get_orch_message(&batch.messages[0].id)
        .unwrap()
        .unwrap();
    assert_eq!(stored.acknowledged_ms, Some(SafeU64::new(2_100)));
    // A new message starts a new batch with only that message.
    send_message(
        &store,
        &coordinator_send(&run_id, &mailbox, OrchMessageKind::Status, "two"),
        &SendOptions::default(),
        SafeU64::new(3_000),
    )
    .unwrap();
    let next = receive_batch(&store, &mailbox, None, SafeU64::new(3_100))
        .unwrap()
        .expect("next batch");
    assert_ne!(next.batch_id, batch.batch_id);
    assert_eq!(subjects(&next), vec!["two"]);
}

#[test]
fn unacked_batch_is_redelivered_after_reopening_the_db() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("scheduler.sqlite");
    let store = OrchStore::open_file(&path).unwrap();
    let run_id = insert_run(&store, "run_1");
    let dispatch = insert_dispatch(
        &store,
        &run_id,
        "disp_1",
        OrchDispatchState::Dispatched,
        OrchWorkerState::Ready,
        "internal",
    );
    let mailbox = dispatch_mailbox(&dispatch);
    send_message(
        &store,
        &coordinator_send(&run_id, &mailbox, OrchMessageKind::Status, "one"),
        &SendOptions::default(),
        SafeU64::new(1_000),
    )
    .unwrap();
    let batch = receive_batch(&store, &mailbox, None, SafeU64::new(2_000))
        .unwrap()
        .expect("batch");
    drop(store);

    let reopened = OrchStore::open_file(&path).unwrap();
    let again = receive_batch(&reopened, &mailbox, None, SafeU64::new(3_000))
        .unwrap()
        .expect("redelivered batch");
    assert_eq!(again.batch_id, batch.batch_id);
    assert_eq!(subjects(&again), vec!["one"]);
    assert_eq!(again.messages[0].delivered_ms, Some(SafeU64::new(2_000)));
    assert_eq!(
        reopened.list_orch_deliveries(&mailbox).unwrap().len(),
        1,
        "redelivery reuses the open batch rows"
    );
    ack_batch(&reopened, &mailbox, &again.batch_id, SafeU64::new(3_100)).unwrap();
    assert!(
        receive_batch(&reopened, &mailbox, None, SafeU64::new(3_200))
            .unwrap()
            .is_none()
    );
}

#[test]
fn worker_done_to_group_is_rejected() {
    let (store, _dir) = open_store();
    let run_id = insert_run(&store, "run_1");
    let sender = insert_dispatch(
        &store,
        &run_id,
        "disp_a",
        OrchDispatchState::Dispatched,
        OrchWorkerState::Ready,
        "internal",
    );
    insert_dispatch(
        &store,
        &run_id,
        "disp_b",
        OrchDispatchState::Dispatched,
        OrchWorkerState::Ready,
        "codex",
    );
    for to in ["@all", "@idle", "@codex"] {
        let error = send_message(
            &store,
            &worker_send(
                &run_id,
                &sender,
                "internal",
                to,
                OrchMessageKind::WorkerDone,
                "done",
            ),
            &SendOptions::default(),
            SafeU64::new(1_000),
        )
        .unwrap_err();
        assert_eq!(error.code(), &ErrorCode::InvalidParams, "to={to}");
    }
    // Coordinator worker_done to a group is rejected as well.
    let error = send_message(
        &store,
        &coordinator_send(&run_id, "@all", OrchMessageKind::WorkerDone, "done"),
        &SendOptions::default(),
        SafeU64::new(1_000),
    )
    .unwrap_err();
    assert_eq!(error.code(), &ErrorCode::InvalidParams);
}

#[test]
fn sender_outside_run_cannot_send_to_group() {
    let (store, _dir) = open_store();
    let run_1 = insert_run(&store, "run_1");
    let run_2 = insert_run(&store, "run_2");
    let foreign_dispatch = insert_dispatch(
        &store,
        &run_1,
        "disp_foreign",
        OrchDispatchState::Dispatched,
        OrchWorkerState::Ready,
        "internal",
    );
    insert_dispatch(
        &store,
        &run_2,
        "disp_target",
        OrchDispatchState::Dispatched,
        OrchWorkerState::Ready,
        "internal",
    );
    let error = send_message(
        &store,
        &worker_send(
            &run_2,
            &foreign_dispatch,
            "internal",
            "@all",
            OrchMessageKind::Status,
            "cross run",
        ),
        &SendOptions::default(),
        SafeU64::new(1_000),
    )
    .unwrap_err();
    assert_eq!(error.code(), &ErrorCode::PolicyDenied);
    // The foreign dispatch is rejected for direct targets too.
    let error = send_message(
        &store,
        &worker_send(
            &run_2,
            &foreign_dispatch,
            "internal",
            "run:run_2",
            OrchMessageKind::Question,
            "cross run",
        ),
        &SendOptions::default(),
        SafeU64::new(1_000),
    )
    .unwrap_err();
    assert_eq!(error.code(), &ErrorCode::PolicyDenied);
}

#[test]
fn group_addresses_expand_within_the_run_and_exclude_the_sender() {
    let (store, _dir) = open_store();
    let run_id = insert_run(&store, "run_1");
    let a = insert_dispatch(
        &store,
        &run_id,
        "disp_a",
        OrchDispatchState::Dispatched,
        OrchWorkerState::Ready,
        "internal",
    );
    let b = insert_dispatch(
        &store,
        &run_id,
        "disp_b",
        OrchDispatchState::Dispatched,
        OrchWorkerState::Ready,
        "codex",
    );
    let c = insert_dispatch(
        &store,
        &run_id,
        "disp_c",
        OrchDispatchState::Pending,
        OrchWorkerState::Starting,
        "codex",
    );
    let d = insert_dispatch(
        &store,
        &run_id,
        "disp_d",
        OrchDispatchState::Completed,
        OrchWorkerState::Succeeded,
        "internal",
    );
    let e = insert_dispatch(
        &store,
        &run_id,
        "disp_e",
        OrchDispatchState::Dispatched,
        OrchWorkerState::Ready,
        "internal",
    );
    let f = insert_dispatch(
        &store,
        &run_id,
        "disp_f",
        OrchDispatchState::Dispatched,
        OrchWorkerState::Stopping,
        "codex",
    );
    // Extra dispatch used only as the host sender of group broadcasts
    // (DES-ORCH-006 requires a dispatch_id on status mail; the host
    // `system` sender names the related dispatch).
    let g = insert_dispatch(
        &store,
        &run_id,
        "disp_g",
        OrchDispatchState::Dispatched,
        OrchWorkerState::Ready,
        "internal",
    );
    let boxes = [&a, &b, &c, &d, &e, &f].map(dispatch_mailbox);
    let group_send = |to: &str, subject: &str| {
        let mut draft = coordinator_send(&run_id, to, OrchMessageKind::Status, subject);
        draft.from = "system".to_string();
        draft.sender_dispatch_id = Some(g.clone());
        draft
    };

    // @all from the host: active dispatches A, B, C, E, F (not D, not the
    // sender G).
    let all = send_message(
        &store,
        &group_send("@all", "all"),
        &SendOptions::default(),
        SafeU64::new(1_000),
    )
    .unwrap();
    assert_eq!(all.to, "@all");
    assert_eq!(all.dispatch_id, Some(g.clone()));
    let got: Vec<bool> = boxes
        .iter()
        .map(|mailbox| {
            receive_batch(&store, mailbox, None, SafeU64::new(2_000))
                .unwrap()
                .is_some()
        })
        .collect();
    assert_eq!(got, vec![true, true, true, false, true, true]);
    for (index, mailbox) in boxes.iter().enumerate() {
        if got[index] {
            let batch = receive_batch(&store, mailbox, None, SafeU64::new(2_000))
                .unwrap()
                .unwrap();
            ack_batch(&store, mailbox, &batch.batch_id, SafeU64::new(2_100)).unwrap();
        }
    }

    // @idle with E busy: only A and B (C starting, F stopping, D inactive).
    let idle = send_message(
        &store,
        &group_send("@idle", "idle"),
        &SendOptions {
            busy_dispatches: std::slice::from_ref(&e),
        },
        SafeU64::new(3_000),
    )
    .unwrap();
    assert_eq!(idle.to, "@idle");
    let got: Vec<bool> = boxes
        .iter()
        .map(|mailbox| {
            receive_batch(&store, mailbox, None, SafeU64::new(3_100))
                .unwrap()
                .is_some()
        })
        .collect();
    assert_eq!(got, vec![true, true, false, false, false, false]);
    for (index, mailbox) in boxes.iter().enumerate() {
        if got[index] {
            let batch = receive_batch(&store, mailbox, None, SafeU64::new(3_100))
                .unwrap()
                .unwrap();
            assert_eq!(subjects(&batch), vec!["idle"]);
            ack_batch(&store, mailbox, &batch.batch_id, SafeU64::new(3_200)).unwrap();
        }
    }

    // @codex: active codex dispatches B, C, F.
    let codex = send_message(
        &store,
        &group_send("@codex", "codex"),
        &SendOptions::default(),
        SafeU64::new(4_000),
    )
    .unwrap();
    assert_eq!(codex.to, "@codex");
    let got: Vec<bool> = boxes
        .iter()
        .map(|mailbox| {
            receive_batch(&store, mailbox, None, SafeU64::new(4_100))
                .unwrap()
                .is_some()
        })
        .collect();
    assert_eq!(got, vec![false, true, true, false, false, true]);
    for (index, mailbox) in boxes.iter().enumerate() {
        if got[index] {
            let batch = receive_batch(&store, mailbox, None, SafeU64::new(4_100))
                .unwrap()
                .unwrap();
            ack_batch(&store, mailbox, &batch.batch_id, SafeU64::new(4_200)).unwrap();
        }
    }

    // Worker A sends to @all: its own dispatch mailbox is excluded.
    let broadcast = send_message(
        &store,
        &worker_send(
            &run_id,
            &a,
            "internal",
            "@all",
            OrchMessageKind::Status,
            "from worker",
        ),
        &SendOptions::default(),
        SafeU64::new(5_000),
    )
    .unwrap();
    assert_eq!(broadcast.dispatch_id, Some(a.clone()));
    let got: Vec<bool> = boxes
        .iter()
        .map(|mailbox| {
            receive_batch(&store, mailbox, None, SafeU64::new(5_100))
                .unwrap()
                .is_some()
        })
        .collect();
    assert_eq!(got, vec![false, true, true, false, true, true]);

    // A group that matches nobody is rejected instead of leaving an
    // unreadable message behind.
    let lonely = insert_run(&store, "run_2");
    insert_dispatch(
        &store,
        &lonely,
        "disp_only",
        OrchDispatchState::Dispatched,
        OrchWorkerState::Starting,
        "internal",
    );
    let error = send_message(
        &store,
        &coordinator_send(&lonely, "@idle", OrchMessageKind::Status, "nobody"),
        &SendOptions::default(),
        SafeU64::new(6_000),
    )
    .unwrap_err();
    assert_eq!(error.code(), &ErrorCode::InvalidParams);
}

#[test]
fn batch_size_limit_splits_pending_messages() {
    let (store, _dir) = open_store();
    let run_id = insert_run(&store, "run_1");
    let dispatch = insert_dispatch(
        &store,
        &run_id,
        "disp_1",
        OrchDispatchState::Dispatched,
        OrchWorkerState::Ready,
        "internal",
    );
    let mailbox = dispatch_mailbox(&dispatch);
    for subject in ["one", "two", "three"] {
        send_message(
            &store,
            &coordinator_send(&run_id, &mailbox, OrchMessageKind::Status, subject),
            &SendOptions::default(),
            SafeU64::new(1_000),
        )
        .unwrap();
    }
    assert!(
        receive_batch(&store, &mailbox, Some(0), SafeU64::new(1_500))
            .unwrap()
            .is_none(),
        "a zero limit creates no batch"
    );
    let first = receive_batch(&store, &mailbox, Some(2), SafeU64::new(2_000))
        .unwrap()
        .expect("first batch");
    assert_eq!(subjects(&first), vec!["one", "two"]);
    // The open batch is returned whole regardless of the new limit.
    let open = receive_batch(&store, &mailbox, Some(1), SafeU64::new(2_050))
        .unwrap()
        .expect("open batch");
    assert_eq!(open.batch_id, first.batch_id);
    assert_eq!(subjects(&open), vec!["one", "two"]);
    ack_batch(&store, &mailbox, &first.batch_id, SafeU64::new(2_100)).unwrap();
    let second = receive_batch(&store, &mailbox, Some(2), SafeU64::new(2_200))
        .unwrap()
        .expect("second batch");
    assert_eq!(subjects(&second), vec!["three"]);
    ack_batch(&store, &mailbox, &second.batch_id, SafeU64::new(2_300)).unwrap();
    assert!(
        receive_batch(&store, &mailbox, Some(2), SafeU64::new(2_400))
            .unwrap()
            .is_none()
    );
}

#[test]
fn derived_message_times_follow_deliveries_across_recipients() {
    let (store, _dir) = open_store();
    let run_id = insert_run(&store, "run_1");
    let a = insert_dispatch(
        &store,
        &run_id,
        "disp_a",
        OrchDispatchState::Dispatched,
        OrchWorkerState::Ready,
        "internal",
    );
    let b = insert_dispatch(
        &store,
        &run_id,
        "disp_b",
        OrchDispatchState::Dispatched,
        OrchWorkerState::Ready,
        "codex",
    );
    let sender = insert_dispatch(
        &store,
        &run_id,
        "disp_sender",
        OrchDispatchState::Dispatched,
        OrchWorkerState::Ready,
        "internal",
    );
    let message = send_message(
        &store,
        &worker_send(
            &run_id,
            &sender,
            "internal",
            "@all",
            OrchMessageKind::Status,
            "both",
        ),
        &SendOptions::default(),
        SafeU64::new(1_000),
    )
    .unwrap();
    assert_eq!(message.delivered_ms, None);
    assert_eq!(message.acknowledged_ms, None);

    let box_a = dispatch_mailbox(&a);
    let box_b = dispatch_mailbox(&b);
    let batch_a = receive_batch(&store, &box_a, None, SafeU64::new(2_000))
        .unwrap()
        .unwrap();
    let stored = store.get_orch_message(&message.id).unwrap().unwrap();
    assert_eq!(stored.delivered_ms, Some(SafeU64::new(2_000)));
    assert_eq!(stored.acknowledged_ms, None);
    assert_eq!(
        store.list_orch_messages(&run_id, true).unwrap().len(),
        1,
        "still unread while one recipient has not acknowledged"
    );

    ack_batch(&store, &box_a, &batch_a.batch_id, SafeU64::new(2_100)).unwrap();
    let stored = store.get_orch_message(&message.id).unwrap().unwrap();
    assert_eq!(stored.acknowledged_ms, None);

    let batch_b = receive_batch(&store, &box_b, None, SafeU64::new(3_000))
        .unwrap()
        .unwrap();
    let stored = store.get_orch_message(&message.id).unwrap().unwrap();
    assert_eq!(
        stored.delivered_ms,
        Some(SafeU64::new(2_000)),
        "delivered_ms is the first delivery"
    );
    assert_eq!(stored.acknowledged_ms, None);

    ack_batch(&store, &box_b, &batch_b.batch_id, SafeU64::new(3_100)).unwrap();
    let stored = store.get_orch_message(&message.id).unwrap().unwrap();
    assert_eq!(stored.acknowledged_ms, Some(SafeU64::new(3_100)));
    assert!(store.list_orch_messages(&run_id, true).unwrap().is_empty());
    assert_eq!(store.list_orch_messages(&run_id, false).unwrap().len(), 1);
}

#[test]
fn progress_note_updates_task_without_creating_messages() {
    let (store, _dir) = open_store();
    let run_id = insert_run(&store, "run_1");
    let task = make_task(&run_id, "task_1");
    store.insert_orch_task(&task).unwrap();

    let note = "ế".repeat(MAX_NOTE_CHARS);
    let updated = set_task_note(&store, &task.id, &note, SafeU64::new(2_000)).unwrap();
    assert_eq!(updated.note.as_deref(), Some(note.as_str()));
    assert_eq!(updated.updated_ms, SafeU64::new(2_000));
    let stored = store.get_orch_task(&task.id).unwrap().unwrap();
    assert_eq!(stored.note.as_deref(), Some(note.as_str()));
    assert_eq!(stored.updated_ms, SafeU64::new(2_000));

    let too_long = "a".repeat(MAX_NOTE_CHARS + 1);
    let error = set_task_note(&store, &task.id, &too_long, SafeU64::new(2_500)).unwrap_err();
    assert_eq!(error.code(), &ErrorCode::InvalidParams);
    let stored = store.get_orch_task(&task.id).unwrap().unwrap();
    assert_eq!(stored.note.as_deref(), Some(note.as_str()));
    assert_eq!(stored.updated_ms, SafeU64::new(2_000));

    let cleared = set_task_note(&store, &task.id, "", SafeU64::new(3_000)).unwrap();
    assert_eq!(cleared.note, None);
    // PH17 card status prefix is validated and stored verbatim in the note.
    for status in ["todo", "in-progress", "in-review", "completed"] {
        let prefixed = format!("[status:{status}] đang làm");
        let updated = set_task_note(&store, &task.id, &prefixed, SafeU64::new(3_100)).unwrap();
        assert_eq!(updated.note.as_deref(), Some(prefixed.as_str()));
    }
    for bad in ["[status:bogus] x", "[status:in_progress] x", "[status:todo"] {
        let error = set_task_note(&store, &task.id, bad, SafeU64::new(3_200)).unwrap_err();
        assert_eq!(error.code(), &ErrorCode::InvalidParams, "{bad}");
    }
    let stored = store.get_orch_task(&task.id).unwrap().unwrap();
    assert_eq!(stored.note.as_deref(), Some("[status:completed] đang làm"));
    let error = set_task_note(
        &store,
        &OrchTaskId::from("task_missing"),
        "x",
        SafeU64::new(3_000),
    )
    .unwrap_err();
    assert_eq!(error.code(), &ErrorCode::NotFound);

    let (messages, recipients): (i64, i64) = store
        .with_conn(|conn| {
            Ok((
                conn.query_row("SELECT COUNT(*) FROM orch_messages", [], |row| row.get(0))?,
                conn.query_row("SELECT COUNT(*) FROM orch_message_recipients", [], |row| {
                    row.get(0)
                })?,
            ))
        })
        .unwrap();
    assert_eq!((messages, recipients), (0, 0));
}

#[test]
fn thread_and_direct_target_validation() {
    let (store, _dir) = open_store();
    let run_1 = insert_run(&store, "run_1");
    let run_2 = insert_run(&store, "run_2");
    let a = insert_dispatch(
        &store,
        &run_1,
        "disp_a",
        OrchDispatchState::Dispatched,
        OrchWorkerState::Ready,
        "internal",
    );
    let other = insert_dispatch(
        &store,
        &run_2,
        "disp_other",
        OrchDispatchState::Dispatched,
        OrchWorkerState::Ready,
        "internal",
    );
    let question = send_message(
        &store,
        &worker_send(
            &run_1,
            &a,
            "internal",
            "run:run_1",
            OrchMessageKind::Question,
            "question",
        ),
        &SendOptions::default(),
        SafeU64::new(1_000),
    )
    .unwrap();
    assert_eq!(question.dispatch_id, Some(a.clone()));
    assert_eq!(question.to, "run:run_1");

    // Valid answer on the same run with thread_id.
    let mut answer = SendMessage {
        thread_id: Some(question.id.as_str().to_string()),
        ..coordinator_send(
            &run_1,
            &dispatch_mailbox(&a),
            OrchMessageKind::Answer,
            "answer",
        )
    };
    let sent = send_message(
        &store,
        &answer,
        &SendOptions::default(),
        SafeU64::new(1_100),
    )
    .unwrap();
    assert_eq!(sent.dispatch_id, Some(a.clone()));
    assert_eq!(sent.thread_id.as_deref(), Some(question.id.as_str()));

    // Thread from another run / missing thread.
    answer.thread_id = Some("msg_missing".to_string());
    assert_eq!(
        send_message(
            &store,
            &answer,
            &SendOptions::default(),
            SafeU64::new(1_200)
        )
        .unwrap_err()
        .code(),
        &ErrorCode::NotFound
    );
    let foreign = send_message(
        &store,
        &coordinator_send(
            &run_2,
            &dispatch_mailbox(&other),
            OrchMessageKind::Status,
            "foreign",
        ),
        &SendOptions::default(),
        SafeU64::new(1_300),
    )
    .unwrap();
    answer.thread_id = Some(foreign.id.as_str().to_string());
    assert_eq!(
        send_message(
            &store,
            &answer,
            &SendOptions::default(),
            SafeU64::new(1_400)
        )
        .unwrap_err()
        .code(),
        &ErrorCode::InvalidParams
    );

    // Cross-run and missing direct targets.
    let error = send_message(
        &store,
        &coordinator_send(&run_1, "run:run_2", OrchMessageKind::Status, "x"),
        &SendOptions::default(),
        SafeU64::new(1_500),
    )
    .unwrap_err();
    assert_eq!(error.code(), &ErrorCode::PolicyDenied);
    let error = send_message(
        &store,
        &coordinator_send(
            &run_1,
            &dispatch_mailbox(&other),
            OrchMessageKind::Status,
            "x",
        ),
        &SendOptions::default(),
        SafeU64::new(1_500),
    )
    .unwrap_err();
    assert_eq!(error.code(), &ErrorCode::PolicyDenied);
    let error = send_message(
        &store,
        &coordinator_send(
            &run_1,
            "dispatch:disp_missing",
            OrchMessageKind::Status,
            "x",
        ),
        &SendOptions::default(),
        SafeU64::new(1_500),
    )
    .unwrap_err();
    assert_eq!(error.code(), &ErrorCode::NotFound);

    // Sender field rules.
    let mut bad = coordinator_send(&run_1, "run:run_1", OrchMessageKind::Status, "x");
    bad.sender_dispatch_id = Some(a.clone());
    assert_eq!(
        send_message(&store, &bad, &SendOptions::default(), SafeU64::new(1_600))
            .unwrap_err()
            .code(),
        &ErrorCode::InvalidParams
    );
    let mut bad = worker_send(
        &run_1,
        &a,
        "internal",
        "run:run_1",
        OrchMessageKind::Status,
        "x",
    );
    bad.sender_dispatch_id = None;
    assert_eq!(
        send_message(&store, &bad, &SendOptions::default(), SafeU64::new(1_600))
            .unwrap_err()
            .code(),
        &ErrorCode::InvalidParams
    );
    let mut bad = coordinator_send(&run_1, "nowhere", OrchMessageKind::Status, "x");
    bad.from = "someone".to_string();
    assert_eq!(
        send_message(&store, &bad, &SendOptions::default(), SafeU64::new(1_600))
            .unwrap_err()
            .code(),
        &ErrorCode::InvalidParams
    );
    assert_eq!(
        send_message(
            &store,
            &coordinator_send(&run_1, "inbox", OrchMessageKind::Status, "x"),
            &SendOptions::default(),
            SafeU64::new(1_600),
        )
        .unwrap_err()
        .code(),
        &ErrorCode::InvalidParams
    );
    assert_eq!(
        receive_batch(&store, "   ", None, SafeU64::new(1_700))
            .unwrap_err()
            .code(),
        &ErrorCode::InvalidParams
    );
    assert_eq!(
        ack_batch(&store, "run:run_1", "batch_missing", SafeU64::new(1_700))
            .unwrap_err()
            .code(),
        &ErrorCode::NotFound
    );

    // Human sender to the run mailbox: dispatch_id stays absent.
    let mut human = coordinator_send(&run_1, "run:run_1", OrchMessageKind::Answer, "human");
    human.from = "human".to_string();
    let sent = send_message(&store, &human, &SendOptions::default(), SafeU64::new(1_800)).unwrap();
    assert_eq!(sent.dispatch_id, None);
}

#[test]
fn system_sender_is_accepted_for_host_messages_with_optional_dispatch() {
    let (store, _dir) = open_store();
    let run_id = insert_run(&store, "run_sys");
    let a = insert_dispatch(
        &store,
        &run_id,
        "disp_sys",
        OrchDispatchState::Dispatched,
        OrchWorkerState::Ready,
        "internal",
    );
    // Host `stuck` is the one dispatch-less kind allowed from `system`.
    let mut draft = coordinator_send(
        &run_id,
        &run_mailbox(&run_id),
        OrchMessageKind::Stuck,
        "stuck",
    );
    draft.from = "system".to_string();
    let plain = send_message(&store, &draft, &SendOptions::default(), SafeU64::new(2_000)).unwrap();
    assert_eq!(plain.from, "system");
    assert_eq!(plain.dispatch_id, None);

    // DES-ORCH-006: escalation/status/... from the host need a dispatch_id.
    let mut escalation = coordinator_send(
        &run_id,
        &run_mailbox(&run_id),
        OrchMessageKind::Escalation,
        "circuit",
    );
    escalation.from = "system".to_string();
    let error = send_message(
        &store,
        &escalation,
        &SendOptions::default(),
        SafeU64::new(2_050),
    )
    .unwrap_err();
    assert_eq!(error.code(), &ErrorCode::InvalidParams);

    escalation.sender_dispatch_id = Some(a.clone());
    let related = send_message(
        &store,
        &escalation,
        &SendOptions::default(),
        SafeU64::new(2_100),
    )
    .unwrap();
    assert_eq!(related.dispatch_id, Some(a.clone()));

    escalation.sender_dispatch_id = Some(OrchDispatchId::from("disp_missing"));
    assert_eq!(
        send_message(
            &store,
            &escalation,
            &SendOptions::default(),
            SafeU64::new(2_200)
        )
        .unwrap_err()
        .code(),
        &ErrorCode::PolicyDenied
    );

    let batch = receive_batch(&store, &run_mailbox(&run_id), None, SafeU64::new(2_300))
        .unwrap()
        .unwrap();
    assert_eq!(batch.messages.len(), 2);
    assert_eq!(batch.messages[0].id, plain.id);
    assert_eq!(batch.messages[1].dispatch_id, Some(a));
}
