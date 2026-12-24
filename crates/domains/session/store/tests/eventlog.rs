mod common;

use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::Path;
use std::time::Duration;

use common::TS;
use serde_json::json;
use tempfile::tempdir;
use windagent_session_api::log::{EventRecord, SessionCreated, SessionKind, StoredEvent};
use windagent_session_store::{
    BatchWriter, MAX_BATCH_EVENTS, append_batch, coalesce_item_deltas, read_log, repair_tail,
};
use windagent_types::{ModelId, ModelRef, ProviderId, SessionId, WorkspaceId};

fn created(session: &SessionId, seq: u64) -> EventRecord {
    EventRecord::at(
        session.clone(),
        seq,
        StoredEvent::SessionCreated(SessionCreated {
            workspace_id: WorkspaceId::from("w"),
            kind: SessionKind::Main,
            parent_session_id: None,
            title: "t".to_string(),
            model_ref: ModelRef {
                provider_id: ProviderId::from("p"),
                model_id: ModelId::from("m"),
            },
        }),
        TS,
    )
}

#[test]
fn torn_batch_returns_complete_batches_only() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("s1.jsonl");
    let session = SessionId::from("s1");
    for batch in 0..3u64 {
        let events = (0..10u64)
            .map(|offset| created(&session, batch * 10 + offset + 1))
            .collect::<Vec<_>>();
        append_batch(&path, &events).unwrap();
    }

    // Crash after four event lines were written but before the sync line.
    {
        let mut raw = OpenOptions::new().append(true).open(&path).unwrap();
        for seq in 31..=34u64 {
            serde_json::to_writer(&mut raw, &created(&session, seq)).unwrap();
            raw.write_all(b"\n").unwrap();
        }
        raw.sync_data().unwrap();
    }

    let read = read_log(&path).unwrap();
    assert_eq!(read.events.len(), 30);
    assert_eq!(read.discarded_lines, 4);
    assert!(read.warning.is_none());
    assert_eq!(
        read.events
            .iter()
            .map(|event| event.seq)
            .collect::<Vec<_>>(),
        (1..=30).collect::<Vec<_>>()
    );
}

#[test]
fn sync_count_mismatch_stops_at_the_last_good_batch() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("s1.jsonl");
    let session = SessionId::from("s1");
    append_batch(&path, &[created(&session, 1), created(&session, 2)]).unwrap();

    let mut raw = OpenOptions::new().append(true).open(&path).unwrap();
    serde_json::to_writer(&mut raw, &created(&session, 3)).unwrap();
    raw.write_all(b"\n").unwrap();
    let sync = json!({
        "v": 1, "type": "sync", "session_id": "s1", "count": 2, "last_seq": 3, "ts": 1
    });
    serde_json::to_writer(&mut raw, &sync).unwrap();
    raw.write_all(b"\n").unwrap();
    raw.sync_data().unwrap();

    let read = read_log(&path).unwrap();
    assert_eq!(read.events.len(), 2);
    assert_eq!(read.discarded_lines, 2);
    let warning = read.warning.expect("warning");
    assert!(warning.contains("count"), "unexpected warning: {warning}");
}

#[test]
fn sync_last_seq_mismatch_stops_at_the_last_good_batch() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("s1.jsonl");
    let session = SessionId::from("s1");
    append_batch(&path, &[created(&session, 1), created(&session, 2)]).unwrap();

    let mut raw = OpenOptions::new().append(true).open(&path).unwrap();
    serde_json::to_writer(&mut raw, &created(&session, 3)).unwrap();
    raw.write_all(b"\n").unwrap();
    let sync = json!({
        "v": 1, "type": "sync", "session_id": "s1", "count": 1, "last_seq": 9, "ts": 1
    });
    serde_json::to_writer(&mut raw, &sync).unwrap();
    raw.write_all(b"\n").unwrap();
    raw.sync_data().unwrap();

    let read = read_log(&path).unwrap();
    assert_eq!(read.events.len(), 2);
    let warning = read.warning.expect("warning");
    assert!(
        warning.contains("last_seq"),
        "unexpected warning: {warning}"
    );
}

#[test]
fn coalescing_merges_consecutive_deltas_of_the_same_item() {
    let session = SessionId::from("s1");
    let merged = coalesce_item_deltas(vec![
        EventRecord::item_delta(session.clone(), 2, "i1", "hel"),
        EventRecord::item_delta(session.clone(), 3, "i1", "lo"),
        EventRecord::item_delta(session.clone(), 4, "i2", "other"),
        EventRecord::item_delta(session.clone(), 5, "i1", "again"),
    ]);
    assert_eq!(merged.len(), 3);
    match &merged[0].event {
        StoredEvent::ItemDelta(delta) => assert_eq!(delta.text, "hello"),
        other => panic!("unexpected event {other:?}"),
    }
    assert_eq!(merged[0].seq, 3, "merged record keeps the last delta seq");
    assert_eq!(merged[1].seq, 4);
    assert_eq!(merged[2].seq, 5);
}

#[test]
fn append_batch_rejects_non_monotonic_sequences_without_writing() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("s1.jsonl");
    let session = SessionId::from("s1");
    let error = append_batch(&path, &[created(&session, 2), created(&session, 1)]).unwrap_err();
    assert!(matches!(
        error,
        windagent_session_store::StoreError::InvalidBatch(_)
    ));
    assert!(!path.exists(), "a rejected batch must not create the file");
}

#[tokio::test]
async fn batch_writer_flushes_at_the_configured_size() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("s1.jsonl");
    let writer = BatchWriter::with_limits(&path, 2, Duration::from_secs(30)).unwrap();
    let session = SessionId::from("s1");
    writer.push(created(&session, 1)).unwrap();
    assert!(!path.exists(), "one event stays buffered");
    writer.push(created(&session, 2)).unwrap();

    assert!(
        wait_for_events(&path, 2).await,
        "size trigger did not flush"
    );
    writer.close().await.unwrap();
}

#[tokio::test]
async fn batch_writer_flushes_250_ms_after_the_first_event() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("s1.jsonl");
    let writer =
        BatchWriter::with_limits(&path, MAX_BATCH_EVENTS, Duration::from_millis(30)).unwrap();
    let session = SessionId::from("s1");
    writer.push(created(&session, 1)).unwrap();

    assert!(
        wait_for_events(&path, 1).await,
        "time trigger did not flush"
    );
    writer.close().await.unwrap();
}

#[tokio::test]
async fn batch_writer_coalesces_streaming_text_and_keeps_the_session_seq() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("s1.jsonl");
    let writer = BatchWriter::with_limits(&path, 64, Duration::from_secs(30)).unwrap();
    let session = SessionId::from("s1");
    writer.push(created(&session, 1)).unwrap();
    writer
        .push(EventRecord::item_delta(session.clone(), 2, "i1", "Hel"))
        .unwrap();
    writer
        .push(EventRecord::item_delta(session.clone(), 3, "i1", "lo "))
        .unwrap();
    writer
        .push(EventRecord::item_delta(session.clone(), 4, "i1", "world"))
        .unwrap();
    writer.close().await.unwrap();

    let read = read_log(&path).unwrap();
    assert_eq!(read.events.len(), 2);
    assert_eq!(read.events[0].seq, 1);
    assert_eq!(read.events[1].seq, 4);
    match &read.events[1].event {
        StoredEvent::ItemDelta(delta) => assert_eq!(delta.text, "Hello world"),
        other => panic!("unexpected event {other:?}"),
    }
}

/// Waits until a complete batch with `count` events is readable. The file can
/// exist (opened for append) before the batch write lands, so polling for the
/// file alone races with the writer.
async fn wait_for_events(path: &Path, count: usize) -> bool {
    for _ in 0..300 {
        if read_log(path).is_ok_and(|read| read.events.len() == count) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

#[test]
fn every_documented_event_type_survives_a_round_trip() {
    let session = SessionId::from("s1");
    let events = common::session_events(&session, &WorkspaceId::from(common::WORKSPACE));
    let dir = tempdir().unwrap();
    let path = dir.path().join("s1.jsonl");
    append_batch(&path, &events[..4]).unwrap();
    append_batch(&path, &events[4..]).unwrap();

    let read = read_log(&path).unwrap();
    assert_eq!(read.events, events);
    assert!(
        read.events
            .iter()
            .all(|event| !matches!(event.event, StoredEvent::Raw(_)))
    );
}

#[tokio::test]
async fn appending_after_a_torn_tail_keeps_every_later_batch_readable() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("s-torn.jsonl");
    let session = SessionId::from("s-torn");
    let first = (1..=5u64)
        .map(|seq| created(&session, seq))
        .collect::<Vec<_>>();
    append_batch(&path, &first).unwrap();
    // Crash mid-batch: two complete event lines and half of a third.
    {
        let mut raw = OpenOptions::new().append(true).open(&path).unwrap();
        for seq in 6..=7u64 {
            serde_json::to_writer(&mut raw, &created(&session, seq)).unwrap();
            raw.write_all(
                b"
",
            )
            .unwrap();
        }
        raw.write_all(b"{\"v\":1,\"seq\":8,\"sess").unwrap();
    }
    let before = std::fs::metadata(&path).unwrap().len();

    let writer = BatchWriter::open(&path).unwrap();
    let after_repair = std::fs::metadata(&path).unwrap().len();
    assert!(after_repair < before, "torn tail must be truncated on open");
    for seq in 6..=9u64 {
        writer.push(created(&session, seq)).unwrap();
    }
    writer.close().await.unwrap();

    let read = read_log(&path).unwrap();
    assert!(read.warning.is_none(), "{:?}", read.warning);
    assert_eq!(read.discarded_lines, 0);
    assert_eq!(
        read.events.iter().map(|e| e.seq).collect::<Vec<_>>(),
        (1..=9).collect::<Vec<_>>()
    );
    assert_eq!(read.valid_len, std::fs::metadata(&path).unwrap().len());
    // Idempotent on a clean log.
    let again = repair_tail(&path).unwrap();
    assert_eq!(again.events.len(), 9);
}

#[test]
fn old_event_log_and_m3a_stored_events_round_trip() {
    use windagent_extension_api::{HookOutcome, SkillSource};
    use windagent_memory_api::{MemoryAction, MemoryScope};
    use windagent_session_api::log::{
        CheckpointCreated, HookRan, MemoryUpdated, ModeChanged, PlanExecuted, PlanProposed,
        Rewound, SkillActivated, SpecUpdated,
    };
    use windagent_session_api::{
        CheckpointKind, ModeSource, PlanExecutePlace, RewindScope, SessionMode, SpecTask,
        SpecTaskStatus,
    };
    use windagent_types::TurnId;

    let dir = tempdir().unwrap();

    // 1. Pre-M3a event log lines deserialize cleanly without any M3a fields/events.
    let legacy_path = dir.path().join("legacy.jsonl");
    let legacy_lines = concat!(
        r#"{"v":1,"seq":1,"session_id":"ses-old","ts":1700000000000,"type":"session_created","payload":{"workspace_id":"ws-1","kind":"main","title":"Old session","model_ref":{"provider_id":"openai","model_id":"gpt-5.2"}}}"#,
        "\n",
        r#"{"v":1,"seq":2,"session_id":"ses-old","item_id":"item-1","ts":1700000000001,"type":"user_message","payload":{"item_id":"item-1","text_preview":"hello"}}"#,
        "\n",
        r#"{"v":1,"seq":3,"session_id":"ses-old","ts":1700000000002,"type":"todo_updated","payload":{"items":[{"text":"Đọc mã","done":true}]}}"#,
        "\n",
        r#"{"v":1,"type":"sync","session_id":"ses-old","count":3,"last_seq":3,"ts":1700000000003}"#,
        "\n",
    );
    std::fs::write(&legacy_path, legacy_lines).unwrap();
    let legacy = read_log(&legacy_path).unwrap();
    assert!(legacy.warning.is_none(), "{:?}", legacy.warning);
    assert_eq!(legacy.events.len(), 3);
    assert!(
        legacy
            .events
            .iter()
            .all(|record| !matches!(record.event, StoredEvent::Raw(_)))
    );

    // 2. All 9 new M3a StoredEvent variants survive append_batch + read_log.
    let session = SessionId::from("ses-m3a");
    let m3a_events = vec![
        EventRecord::at(
            session.clone(),
            1,
            StoredEvent::ModeChanged(ModeChanged {
                mode: SessionMode::Plan,
                previous_mode: SessionMode::Normal,
                source: ModeSource::User,
            }),
            1_700_000_000_001,
        ),
        EventRecord::at(
            session.clone(),
            2,
            StoredEvent::PlanProposed(PlanProposed {
                plan_id: "plan-1".to_string(),
                path: ".windagent/plans/plan-1.md".to_string(),
                title: Some("Plan".to_string()),
                text: "# Steps".to_string(),
            }),
            1_700_000_000_002,
        ),
        EventRecord::at(
            session.clone(),
            3,
            StoredEvent::PlanExecuted(PlanExecuted {
                plan_id: "plan-1".to_string(),
                place: PlanExecutePlace::Here,
                target_session_id: session.clone(),
            }),
            1_700_000_000_003,
        ),
        EventRecord::at(
            session.clone(),
            4,
            StoredEvent::SpecUpdated(SpecUpdated {
                spec_id: "spec-1".to_string(),
                requirements_path: ".windagent/specs/spec-1/requirements.md".to_string(),
                design_path: ".windagent/specs/spec-1/design.md".to_string(),
                tasks_path: ".windagent/specs/spec-1/tasks.md".to_string(),
                tasks: vec![SpecTask {
                    id: "T1".to_string(),
                    title: "Task 1".to_string(),
                    status: SpecTaskStatus::Done,
                    blocked: false,
                    depends_on: Vec::new(),
                    parent_id: None,
                }],
            }),
            1_700_000_000_004,
        ),
        EventRecord::at(
            session.clone(),
            5,
            StoredEvent::SkillActivated(SkillActivated {
                skill_name: "rust".to_string(),
                source: SkillSource::WorkspaceAgents,
                path: ".agents/skills/rust/SKILL.md".to_string(),
            }),
            1_700_000_000_005,
        ),
        EventRecord::at(
            session.clone(),
            6,
            StoredEvent::HookRan(HookRan {
                event: "PreToolUse".to_string(),
                hook_id: "hook-1".to_string(),
                tool: Some("edit_file".to_string()),
                outcome: HookOutcome::Ran,
                exit_code: Some(0),
                duration_ms: 15,
                summary: Some("ok".to_string()),
            }),
            1_700_000_000_006,
        ),
        EventRecord::at(
            session.clone(),
            7,
            StoredEvent::MemoryUpdated(MemoryUpdated {
                memory_id: "mem-1".to_string(),
                scope: MemoryScope::Workspace,
                action: MemoryAction::Added,
                is_new: true,
                batch_id: Some("batch-1".to_string()),
            }),
            1_700_000_000_007,
        ),
        EventRecord::at(
            session.clone(),
            8,
            StoredEvent::CheckpointCreated(CheckpointCreated {
                checkpoint_id: "cp-1".to_string(),
                turn_id: TurnId::from("turn-1"),
                kind: CheckpointKind::TurnStart,
                files_changed: 3,
            }),
            1_700_000_000_008,
        ),
        EventRecord::at(
            session.clone(),
            9,
            StoredEvent::Rewound(Rewound {
                checkpoint_id: "cp-1".to_string(),
                scope: RewindScope::Both,
                cutoff_seq: Some(5),
                rescue_checkpoint_id: Some("cp-rescue".to_string()),
            }),
            1_700_000_000_009,
        ),
    ];

    let m3a_path = dir.path().join("m3a.jsonl");
    append_batch(&m3a_path, &m3a_events).unwrap();
    let read = read_log(&m3a_path).unwrap();
    assert_eq!(read.events, m3a_events);
    assert!(
        read.events
            .iter()
            .all(|record| !matches!(record.event, StoredEvent::Raw(_)))
    );
}
