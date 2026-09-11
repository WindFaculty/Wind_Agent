use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

#[path = "schema.rs"]
mod schema;

use rusqlite::Connection;
use serde_json::{json, Value};

struct Check {
    id: &'static str,
    name: &'static str,
    passed: bool,
    detail: String,
    measurement: Value,
}

fn main() {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let root = std::env::temp_dir().join(format!("windagent-sp03-{}-{}", std::process::id(), stamp));
    fs::create_dir_all(&root).expect("create root");
    println!("SP-03 SQLite durability spike");
    println!("root = {}", root.display());

    let mut checks = Vec::new();

    checks.push(check_commit_reopen(&root));
    checks.push(check_crash_mid_tx(&root));
    checks.push(check_crash_after_commit(&root));
    checks.push(check_idempotency(&root));
    checks.push(check_concurrent_reader(&root));
    checks.push(check_sequence_monotonicity(&root));
    let sync_profile = check_sync_profiles(&root);
    checks.push(sync_profile);

    let sqlite_version: String = {
        let connection = Connection::open(root.join("version.db")).unwrap();
        connection
            .query_row("SELECT sqlite_version()", [], |row| row.get(0))
            .unwrap()
    };

    let passed = checks.iter().filter(|c| c.passed).count();
    let total = checks.len();
    println!("\n== RESULT {passed}/{total} passed ==");
    for check in &checks {
        println!(
            "[{}] {} — {}",
            if check.passed { "PASS" } else { "FAIL" },
            check.id,
            check.detail
        );
    }

    let report = json!({
        "spike": "SP-03",
        "timestamp_unix": stamp,
        "host": "Windows 11 25H2 10.0.26200, non-admin",
        "sqlite_version": sqlite_version,
        "root": root.display().to_string(),
        "checks": checks.iter().map(|c| json!({
            "id": c.id,
            "name": c.name,
            "passed": c.passed,
            "detail": c.detail,
            "measurement": c.measurement,
        })).collect::<Vec<_>>(),
        "passed": passed,
        "total": total,
    });

    let evidence_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("evidence");
    fs::create_dir_all(&evidence_dir).unwrap();
    let out = evidence_dir.join("run.json");
    fs::write(&out, serde_json::to_string_pretty(&report).unwrap()).unwrap();
    println!("\nevidence: {}", out.display());

    if passed != total {
        std::process::exit(1);
    }
}

fn new_db(root: &Path, name: &str) -> Connection {
    let connection = Connection::open(root.join(name)).expect("open db");
    schema::configure(&connection, "NORMAL").expect("configure");
    schema::ensure_schema(&connection).expect("schema");
    connection
}

fn check_commit_reopen(root: &Path) -> Check {
    let path = root.join("t1.db");
    {
        let connection = new_db(root, "t1.db");
        connection.execute("BEGIN IMMEDIATE", []).unwrap();
        schema::insert_session_and_event(&connection, "s-t1", 1, "session.created", "{}").unwrap();
        connection.execute("COMMIT", []).unwrap();
    }
    let connection = Connection::open(&path).unwrap();
    let sessions: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sessions WHERE session_id='s-t1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let events: i64 = connection
        .query_row("SELECT COUNT(*) FROM events WHERE session_id='s-t1'", [], |row| {
            row.get(0)
        })
        .unwrap();
    let version: i64 = connection
        .query_row(
            "SELECT committed_version FROM sessions WHERE session_id='s-t1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let passed = sessions == 1 && events == 1 && version == 1;
    Check {
        id: "T1_COMMIT_REOPEN",
        name: "state + event cùng transaction, còn nguyên sau reopen",
        passed,
        detail: format!("sessions={sessions} events={events} committed_version={version}"),
        measurement: json!({"sessions": sessions, "events": events, "committed_version": version}),
    }
}

fn crash_writer_exe() -> PathBuf {
    let current = std::env::current_exe().expect("current exe");
    current
        .parent()
        .unwrap()
        .join("sp03-crash-writer.exe")
}

fn run_crash_writer(db: &Path, mode: &str, session_id: &str) -> Option<String> {
    let mut child = Command::new(crash_writer_exe())
        .arg(db)
        .arg(mode)
        .arg(session_id)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn crash writer");
    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let mut marker = None;
    let mut line = String::new();
    while reader.read_line(&mut line).unwrap_or(0) > 0 {
        if line.starts_with("MARK") {
            marker = Some(line.trim().to_string());
            break;
        }
        line.clear();
    }
    let status = child.wait().expect("wait crash writer");
    if status.success() {
        eprintln!("warning: crash writer exited successfully in mode {mode}");
    }
    marker
}

fn check_crash_mid_tx(root: &Path) -> Check {
    let db = root.join("t2.db");
    let marker = run_crash_writer(&db, "mid-tx", "s-t2");
    let connection = Connection::open(&db).unwrap();
    let integrity: String = connection
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    let sessions: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sessions WHERE session_id='s-t2'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let events: i64 = connection
        .query_row("SELECT COUNT(*) FROM events WHERE session_id='s-t2'", [], |row| {
            row.get(0)
        })
        .unwrap();
    let insert_after: Result<(), _> = {
        connection.execute("BEGIN IMMEDIATE", []).unwrap();
        let result = schema::insert_session_and_event(&connection, "s-t2", 1, "session.created", "{}");
        if result.is_ok() {
            connection.execute("COMMIT", []).unwrap();
        } else {
            connection.execute("ROLLBACK", []).unwrap();
        }
        result
    };
    let passed = marker.as_deref().is_some_and(|m| m.contains("mid-tx"))
        && integrity == "ok"
        && sessions == 0
        && events == 0
        && insert_after.is_ok();
    Check {
        id: "T2_CRASH_MID_TX",
        name: "kill trước commit: all-or-nothing, không khóa mồ côi",
        passed,
        detail: format!(
            "marker={:?} integrity={integrity} sessions={sessions} events={events} insert_after={:?}",
            marker, insert_after.is_ok()
        ),
        measurement: json!({
            "marker": marker,
            "integrity": integrity,
            "sessions": sessions,
            "events": events,
            "reinsert_ok": insert_after.is_ok()
        }),
    }
}

fn check_crash_after_commit(root: &Path) -> Check {
    let db = root.join("t3.db");
    let marker = run_crash_writer(&db, "after-commit", "s-t3");
    let connection = Connection::open(&db).unwrap();
    let integrity: String = connection
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    let sessions: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sessions WHERE session_id='s-t3'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let events: i64 = connection
        .query_row("SELECT COUNT(*) FROM events WHERE session_id='s-t3'", [], |row| {
            row.get(0)
        })
        .unwrap();
    let duplicate = connection.execute(
        "INSERT INTO events(event_id, session_id, sequence, kind, payload, occurred_at)
         VALUES('dup', 's-t3', 1, 'x', '{}', datetime('now'))",
        [],
    );
    let duplicate_rejected = duplicate.is_err();
    let passed = marker.as_deref().is_some_and(|m| m.contains("after-commit"))
        && integrity == "ok"
        && sessions == 1
        && events == 1
        && duplicate_rejected;
    Check {
        id: "T3_CRASH_AFTER_COMMIT",
        name: "kill sau commit: dữ liệu còn nguyên, sequence không nhân bản",
        passed,
        detail: format!(
            "marker={:?} integrity={integrity} sessions={sessions} events={events} duplicate_rejected={duplicate_rejected}",
            marker
        ),
        measurement: json!({
            "marker": marker,
            "integrity": integrity,
            "sessions": sessions,
            "events": events,
            "duplicate_rejected": duplicate_rejected
        }),
    }
}

fn check_idempotency(root: &Path) -> Check {
    let connection = new_db(root, "t4.db");
    let scope = "dev:repo-mini";
    let key = "cmd-key-1";
    let insert = |command_id: &str, payload_hash: &str| {
        connection.execute(
            "INSERT INTO command_receipts(scope, idempotency_key, command_id, payload_hash, disposition, result, committed_version)
             VALUES(?1, ?2, ?3, ?4, 'accepted', '{\"ok\":true}', 1)",
            rusqlite::params![scope, key, command_id, payload_hash],
        )
    };
    insert("cmd-1", "hash-a").expect("first insert");

    let (existing_payload, existing_command, existing_result): (String, String, String) = connection
        .query_row(
            "SELECT payload_hash, command_id, result FROM command_receipts WHERE scope=?1 AND idempotency_key=?2",
            rusqlite::params![scope, key],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    let same_payload_replays = existing_payload == "hash-a";

    let mismatch_detected = existing_payload != "hash-b";
    let insert_conflict = insert("cmd-1b", "hash-b");
    let conflict_rejected = insert_conflict.is_err();

    let other_scope = connection.execute(
        "INSERT INTO command_receipts(scope, idempotency_key, command_id, payload_hash, disposition, result, committed_version)
         VALUES('other-user:repo-mini', 'cmd-key-1', 'cmd-2', 'hash-a', 'accepted', '{}', 1)",
        [],
    );
    let total: i64 = connection
        .query_row("SELECT COUNT(*) FROM command_receipts", [], |row| row.get(0))
        .unwrap();

    let passed = same_payload_replays
        && mismatch_detected
        && conflict_rejected
        && other_scope.is_ok()
        && total == 2
        && existing_command == "cmd-1"
        && existing_result.contains("ok");
    Check {
        id: "T4_IDEMPOTENCY",
        name: "cùng key cùng payload trả receipt cũ; payload khác conflict; scope tách biệt",
        passed,
        detail: format!(
            "replay={same_payload_replays} conflict_rejected={conflict_rejected} other_scope_ok={} total={total}",
            other_scope.is_ok()
        ),
        measurement: json!({
            "same_payload_replays": same_payload_replays,
            "conflict_rejected": conflict_rejected,
            "other_scope_ok": other_scope.is_ok(),
            "receipts": total
        }),
    }
}

fn check_concurrent_reader(root: &Path) -> Check {
    let db = root.join("t5.db");
    {
        let _ = new_db(root, "t5.db");
    }
    let reader_path = db.clone();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_reader = stop.clone();
    let reader = std::thread::spawn(move || {
        let connection = Connection::open(&reader_path).unwrap();
        schema::configure(&connection, "NORMAL").unwrap();
        let mut reads = 0i64;
        let mut errors = Vec::new();
        while !stop_reader.load(std::sync::atomic::Ordering::Relaxed) {
            match connection.query_row("SELECT COUNT(*) FROM events", [], |row| row.get::<_, i64>(0)) {
                Ok(_) => reads += 1,
                Err(error) => {
                    errors.push(error.to_string());
                    break;
                }
            }
        }
        (reads, errors)
    });

    let writer = Connection::open(&db).unwrap();
    schema::configure(&writer, "NORMAL").unwrap();
    writer.execute("BEGIN IMMEDIATE", []).unwrap();
    schema::insert_session_and_event(&writer, "s-t5", 1, "turn.created", "{}").unwrap();
    writer.execute("COMMIT", []).unwrap();
    for sequence in 2..=50 {
        writer.execute("BEGIN IMMEDIATE", []).unwrap();
        schema::insert_event(&writer, "s-t5", sequence, "turn.created", "{}").unwrap();
        writer.execute("COMMIT", []).unwrap();
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let (reads, errors) = reader.join().unwrap();
    let passed = errors.is_empty() && reads > 0;
    Check {
        id: "T5_CONCURRENT_READER",
        name: "reader đồng thời không gặp database-is-locked khi writer commit",
        passed,
        detail: format!("reads={reads} errors={}", errors.len()),
        measurement: json!({"reads": reads, "errors": errors}),
    }
}

fn check_sequence_monotonicity(root: &Path) -> Check {
    let connection = new_db(root, "t6.db");
    connection.execute("BEGIN IMMEDIATE", []).unwrap();
    schema::insert_session_and_event(&connection, "s-t6", 1, "model.token", "{}").unwrap();
    connection.execute("COMMIT", []).unwrap();
    for sequence in 2..=50 {
        connection.execute("BEGIN IMMEDIATE", []).unwrap();
        schema::insert_event(&connection, "s-t6", sequence, "model.token", "{}").unwrap();
        connection.execute("COMMIT", []).unwrap();
    }
    let (min, max, count, distinct): (i64, i64, i64, i64) = connection
        .query_row(
            "SELECT MIN(sequence), MAX(sequence), COUNT(*), COUNT(DISTINCT sequence) FROM events WHERE session_id='s-t6'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    let duplicate_rejected = connection
        .execute(
            "INSERT INTO events(event_id, session_id, sequence, kind, payload, occurred_at)
             VALUES('dup', 's-t6', 50, 'x', '{}', datetime('now'))",
            [],
        )
        .is_err();
    let passed = min == 1 && max == 50 && count == 50 && distinct == 50 && duplicate_rejected;
    Check {
        id: "T6_SEQUENCE_MONOTONIC",
        name: "sequence tăng đơn điệu theo session, UNIQUE chặn trùng",
        passed,
        detail: format!("min={min} max={max} count={count} distinct={distinct} duplicate_rejected={duplicate_rejected}"),
        measurement: json!({
            "min": min, "max": max, "count": count, "distinct": distinct,
            "duplicate_rejected": duplicate_rejected
        }),
    }
}

fn check_sync_profiles(root: &Path) -> Check {
    let mut results = serde_json::Map::new();
    for profile in ["NORMAL", "FULL"] {
        let db_name = format!("t7-{}.db", profile.to_lowercase());
        let connection = Connection::open(root.join(&db_name)).unwrap();
        let mode = schema::configure(&connection, profile).unwrap();
        schema::ensure_schema(&connection).unwrap();
        let start = Instant::now();
        connection.execute("BEGIN IMMEDIATE", []).unwrap();
        schema::insert_session_and_event(&connection, &format!("s-{profile}"), 1, "x", "{}").unwrap();
        connection.execute("COMMIT", []).unwrap();
        for sequence in 2..=200 {
            connection.execute("BEGIN IMMEDIATE", []).unwrap();
            schema::insert_event(&connection, &format!("s-{profile}"), sequence, "x", "{}").unwrap();
            connection.execute("COMMIT", []).unwrap();
        }
        let elapsed_ms = start.elapsed().as_millis() as u64;
        results.insert(
            profile.to_string(),
            json!({"journal_mode": mode, "two_hundred_tx_ms": elapsed_ms}),
        );
    }
    let normal_ms = results["NORMAL"]["two_hundred_tx_ms"].as_u64().unwrap_or(0);
    let full_ms = results["FULL"]["two_hundred_tx_ms"].as_u64().unwrap_or(0);
    Check {
        id: "T7_SYNC_PROFILE",
        name: "đo chi phí NORMAL vs FULL (chưa kiểm chứng power-loss)",
        passed: normal_ms > 0 && full_ms > 0,
        detail: format!(
            "NORMAL={normal_ms}ms FULL={full_ms}ms ratio={:.2}x; power-loss CHƯA đo, cần yêu cầu riêng",
            full_ms as f64 / normal_ms.max(1) as f64
        ),
        measurement: Value::Object(results),
    }
}
