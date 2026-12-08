mod common;

use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::Path;
use std::time::Duration;

use common::TS;
use serde_json::json;
use tempfile::tempdir;
use windagent_protocol::v3::{ModelId, ModelRef, ProviderId, SessionId, WorkspaceId};
use windagent_store::eventlog::{
    BatchWriter, EventRecord, MAX_BATCH_EVENTS, SessionCreated, SessionKind, StoredEvent,
    append_batch, coalesce_item_deltas, read_log, repair_tail,
};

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
        windagent_store::StoreError::InvalidBatch(_)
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
