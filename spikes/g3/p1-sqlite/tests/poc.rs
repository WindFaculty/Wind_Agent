use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use poc_p1_sqlite::{Event, append_batch, index_events, init_index, read_log, rebuild_index};
use rusqlite::{Connection, OpenFlags};
use serde_json::json;
use tempfile::tempdir;

fn batch(session_id: &str, start_seq: u64, count: usize) -> Vec<Event> {
    (0..count)
        .map(|offset| {
            let seq = start_seq + offset as u64;
            let event_type = if seq % 10 == 0 { "turn" } else { "message" };
            Event::new(session_id, seq, event_type, json!({"n": seq}))
        })
        .collect()
}

#[test]
fn a2_torn_batch_returns_complete_batches_only() {
    let dir = tempdir().unwrap();
    let log_path = dir.path().join("session.jsonl");

    for batch_no in 0..3 {
        let events = batch("s1", batch_no * 10 + 1, 10);
        append_batch(&log_path, &events).unwrap();
    }

    // Simulate a crash after four event lines were written but before the sync line.
    {
        let mut raw = OpenOptions::new().append(true).open(&log_path).unwrap();
        for seq in 31..=34 {
            serde_json::to_writer(
                &mut raw,
                &Event::new("s1", seq, "message", json!({"n": seq})),
            )
            .unwrap();
            raw.write_all(b"\n").unwrap();
        }
        raw.sync_data().unwrap();
    }

    let (events, discarded) = read_log(&log_path).unwrap();
    assert_eq!(events.len(), 30);
    assert_eq!(discarded, 4);
    assert_eq!(
        events.iter().map(|event| event.seq).collect::<Vec<_>>(),
        (1..=30).collect::<Vec<_>>()
    );
}

#[derive(Debug, PartialEq)]
struct Snapshot {
    session_rows: i64,
    turn_rows: i64,
    event_rows: i64,
    event_max_seq: Vec<(String, i64)>,
    session_max_seq: Vec<(String, i64)>,
}

fn snapshot(conn: &Connection) -> Snapshot {
    let count = |table: &str| -> i64 {
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .unwrap()
    };
    let event_max_seq = conn
        .prepare("SELECT session_id, MAX(seq) FROM events GROUP BY session_id ORDER BY session_id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<Vec<(String, i64)>>>()
        .unwrap();
    let session_max_seq = conn
        .prepare("SELECT session_id, max_seq FROM sessions ORDER BY session_id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<Vec<(String, i64)>>>()
        .unwrap();
    Snapshot {
        session_rows: count("sessions"),
        turn_rows: count("turns"),
        event_rows: count("events"),
        event_max_seq,
        session_max_seq,
    }
}

#[test]
fn a3_rebuild_equals_incremental_index() {
    let dir = tempdir().unwrap();
    let logs_dir = dir.path().join("logs");
    fs::create_dir_all(&logs_dir).unwrap();
    let log_path = logs_dir.join("s1.jsonl");
    let db_path = dir.path().join("index.db");

    let mut conn = Connection::open(&db_path).unwrap();
    init_index(&conn).unwrap();
    for batch_no in 0..5 {
        let events = batch("s1", batch_no * 10 + 1, 10);
        append_batch(&log_path, &events).unwrap();
        index_events(&mut conn, &events).unwrap();
    }
    let incremental = snapshot(&conn);
    assert_eq!(incremental.event_rows, 50);
    assert_eq!(incremental.turn_rows, 5);
    drop(conn);

    rebuild_index(&db_path, &logs_dir).unwrap();

    let conn = Connection::open(&db_path).unwrap();
    let rebuilt = snapshot(&conn);
    println!("A3: incremental={incremental:?}");
    println!("A3: rebuilt={rebuilt:?}");
    assert_eq!(rebuilt, incremental);
    assert_eq!(rebuilt.session_rows, 1);
    assert_eq!(rebuilt.event_rows, 50);
    assert_eq!(rebuilt.turn_rows, 5);
}

#[test]
fn a5_read_only_wal_reader_never_gets_busy_while_writer_appends() {
    let dir = tempdir().unwrap();
    let log_path = dir.path().join("session.jsonl");
    let db_path = dir.path().join("index.db");

    {
        let conn = Connection::open(&db_path).unwrap();
        init_index(&conn).unwrap();
    }

    let (ready_tx, ready_rx) = mpsc::channel();
    let writer_db = db_path.clone();
    let writer_log = log_path.clone();
    let writer = thread::spawn(move || {
        let mut conn = Connection::open(&writer_db).unwrap();
        let deadline = Instant::now() + Duration::from_secs(6);
        let mut seq = 1u64;
        let mut batches = 0usize;
        while Instant::now() < deadline {
            let events = batch("s1", seq, 10);
            seq += 10;
            append_batch(&writer_log, &events).expect("append batch");
            index_events(&mut conn, &events).expect("index batch");
            batches += 1;
            if batches == 1 {
                ready_tx.send(()).unwrap();
            }
        }
        (batches, seq - 1)
    });

    ready_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("writer did not produce its first batch");

    let reader_db = db_path.clone();
    let reader = thread::spawn(move || {
        let conn = Connection::open_with_flags(&reader_db, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("open read-only");
        conn.busy_timeout(Duration::ZERO).unwrap();
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut reads = 0u64;
        let mut first_error = None;
        while Instant::now() < deadline {
            match conn.query_row("SELECT COUNT(*), MAX(seq) FROM events", [], |row| {
                let count: i64 = row.get(0)?;
                let max_seq: Option<i64> = row.get(1)?;
                Ok((count, max_seq))
            }) {
                Ok(_) => reads += 1,
                Err(err) => {
                    first_error = Some(err.to_string());
                    break;
                }
            }
        }
        (mode, reads, first_error)
    });

    let (batches, last_seq) = writer.join().unwrap();
    let (mode, reads, first_error) = reader.join().unwrap();
    assert_eq!(mode.to_ascii_lowercase(), "wal");
    println!(
        "A5: journal_mode={mode} batches={batches} events={last_seq} reads={reads} first_error={first_error:?}"
    );
    assert_eq!(first_error, None);
    assert!(reads > 0);
}
