mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{TS, WORKSPACE, session_events};
use rusqlite::Connection;
use tempfile::tempdir;
use windagent_disk::ProfileRoot;
use windagent_gateway_api::UsageGroupBy;
use windagent_session_store::append_batch;
use windagent_session_store::index::{
    ChangeSetFileRow, ChangeSetRow, IndexReader, IndexWriter, ItemRow, SCHEMA_VERSION, SearchHit,
    SessionRow, TurnRow, UsageRow, WorkspaceInfo, needs_rebuild, rebuild,
};
use windagent_types::{ChangeSetId, SessionId, WorkspaceId};
use windagent_workspace_api::StorageMode;

#[derive(Debug, PartialEq)]
struct Snapshot {
    sessions: Vec<SessionRow>,
    s1_turns: Vec<TurnRow>,
    s1_items: Vec<ItemRow>,
    s2_items: Vec<ItemRow>,
    hits: Vec<SearchHit>,
    reviewed: Vec<ChangeSetRow>,
    changeset_files: Vec<ChangeSetFileRow>,
    usage_by_provider: Vec<UsageRow>,
    usage_by_day: Vec<UsageRow>,
}

fn snapshot(
    reader: &IndexReader,
    workspace: &WorkspaceId,
    s1: &SessionId,
    s2: &SessionId,
) -> Snapshot {
    Snapshot {
        sessions: reader.sessions(workspace).unwrap(),
        s1_turns: reader.turns(s1).unwrap(),
        s1_items: reader.items(s1, 0, 100).unwrap(),
        s2_items: reader.items(s2, 0, 100).unwrap(),
        hits: reader.search("hello", 10).unwrap(),
        reviewed: reader.changesets_by_state("kept").unwrap(),
        changeset_files: reader.changeset_files(&ChangeSetId::from("cs-s1")).unwrap(),
        usage_by_provider: reader
            .usage_summary(0, i64::MAX, UsageGroupBy::Provider)
            .unwrap(),
        usage_by_day: reader
            .usage_summary(0, i64::MAX, UsageGroupBy::Day)
            .unwrap(),
    }
}

fn write_logs(
    profile: &ProfileRoot,
    s1: &SessionId,
    s2: &SessionId,
) -> Vec<(
    std::path::PathBuf,
    Vec<windagent_session_api::log::EventRecord>,
)> {
    let workspace = WorkspaceId::from(WORKSPACE);
    let mut logs = Vec::new();
    for session in [s1, s2] {
        let events = session_events(session, &workspace);
        let path = profile.session_log(2026, session);
        append_batch(&path, &events[..4]).unwrap();
        append_batch(&path, &events[4..]).unwrap();
        logs.push((path, events));
    }
    logs
}

#[test]
fn rebuild_matches_the_incremental_index_and_sample_queries() {
    let dir = tempdir().unwrap();
    let profile = ProfileRoot::new(dir.path());
    let s1 = SessionId::from("s1");
    let s2 = SessionId::from("s2");
    let workspace = WorkspaceId::from(WORKSPACE);
    let logs = write_logs(&profile, &s1, &s2);

    let writer = IndexWriter::open(&profile.index_path()).unwrap();
    writer
        .upsert_workspace(WorkspaceInfo {
            id: workspace.clone(),
            root: "C:/repo".to_string(),
            name: "repo".to_string(),
            storage_mode: StorageMode::AppData,
            last_opened: TS,
        })
        .unwrap();
    for (path, events) in &logs {
        for event in events {
            writer.submit(path, event.clone()).unwrap();
        }
    }
    writer.close().unwrap();

    let incremental = {
        let reader = IndexReader::open(&profile.index_path()).unwrap();
        assert_eq!(reader.workspaces().unwrap().len(), 1);
        snapshot(&reader, &workspace, &s1, &s2)
    };
    assert_eq!(incremental.sessions.len(), 2);
    assert_eq!(incremental.s1_turns.len(), 1);
    assert_eq!(incremental.s1_turns[0].state, "completed");
    assert_eq!(incremental.s1_items.len(), 2);
    assert_eq!(incremental.hits.len(), 2);
    assert_eq!(incremental.hits[0].session_id, s1);
    assert_eq!(incremental.reviewed.len(), 2);
    assert_eq!(incremental.changeset_files.len(), 1);
    assert_eq!(incremental.changeset_files[0].review_state, "kept");
    assert_eq!(incremental.changeset_files[0].added, 3);
    assert_eq!(incremental.usage_by_provider.len(), 1);
    assert_eq!(incremental.usage_by_provider[0].input_tokens, 20);
    assert_eq!(incremental.usage_by_provider[0].output_tokens, 40);
    assert_eq!(incremental.usage_by_provider[0].cache_tokens, 74);
    assert_eq!(incremental.usage_by_day.len(), 1);
    assert_eq!(incremental.usage_by_day[0].key, "2026-01-15");
    let max_seq = incremental
        .sessions
        .iter()
        .map(|session| session.last_seq)
        .collect::<Vec<_>>();
    assert_eq!(max_seq, vec![8, 8]);

    let progress = Arc::new(Mutex::new(Vec::new()));
    let reported = Arc::clone(&progress);
    rebuild(
        &profile.index_path(),
        &[profile.sessions_dir()],
        move |step| {
            reported.lock().unwrap().push(step);
        },
    )
    .unwrap()
    .wait()
    .unwrap();

    let rebuilt = {
        let reader = IndexReader::open(&profile.index_path()).unwrap();
        // Workspaces are host metadata, not event-log data; the host restores
        // them from config after a rebuild.
        assert!(reader.workspaces().unwrap().is_empty());
        snapshot(&reader, &workspace, &s1, &s2)
    };
    assert_eq!(rebuilt, incremental);
    let progress = progress.lock().unwrap();
    assert_eq!(progress.last().unwrap().done, 2);
    assert_eq!(progress.last().unwrap().total, 2);
}

#[test]
fn needs_rebuild_tracks_the_schema_version() {
    let dir = tempdir().unwrap();
    let profile = ProfileRoot::new(dir.path());
    let index = profile.index_path();
    assert!(needs_rebuild(&index).unwrap(), "missing database");

    let writer = IndexWriter::open(&index).unwrap();
    writer.close().unwrap();
    assert!(!needs_rebuild(&index).unwrap());

    {
        let conn = Connection::open(&index).unwrap();
        conn.pragma_update(None, "user_version", 99).unwrap();
    }
    assert!(needs_rebuild(&index).unwrap(), "schema version mismatch");

    {
        let conn = Connection::open(&index).unwrap();
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)
            .unwrap();
    }
    assert!(!needs_rebuild(&index).unwrap());
}

#[test]
fn applying_the_same_events_twice_keeps_the_index_unchanged() {
    let dir = tempdir().unwrap();
    let profile = ProfileRoot::new(dir.path());
    let s1 = SessionId::from("s1");
    let workspace = WorkspaceId::from(WORKSPACE);
    let events = session_events(&s1, &workspace);
    let log_path = profile.session_log(2026, &s1);
    append_batch(&log_path, &events).unwrap();

    let writer = IndexWriter::open(&profile.index_path()).unwrap();
    for event in &events {
        writer.submit(&log_path, event.clone()).unwrap();
    }
    writer.flush().unwrap();
    for event in &events {
        writer.submit(&log_path, event.clone()).unwrap();
    }
    writer.flush().unwrap();
    writer.close().unwrap();

    let reader = IndexReader::open(&profile.index_path()).unwrap();
    let sessions = reader.sessions(&workspace).unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].last_seq, 8);
    assert_eq!(reader.items(&s1, 0, 100).unwrap().len(), 2);
    assert_eq!(reader.turns(&s1).unwrap().len(), 1);
    assert_eq!(reader.changesets_by_state("kept").unwrap().len(), 1);
    assert_eq!(
        reader
            .usage_summary(0, i64::MAX, UsageGroupBy::Provider)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn reader_sees_committed_batches_without_sqlite_busy() {
    let dir = tempdir().unwrap();
    let profile = ProfileRoot::new(dir.path());
    let workspace = WorkspaceId::from(WORKSPACE);
    let session = SessionId::from("s1");
    let log_path = profile.session_log(2026, &session);

    let writer = IndexWriter::open(&profile.index_path()).unwrap();
    let first = common::session_created(&session, 1, &workspace, TS);
    append_batch(&log_path, std::slice::from_ref(&first)).unwrap();
    writer.submit(&log_path, first).unwrap();
    writer.flush().unwrap();

    let reader_path = profile.index_path();
    let reader_workspace = workspace.clone();
    let reader_session = session.clone();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reader_stop = Arc::clone(&stop);
    let reader = std::thread::spawn(move || -> Result<u64, String> {
        let reader = IndexReader::open(&reader_path).map_err(|error| error.to_string())?;
        let mut reads = 0u64;
        while !reader_stop.load(std::sync::atomic::Ordering::Relaxed) {
            reader
                .sessions(&reader_workspace)
                .map_err(|error| error.to_string())?;
            reader
                .items(&reader_session, 0, 50)
                .map_err(|error| error.to_string())?;
            reader
                .usage_summary(0, i64::MAX, UsageGroupBy::Provider)
                .map_err(|error| error.to_string())?;
            reads += 1;
        }
        Ok(reads)
    });

    for seq in 2..=600u64 {
        let event = common::user_message(
            &session,
            seq,
            &windagent_types::ItemId::from(format!("i{seq}")),
            "stress",
            TS + seq as i64,
        );
        append_batch(&log_path, std::slice::from_ref(&event)).unwrap();
        writer.submit(&log_path, event).unwrap();
    }
    writer.flush().unwrap();
    std::thread::sleep(Duration::from_millis(100));
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let reads = reader.join().unwrap().expect("reader hit SQLITE_BUSY");
    writer.close().unwrap();

    assert!(reads > 0);
}

#[test]
fn rebuild_skips_a_directory_that_does_not_exist() {
    let dir = tempdir().unwrap();
    let profile = ProfileRoot::new(dir.path());
    let missing = profile.sessions_dir().join("2026");
    rebuild(&profile.index_path(), &[missing], |_| {})
        .unwrap()
        .wait()
        .unwrap();
    let reader = IndexReader::open(&profile.index_path()).unwrap();
    assert!(
        reader
            .sessions(&WorkspaceId::from(WORKSPACE))
            .unwrap()
            .is_empty()
    );
    assert!(!profile.index_path().is_dir());
}

/// Schema 4 `model_calls`, before the usage-ledger columns existed.
const V4_MODEL_CALLS: &str = "
CREATE TABLE model_calls (
    call_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    turn_id TEXT,
    provider_id TEXT NOT NULL,
    model_id TEXT NOT NULL,
    protocol TEXT NOT NULL,
    started INTEGER NOT NULL,
    first_byte_ms INTEGER,
    ended INTEGER,
    input_tokens INTEGER,
    output_tokens INTEGER,
    reasoning_tokens INTEGER,
    cache_read_tokens INTEGER,
    cache_write_tokens INTEGER,
    error TEXT,
    source TEXT NOT NULL DEFAULT 'internal'
);
";

#[test]
fn opening_a_v4_index_migrates_the_usage_ledger_in_place() {
    use windagent_session_store::index::ModelCallFilter;

    let dir = tempdir().unwrap();
    let path = dir.path().join("windagent.sqlite");
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(V4_MODEL_CALLS).unwrap();
        conn.execute(
            "INSERT INTO model_calls \
             (call_id, session_id, turn_id, provider_id, model_id, protocol, started, \
              first_byte_ms, ended, input_tokens, output_tokens, reasoning_tokens, \
              cache_read_tokens, cache_write_tokens, error, source) \
             VALUES ('old', 's-old', 't-old', 'p', 'm', 'openai_chat', 1000, 120, 1500, \
              10, 5, 0, 0, 0, NULL, 'internal')",
            [],
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 4).unwrap();
    }
    assert!(
        !needs_rebuild(&path).unwrap(),
        "a v4 index is migrated in place, not rebuilt"
    );

    let writer = IndexWriter::open(&path).unwrap();
    writer.close().unwrap();

    {
        let conn = Connection::open(&path).unwrap();
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, i64::from(SCHEMA_VERSION));
        conn.execute(
            "INSERT INTO model_calls \
             (call_id, session_id, turn_id, provider_id, model_id, protocol, started, \
              ended, input_tokens, output_tokens, error, source, caller, task_kind, \
              routing, attempts) \
             VALUES ('new-ok', 's-new', 't-new', 'q', 'n', 'openai_chat', 2000, 2500, \
              20, 7, NULL, 'internal', \
              '{\"kind\":\"worker\",\"name\":\"Khảo sát\"}', 'code', \
              '{\"cause\":\"auto\",\"note\":\"Auto, luật 1\"}', \
              '[{\"provider_id\":\"p\",\"model_id\":\"m\"},{\"provider_id\":\"q\",\"model_id\":\"n\"}]')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO model_calls \
             (call_id, session_id, turn_id, provider_id, model_id, protocol, started, \
              ended, input_tokens, output_tokens, error, error_code, source) \
             VALUES ('new-error', 's-new', 't-new', 'q', 'n', 'openai_chat', 3000, \
              3100, 5, 0, 'Provider trả lỗi: 429', 'provider_rate_limited', 'internal')",
            [],
        )
        .unwrap();
    }

    let reader = IndexReader::open(&path).unwrap();
    let first = reader
        .model_call_page(&ModelCallFilter {
            from: 0,
            to: 10_000,
            limit: 2,
            ..ModelCallFilter::default()
        })
        .unwrap();
    assert_eq!(first.total, 3);
    assert_eq!(first.errors, 1);
    assert!(first.has_more);
    let ids: Vec<&str> = first.rows.iter().map(|row| row.call_id.as_str()).collect();
    assert_eq!(ids, vec!["new-error", "new-ok"]);
    let ok = &first.rows[1];
    let caller = ok.caller.as_ref().expect("caller column parsed");
    assert_eq!(caller.kind, "worker");
    assert_eq!(caller.name.as_deref(), Some("Khảo sát"));
    assert_eq!(ok.task_kind.as_deref(), Some("code"));
    let routing = ok.routing.as_ref().expect("routing column parsed");
    assert_eq!(routing.cause, "auto");
    assert_eq!(routing.note.as_deref(), Some("Auto, luật 1"));
    assert_eq!(ok.attempts.len(), 2);
    assert_eq!(ok.attempts[1].provider_id, "q");
    assert_eq!(ok.attempts[1].model_id, "n");

    let cursor = (first.rows[1].started, first.rows[1].call_id.clone());
    let second = reader
        .model_call_page(&ModelCallFilter {
            from: 0,
            to: 10_000,
            cursor: Some(cursor),
            limit: 2,
            ..ModelCallFilter::default()
        })
        .unwrap();
    assert!(!second.has_more);
    assert_eq!(second.rows.len(), 1);
    let old = &second.rows[0];
    assert_eq!(old.call_id, "old");
    assert!(old.caller.is_none());
    assert!(old.task_kind.is_none());
    assert!(old.routing.is_none());
    assert!(old.attempts.is_empty());
    assert_eq!(old.input_tokens, Some(10));
    assert!(old.error_code.is_none());

    let failed = reader
        .model_call_page(&ModelCallFilter {
            from: 0,
            to: 10_000,
            ok: Some(false),
            limit: 10,
            ..ModelCallFilter::default()
        })
        .unwrap();
    assert_eq!(failed.total, 1);
    assert_eq!(failed.rows[0].call_id, "new-error");
    assert_eq!(
        failed.rows[0].error_code.as_deref(),
        Some("provider_rate_limited")
    );

    let breakdown = reader.usage_breakdown(0, 10_000, 0).unwrap();
    let old_bucket = breakdown
        .iter()
        .find(|row| row.provider_id == "p")
        .expect("old bucket");
    assert_eq!(old_bucket.calls, 1);
    assert_eq!(old_bucket.errors, 0);
    assert_eq!(old_bucket.input_tokens, 10);
    let new_bucket = breakdown
        .iter()
        .find(|row| row.provider_id == "q")
        .expect("new bucket");
    assert_eq!(new_bucket.calls, 2);
    assert_eq!(new_bucket.errors, 1);
    assert_eq!(new_bucket.input_tokens, 25);
    assert_eq!(new_bucket.output_tokens, 7);
}
