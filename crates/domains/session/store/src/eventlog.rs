//! Append-only JSONL session event log (DES-G3-043, ADR-G3-003).
//!
//! See the crate documentation for the line format and the list of stored
//! event types. Every batch is one `write_all` followed by `sync_data`; the
//! final line of the batch is a `sync` line carrying its event count and last
//! sequence number so torn batches are detectable after a crash.

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;
use windagent_clock::now_ms;
use windagent_types::SessionId;

use windagent_session_api::log::{EVENT_SCHEMA_VERSION, EventRecord, LogRead, StoredEvent};

use crate::{Result, StoreError};

pub const SYNC_TYPE: &str = "sync";
/// A batch closes when this many events are pending.
pub const MAX_BATCH_EVENTS: usize = 64;
/// A batch closes this long after its first pending event.
pub const FLUSH_INTERVAL: Duration = Duration::from_millis(250);

/// Masks registered secret values in every payload string before the event
/// is queued for disk.
fn redact_record(mut record: EventRecord) -> EventRecord {
    let type_name = record.event.type_name().to_string();
    if let Ok(mut payload) = record.event.payload() {
        redact_registered_value(&mut payload);
        record.event = StoredEvent::from_parts(&type_name, payload);
    }
    record
}

fn redact_registered_value(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::String(text) => {
            let (clean, _) = windagent_redaction::redact_registered_secrets(text);
            *text = clean;
        }
        serde_json::Value::Array(items) => {
            for item in items {
                redact_registered_value(item);
            }
        }
        serde_json::Value::Object(fields) => {
            for field in fields.values_mut() {
                redact_registered_value(field);
            }
        }
        _ => {}
    }
}

#[derive(Serialize)]
struct SyncLineRef<'a> {
    v: u8,
    #[serde(rename = "type")]
    kind: &'static str,
    session_id: &'a SessionId,
    count: usize,
    last_seq: u64,
    ts: i64,
}

#[derive(Deserialize)]
struct SyncLineOwned {
    v: u8,
    #[serde(rename = "type")]
    kind: String,
    session_id: SessionId,
    count: usize,
    last_seq: u64,
    #[allow(dead_code)]
    ts: i64,
}

/// Appends one batch as a single write and syncs it to disk.
///
/// Events must share one session id, carry schema version 1 and have strictly
/// increasing sequence numbers.
pub fn append_batch(path: &Path, events: &[EventRecord]) -> Result<()> {
    if events.is_empty() {
        return Ok(());
    }
    let first = &events[0];
    for (index, event) in events.iter().enumerate() {
        if event.v != EVENT_SCHEMA_VERSION {
            return Err(StoreError::InvalidBatch(format!(
                "event {} has schema version {}, expected {EVENT_SCHEMA_VERSION}",
                event.seq, event.v
            )));
        }
        if event.session_id != first.session_id {
            return Err(StoreError::InvalidBatch(format!(
                "event {} belongs to session {}, expected {}",
                event.seq, event.session_id, first.session_id
            )));
        }
        if index > 0 && event.seq <= events[index - 1].seq {
            return Err(StoreError::InvalidBatch(format!(
                "sequence {} is not greater than {}",
                event.seq,
                events[index - 1].seq
            )));
        }
    }
    let last = &events[events.len() - 1];

    let mut buffer = Vec::with_capacity(events.len() * 256);
    for event in events {
        serde_json::to_writer(&mut buffer, event)?;
        buffer.push(b'\n');
    }
    let sync = SyncLineRef {
        v: EVENT_SCHEMA_VERSION,
        kind: SYNC_TYPE,
        session_id: &first.session_id,
        count: events.len(),
        last_seq: last.seq,
        ts: now_ms(),
    };
    serde_json::to_writer(&mut buffer, &sync)?;
    buffer.push(b'\n');

    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(&buffer)?;
    file.sync_data()?;
    Ok(())
}

/// Reads complete batches only, validating the sync count, `last_seq` and
/// strictly increasing sequence numbers across batches.
///
/// A session log must start at sequence 1 (its first batch is
/// `session_created`). Coalesced `item_delta` records keep the sequence number
/// of their last merged delta, so sequence numbers are strictly increasing but
/// not necessarily contiguous, inside a batch or across the batch boundary.
pub fn read_log(path: &Path) -> Result<LogRead> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(LogRead::default());
        }
        Err(error) => return Err(error.into()),
    };
    let ends_with_newline = bytes.last() == Some(&b'\n');
    let mut lines: Vec<&[u8]> = bytes.split(|byte| *byte == b'\n').collect();
    if ends_with_newline {
        lines.pop();
    }
    // Byte offset just after each line's terminating newline.
    let mut line_ends: Vec<u64> = Vec::with_capacity(lines.len());
    let mut offset = 0u64;
    for line in &lines {
        offset += line.len() as u64 + 1;
        line_ends.push(offset.min(bytes.len() as u64));
    }

    let mut read = LogRead::default();
    let mut pending: Vec<EventRecord> = Vec::new();
    let mut accepted_upto = 0usize;
    let mut last_good_seq: Option<u64> = None;
    let mut last_good_session: Option<SessionId> = None;

    for (index, raw) in lines.iter().enumerate() {
        let raw = trim_carriage_return(raw);
        if raw.is_empty() {
            continue;
        }
        let torn_tail = index + 1 == lines.len() && !ends_with_newline;
        let discard = |read: &mut LogRead| {
            read.discarded_lines = count_non_empty(&lines, accepted_upto);
        };

        let value: Value = match serde_json::from_slice(raw) {
            Ok(value) => value,
            Err(error) => {
                if !torn_tail {
                    read.warning = Some(format!("invalid JSON at line {}: {error}", index + 1));
                }
                discard(&mut read);
                return Ok(read);
            }
        };

        if value.get("type").and_then(Value::as_str) == Some(SYNC_TYPE) {
            let sync: SyncLineOwned = match serde_json::from_value(value) {
                Ok(sync) => sync,
                Err(error) => {
                    if !torn_tail {
                        read.warning =
                            Some(format!("invalid sync line at line {}: {error}", index + 1));
                    }
                    discard(&mut read);
                    return Ok(read);
                }
            };
            let reason = validate_batch(&sync, &pending, last_good_seq, last_good_session.as_ref());
            if let Some(reason) = reason {
                if !torn_tail {
                    read.warning = Some(format!(
                        "batch ending at line {} is invalid: {reason}",
                        index + 1
                    ));
                }
                discard(&mut read);
                return Ok(read);
            }
            read.events.append(&mut pending);
            accepted_upto = index + 1;
            read.valid_len = line_ends[index];
            last_good_seq = Some(sync.last_seq);
            last_good_session = Some(sync.session_id);
        } else {
            let record: EventRecord = match serde_json::from_value(value) {
                Ok(record) => record,
                Err(error) => {
                    if !torn_tail {
                        read.warning =
                            Some(format!("invalid event at line {}: {error}", index + 1));
                    }
                    discard(&mut read);
                    return Ok(read);
                }
            };
            let monotonic = pending
                .last()
                .is_none_or(|previous| record.seq > previous.seq);
            if record.v != EVENT_SCHEMA_VERSION || !monotonic {
                if !torn_tail {
                    read.warning = Some(format!(
                        "event at line {} breaks sequence monotonicity",
                        index + 1
                    ));
                }
                discard(&mut read);
                return Ok(read);
            }
            pending.push(record);
        }
    }

    // A tail without a sync line is a torn batch from a crash.
    read.discarded_lines = count_non_empty(&lines, accepted_upto);
    Ok(read)
}

/// Truncates everything after the last valid batch so new appends stay
/// readable, then returns what was read. Must run before the first append to an
/// existing log (the [`BatchWriter`] does this when it opens).
pub fn repair_tail(path: &Path) -> Result<LogRead> {
    let read = read_log(path)?;
    let len = match fs::metadata(path) {
        Ok(metadata) => metadata.len(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(read),
        Err(error) => return Err(error.into()),
    };
    if len > read.valid_len {
        let file = OpenOptions::new().write(true).open(path)?;
        file.set_len(read.valid_len)?;
        file.sync_all()?;
    }
    Ok(read)
}

fn validate_batch(
    sync: &SyncLineOwned,
    pending: &[EventRecord],
    last_good_seq: Option<u64>,
    last_good_session: Option<&SessionId>,
) -> Option<String> {
    if sync.v != EVENT_SCHEMA_VERSION || sync.kind != SYNC_TYPE {
        return Some("unexpected sync header".to_string());
    }
    if pending.is_empty() || sync.count == 0 {
        return Some("empty batch".to_string());
    }
    if sync.count != pending.len() {
        return Some(format!(
            "sync count {} does not match {} events",
            sync.count,
            pending.len()
        ));
    }
    if pending
        .iter()
        .any(|event| event.session_id != sync.session_id)
    {
        return Some("batch mixes session ids".to_string());
    }
    if last_good_session.is_some_and(|session| session != &sync.session_id) {
        return Some("log mixes session ids".to_string());
    }
    let Some(first) = pending.first() else {
        return Some("empty batch".to_string());
    };
    let last = pending.last().unwrap_or(first);
    if last.seq != sync.last_seq {
        return Some(format!(
            "sync last_seq {} does not match final seq {}",
            sync.last_seq, last.seq
        ));
    }
    // Coalesced `item_delta` records keep the seq of their last merged delta,
    // so a batch may legitimately start above `last_good_seq + 1` (real logs
    // have gaps such as 264 -> 267). Sequence numbers must still start at 1 and
    // strictly increase across batches.
    match last_good_seq {
        Some(previous) if first.seq <= previous => {
            return Some(format!(
                "batch starts at seq {}, expected greater than {previous}",
                first.seq
            ));
        }
        None if first.seq != 1 => {
            return Some(format!("batch starts at seq {}, expected 1", first.seq));
        }
        _ => {}
    }
    None
}

fn trim_carriage_return(line: &[u8]) -> &[u8] {
    match line.last() {
        Some(b'\r') => &line[..line.len() - 1],
        _ => line,
    }
}

fn count_non_empty(lines: &[&[u8]], from: usize) -> usize {
    lines
        .iter()
        .skip(from)
        .filter(|line| !trim_carriage_return(line).is_empty())
        .count()
}

/// Merges consecutive `item_delta` events of the same item. The merged record
/// keeps the last delta's `seq` and `ts` so cross-batch continuity holds.
pub fn coalesce_item_deltas(events: Vec<EventRecord>) -> Vec<EventRecord> {
    let mut coalesced: Vec<EventRecord> = Vec::with_capacity(events.len());
    for event in events {
        if let Some(previous) = coalesced.last_mut() {
            let merge = match (&mut previous.event, &event.event) {
                (StoredEvent::ItemDelta(previous), StoredEvent::ItemDelta(next))
                    if previous.item_id == next.item_id && previous.kind == next.kind =>
                {
                    Some(next.text.clone())
                }
                _ => None,
            };
            if let Some(text) = merge {
                if let StoredEvent::ItemDelta(previous) = &mut previous.event {
                    previous.text.push_str(&text);
                }
                previous.seq = event.seq;
                previous.ts = event.ts;
                continue;
            }
        }
        coalesced.push(event);
    }
    coalesced
}

type Ack = oneshot::Sender<Result<()>>;

enum Command {
    Push(Box<EventRecord>),
    Flush(Ack),
    Close(Ack),
}

/// Buffers events for one session log and writes them from a tokio task.
///
/// A batch is written at [`MAX_BATCH_EVENTS`] or [`FLUSH_INTERVAL`] after the
/// first pending event. Write errors are reported by [`BatchWriter::flush`]
/// and [`BatchWriter::close`]; a failed writer rejects further events.
pub struct BatchWriter {
    path: PathBuf,
    tx: mpsc::UnboundedSender<Command>,
    failure: Arc<Mutex<Option<String>>>,
    join: Option<tokio::task::JoinHandle<()>>,
}

impl BatchWriter {
    pub fn open(path: impl Into<PathBuf>) -> Result<Self> {
        Self::with_limits(path, MAX_BATCH_EVENTS, FLUSH_INTERVAL)
    }

    /// Opens a writer with explicit batching limits (used by tests and for
    /// tuning by the host).
    pub fn with_limits(
        path: impl Into<PathBuf>,
        max_events: usize,
        flush_interval: Duration,
    ) -> Result<Self> {
        if max_events == 0 {
            return Err(StoreError::InvalidBatch(
                "batch writer needs a batch size above zero".to_string(),
            ));
        }
        let handle = tokio::runtime::Handle::try_current().map_err(|_| {
            StoreError::Background("BatchWriter::open needs a tokio runtime".to_string())
        })?;
        let (tx, rx) = mpsc::unbounded_channel();
        let failure = Arc::new(Mutex::new(None));
        let path = path.into();
        repair_tail(&path)?;
        let task_path = path.clone();
        let task_failure = Arc::clone(&failure);
        let join = handle.spawn(run_writer(
            task_path,
            max_events,
            flush_interval,
            rx,
            task_failure,
        ));
        Ok(Self {
            path,
            tx,
            failure,
            join: Some(join),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Queues one event. Errors when a previous write failed or the writer is
    /// closed. Payload strings are redacted before they can reach the log
    /// (SEC-G3-005).
    pub fn push(&self, event: EventRecord) -> Result<()> {
        self.check_failure()?;
        let event = redact_record(event);
        self.tx
            .send(Command::Push(Box::new(event)))
            .map_err(|_| self.closed_error())
    }

    pub async fn flush(&self) -> Result<()> {
        self.check_failure()?;
        let (ack, received) = oneshot::channel();
        self.tx
            .send(Command::Flush(ack))
            .map_err(|_| self.closed_error())?;
        received.await.map_err(|_| self.closed_error())?
    }

    pub async fn close(mut self) -> Result<()> {
        let (ack, received) = oneshot::channel();
        if self.tx.send(Command::Close(ack)).is_err() {
            return Err(self.closed_error());
        }
        let result = received.await.map_err(|_| self.closed_error())?;
        if let Some(join) = self.join.take() {
            join.await
                .map_err(|error| StoreError::Join(error.to_string()))?;
        }
        result
    }

    fn check_failure(&self) -> Result<()> {
        match self.failure.lock() {
            Ok(failure) => match failure.as_ref() {
                Some(reason) => Err(StoreError::WriterFailed(reason.clone())),
                None => Ok(()),
            },
            Err(_) => Err(StoreError::WriterFailed(
                "writer state is poisoned".to_string(),
            )),
        }
    }

    fn closed_error(&self) -> StoreError {
        match self.failure.lock() {
            Ok(failure) => match failure.as_ref() {
                Some(reason) => StoreError::WriterFailed(reason.clone()),
                None => StoreError::WriterClosed,
            },
            Err(_) => StoreError::WriterClosed,
        }
    }
}

async fn run_writer(
    path: PathBuf,
    max_events: usize,
    flush_interval: Duration,
    mut rx: mpsc::UnboundedReceiver<Command>,
    failure: Arc<Mutex<Option<String>>>,
) {
    let mut pending: Vec<EventRecord> = Vec::with_capacity(max_events);
    let mut deadline: Option<Instant> = None;
    let mut expected_seq: Option<u64> = None;
    let mut session: Option<SessionId> = None;

    loop {
        let fallback_deadline = Instant::now() + flush_interval;
        tokio::select! {
            command = rx.recv() => {
                match command {
                    None => {
                        let _ = write_pending(&path, &mut pending).await;
                        return;
                    }
                    Some(Command::Push(event)) => {
                        if let Err(error) = validate_push(&event, expected_seq, session.as_ref()) {
                            set_failure(&failure, &error);
                            return;
                        }
                        expected_seq = Some(event.seq);
                        session.get_or_insert_with(|| event.session_id.clone());
                        if pending.is_empty() {
                            deadline = Some(Instant::now() + flush_interval);
                        }
                        pending.push(*event);
                        if pending.len() >= max_events {
                            deadline = None;
                            if let Err(error) = write_pending(&path, &mut pending).await {
                                set_failure(&failure, &error);
                                return;
                            }
                        }
                    }
                    Some(Command::Flush(ack)) => {
                        deadline = None;
                        match write_pending(&path, &mut pending).await {
                            Ok(()) => {
                                let _ = ack.send(Ok(()));
                            }
                            Err(error) => {
                                let message = error.to_string();
                                let _ = ack.send(Err(error));
                                set_failure_message(&failure, message);
                                return;
                            }
                        }
                    }
                    Some(Command::Close(ack)) => {
                        let result = write_pending(&path, &mut pending).await;
                        if let Err(error) = &result {
                            set_failure_message(&failure, error.to_string());
                        }
                        let _ = ack.send(result);
                        return;
                    }
                }
            }
            () = tokio::time::sleep_until(deadline.unwrap_or(fallback_deadline)), if deadline.is_some() => {
                deadline = None;
                if let Err(error) = write_pending(&path, &mut pending).await {
                    set_failure(&failure, &error);
                    return;
                }
            }
        }
    }
}

fn validate_push(
    event: &EventRecord,
    expected_seq: Option<u64>,
    session: Option<&SessionId>,
) -> Result<()> {
    if event.v != EVENT_SCHEMA_VERSION {
        return Err(StoreError::InvalidBatch(format!(
            "event has schema version {}, expected {EVENT_SCHEMA_VERSION}",
            event.v
        )));
    }
    if let Some(expected) = expected_seq
        && event.seq != expected.saturating_add(1)
    {
        return Err(StoreError::InvalidBatch(format!(
            "sequence {} does not follow {expected}",
            event.seq
        )));
    }
    if let Some(session) = session
        && event.session_id != *session
    {
        return Err(StoreError::InvalidBatch(format!(
            "event belongs to session {}, expected {session}",
            event.session_id
        )));
    }
    Ok(())
}

async fn write_pending(path: &Path, pending: &mut Vec<EventRecord>) -> Result<()> {
    if pending.is_empty() {
        return Ok(());
    }
    let events = coalesce_item_deltas(std::mem::take(pending));
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || append_batch(&path, &events))
        .await
        .map_err(|error| StoreError::Background(error.to_string()))?
}

fn set_failure(failure: &Arc<Mutex<Option<String>>>, error: &StoreError) {
    set_failure_message(failure, error.to_string());
}

fn set_failure_message(failure: &Arc<Mutex<Option<String>>>, message: String) {
    if let Ok(mut slot) = failure.lock() {
        *slot = Some(message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use windagent_session_api::log::*;

    use tempfile::tempdir;
    use windagent_types::{CallId, ModelId, ProviderId, TurnId};
    use windagent_types::{ModelRef, WorkspaceId};

    fn model_ref() -> ModelRef {
        ModelRef {
            provider_id: ProviderId::from("p"),
            model_id: ModelId::from("m"),
        }
    }

    fn created(session: &SessionId, seq: u64, ts: i64) -> EventRecord {
        EventRecord::at(
            session.clone(),
            seq,
            StoredEvent::SessionCreated(SessionCreated {
                workspace_id: WorkspaceId::from("w"),
                kind: SessionKind::Main,
                parent_session_id: None,
                title: "t".into(),
                model_ref: model_ref(),
            }),
            ts,
        )
    }

    #[test]
    fn event_line_round_trips_through_the_documented_shape() {
        let session = SessionId::from("s1");
        let record = created(&session, 1, 123);
        let line = serde_json::to_value(&record).unwrap();
        assert_eq!(line["v"], 1);
        assert_eq!(line["seq"], 1);
        assert_eq!(line["session_id"], "s1");
        assert_eq!(line["type"], "session_created");
        assert_eq!(line["ts"], 123);
        assert_eq!(line["payload"]["title"], "t");
        assert!(line.get("turn_id").is_none());

        let back: EventRecord = serde_json::from_value(line).unwrap();
        assert_eq!(back, record);
    }

    #[test]
    fn unknown_and_malformed_events_fall_back_to_raw() {
        let raw = StoredEvent::from_parts("future_event", serde_json::json!({"x": 1}));
        assert_eq!(raw.type_name(), "future_event");
        assert_eq!(raw.payload().unwrap(), serde_json::json!({"x": 1}));

        let malformed = StoredEvent::from_parts("turn_completed", serde_json::json!({"bogus": 1}));
        assert!(matches!(malformed, StoredEvent::Raw(_)));
    }

    #[test]
    fn context_breakdown_round_trips_and_reads_back() {
        let session = SessionId::from("s1");
        let breakdown = ContextBreakdown {
            call_id: CallId::new("call-1".to_string()),
            turn_id: TurnId::new("turn-1".to_string()),
            total_bytes: 42,
            total_tokens: 12,
            components: BTreeMap::from([(
                "system_core".to_string(),
                ContextMeasure {
                    bytes: 20,
                    tokens: 6,
                },
            )]),
            tool_arguments: BTreeMap::from([(
                "list_dir".to_string(),
                ToolMeasure {
                    count: 1,
                    bytes: 22,
                    tokens: 6,
                },
            )]),
            tool_results: BTreeMap::from([(
                "list_dir".to_string(),
                ToolMeasure {
                    count: 1,
                    bytes: 0,
                    tokens: 0,
                },
            )]),
            masked_results: 3,
        };
        let event = StoredEvent::ContextBreakdown(breakdown.clone());
        assert_eq!(event.type_name(), "context_breakdown");
        assert_eq!(event.turn_id().map(TurnId::as_str), Some("turn-1"));
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["type"], "context_breakdown");
        let back: StoredEvent = serde_json::from_value(value).unwrap();
        assert_eq!(back, event);
        let parsed = StoredEvent::from_parts(
            "context_breakdown",
            serde_json::to_value(&breakdown).unwrap(),
        );
        assert_eq!(parsed, event);

        let dir = tempdir().unwrap();
        let path = dir.path().join("s1.jsonl");
        let record = EventRecord::at(session.clone(), 2, event, 2);
        assert_eq!(record.turn_id.as_ref().map(TurnId::as_str), Some("turn-1"));
        append_batch(&path, &[created(&session, 1, 1), record.clone()]).unwrap();
        let read = read_log(&path).unwrap();
        assert_eq!(read.events, vec![created(&session, 1, 1), record]);

        // Log cũ không có event này vẫn đọc bình thường.
        let old = dir.path().join("old.jsonl");
        append_batch(&old, &[created(&session, 1, 1)]).unwrap();
        let read = read_log(&old).unwrap();
        assert_eq!(read.events.len(), 1);
        assert_eq!(read.events[0].event.type_name(), "session_created");
    }

    #[test]
    fn read_log_accepts_seq_gaps_after_coalesced_deltas() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("gap.jsonl");
        let session = SessionId::from("s1");
        let batch1 = vec![
            created(&session, 1, 1),
            EventRecord::at(
                session.clone(),
                2,
                StoredEvent::ItemDelta(ItemDelta {
                    item_id: "item".into(),
                    text: "a".to_string(),
                    kind: None,
                }),
                2,
            ),
        ];
        append_batch(&path, &batch1).unwrap();
        // Batch 2 starts above seq 2 + 1, as coalesced deltas leave a gap.
        let batch2 = vec![EventRecord::at(
            session.clone(),
            5,
            StoredEvent::ItemDelta(ItemDelta {
                item_id: "item".into(),
                text: "b".to_string(),
                kind: None,
            }),
            5,
        )];
        append_batch(&path, &batch2).unwrap();
        let read = read_log(&path).unwrap();
        assert!(read.warning.is_none(), "{:?}", read.warning);
        assert_eq!(read.events.len(), 3);
        assert_eq!(read.events.last().map(|record| record.seq), Some(5));

        // Duplicate/non-increasing seq across batches is still rejected.
        let dup = dir.path().join("dup.jsonl");
        append_batch(&dup, &batch1).unwrap();
        let repeat = vec![EventRecord::at(
            session.clone(),
            2,
            StoredEvent::ItemDelta(ItemDelta {
                item_id: "item".into(),
                text: "c".to_string(),
                kind: None,
            }),
            2,
        )];
        append_batch(&dup, &repeat).unwrap();
        let read = read_log(&dup).unwrap();
        assert!(read.warning.is_some());
        assert_eq!(read.events.len(), 2);
    }

    #[test]
    fn stored_event_serializes_as_type_and_payload() {
        let session = SessionId::from("s1");
        let record = created(&session, 1, 123);
        let value = serde_json::to_value(&record.event).unwrap();
        assert_eq!(value["type"], "session_created");
        assert_eq!(value["payload"]["title"], "t");
        let back: StoredEvent = serde_json::from_value(value).unwrap();
        assert_eq!(back, record.event);
    }

    #[tokio::test]
    async fn batch_writer_surfaces_write_errors_to_the_caller() {
        let dir = tempdir().unwrap();
        // Opening on a directory fails immediately (tail repair reads the path).
        let not_a_file = dir.path().join("not-a-file");
        fs::create_dir_all(&not_a_file).unwrap();
        assert!(BatchWriter::open(&not_a_file).is_err());

        // A failure after opening surfaces on flush: the parent becomes a file.
        let parent = dir.path().join("sub");
        let path = parent.join("s1.jsonl");
        let writer = BatchWriter::open(&path).unwrap();
        fs::write(&parent, b"blocker").unwrap();
        writer.push(created(&SessionId::from("s1"), 1, 1)).unwrap();
        let error = writer.flush().await.unwrap_err();
        assert!(matches!(error, StoreError::Io(_)));
        assert!(writer.push(created(&SessionId::from("s1"), 2, 1)).is_err());
    }

    #[tokio::test]
    async fn batch_writer_rejects_non_monotonic_sequence_numbers() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("s1.jsonl");
        let writer = BatchWriter::with_limits(&path, 64, Duration::from_secs(30)).unwrap();
        let session = SessionId::from("s1");
        writer.push(created(&session, 1, 1)).unwrap();
        writer.push(created(&session, 3, 1)).unwrap();
        let error = writer.flush().await.unwrap_err();
        assert!(matches!(error, StoreError::WriterFailed(_)));
    }
}
