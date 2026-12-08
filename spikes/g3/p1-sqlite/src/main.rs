use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use poc_p1_sqlite::{Event, Result, append_batch, rebuild_index};
use rusqlite::Connection;
use serde_json::json;

const SESSIONS: usize = 200;
const EVENTS_PER_SESSION: usize = 500;
const BATCH_SIZE: usize = 10;

fn main() -> Result<()> {
    match std::env::args().nth(1).as_deref() {
        Some("bench") => bench(),
        _ => {
            eprintln!("usage: poc-p1-sqlite bench");
            std::process::exit(2);
        }
    }
}

fn bench() -> Result<()> {
    let root = Path::new("bench-data");
    if root.exists() {
        fs::remove_dir_all(root)?;
    }
    let logs_dir = root.join("logs");
    fs::create_dir_all(&logs_dir)?;
    let db_path = root.join("index.db");

    let write_start = Instant::now();
    let mut event_total = 0usize;
    let mut batch_total = 0usize;
    for session in 0..SESSIONS {
        let session_id = format!("session-{session:03}");
        let log_path = logs_dir.join(format!("{session_id}.jsonl"));
        for batch_no in 0..EVENTS_PER_SESSION / BATCH_SIZE {
            let first_seq = (batch_no * BATCH_SIZE + 1) as u64;
            let events: Vec<Event> = (0..BATCH_SIZE)
                .map(|offset| {
                    let seq = first_seq + offset as u64;
                    let event_type = if seq % 10 == 0 { "turn" } else { "message" };
                    Event::new(
                        &session_id,
                        seq,
                        event_type,
                        json!({"text": format!("event {seq}")}),
                    )
                })
                .collect();
            append_batch(&log_path, &events)?;
            event_total += events.len();
            batch_total += 1;
        }
    }
    let write_elapsed = write_start.elapsed();
    let log_bytes = directory_bytes(&logs_dir)?;

    let rebuild_start = Instant::now();
    rebuild_index(&db_path, &logs_dir)?;
    let rebuild_elapsed = rebuild_start.elapsed();

    let conn = Connection::open(&db_path)?;
    let count = |table: &str| -> rusqlite::Result<i64> {
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get(0)
        })
    };
    let sessions = count("sessions")?;
    let turns = count("turns")?;
    let events = count("events")?;
    let journal_mode: String = conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
    drop(conn);

    if sessions != SESSIONS as i64 || events != event_total as i64 {
        return Err(std::io::Error::other("bench index is inconsistent with the log").into());
    }

    let db_bytes = fs::metadata(&db_path)?.len();
    let wal_bytes = fs::metadata(sidecar(&db_path, "-wal"))
        .map(|meta| meta.len())
        .unwrap_or(0);

    let write_s = write_elapsed.as_secs_f64();
    let rebuild_s = rebuild_elapsed.as_secs_f64();
    println!(
        "sessions={sessions} turns={turns} events={events} journal_mode={journal_mode} sqlite_version={}",
        rusqlite::version()
    );
    println!(
        "write: {write_s:.3}s, {:.0} events/s, {batch_total} batches, {:.0} batches/s",
        event_total as f64 / write_s,
        batch_total as f64 / write_s
    );
    println!("log_size_bytes={log_bytes}");
    println!(
        "rebuild: {rebuild_s:.3}s, {:.0} events/s",
        event_total as f64 / rebuild_s
    );
    println!("db_size_bytes={db_bytes} wal_size_bytes={wal_bytes}");
    Ok(())
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    PathBuf::from(format!("{}{suffix}", path.display()))
}

fn directory_bytes(dir: &Path) -> std::io::Result<u64> {
    let mut total = 0;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            total += entry.metadata()?.len();
        }
    }
    Ok(total)
}
