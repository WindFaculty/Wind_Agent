use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

#[path = "store.rs"]
mod store;

use serde_json::json;
use std::sync::Arc;
use store::{reconcile, Store};

struct Check {
    id: &'static str,
    name: &'static str,
    passed: bool,
    detail: String,
    measurement: serde_json::Value,
}

fn main() {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let root = std::env::temp_dir().join(format!("windagent-sp04-{}-{}", std::process::id(), stamp));
    fs::create_dir_all(&root).unwrap();
    println!("SP-04 artifact atomic-write spike");
    println!("root = {}", root.display());

    let mut checks = Vec::new();
    checks.push(check_happy_path(&root));
    checks.push(check_mid_write_crash(&root));
    checks.push(check_before_rename_crash(&root));
    checks.push(check_after_rename_crash(&root));
    checks.push(check_concurrent_scanner(&root));
    checks.push(check_metadata_resolves(&root));
    checks.push(check_orphan_ledger(&root));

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
        "spike": "SP-04",
        "timestamp_unix": stamp,
        "host": "Windows 11 25H2 10.0.26200, non-admin",
        "root": root.display().to_string(),
        "checks": checks.iter().map(|c| json!({
            "id": c.id, "name": c.name, "passed": c.passed,
            "detail": c.detail, "measurement": c.measurement,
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

fn crash_writer_exe() -> PathBuf {
    std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .join("sp04-crash-writer.exe")
}

fn run_crash_writer(root: &Path, artifact_id: &str, mode: &str) -> Option<String> {
    let mut child = Command::new(crash_writer_exe())
        .arg(root)
        .arg(artifact_id)
        .arg(mode)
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
    let _ = child.wait();
    marker
}

fn metadata_count(store: &Store, artifact_id: &str) -> i64 {
    store
        .connection()
        .query_row(
            "SELECT COUNT(*) FROM artifact_metadata WHERE artifact_id = ?1",
            rusqlite::params![artifact_id],
            |row| row.get(0),
        )
        .unwrap()
}

fn check_happy_path(root: &Path) -> Check {
    let store = Store::new(root.join("t1"));
    let bytes = b"artifact payload happy path".to_vec();
    let outcome = store.commit("a1", &bytes);
    let final_exists = store.final_path("a1").exists();
    let bytes_on_disk = fs::read(store.final_path("a1")).unwrap_or_default();
    let hash_ok = store::hex_sha256(&bytes_on_disk) == outcome.sha256;
    let report = reconcile(&store, Duration::from_secs(5));
    let metadata = metadata_count(&store, "a1");
    let passed = final_exists
        && hash_ok
        && metadata == 1
        && report.metadata_unresolved.is_empty()
        && report.hash_mismatches.is_empty()
        && report.final_quarantined.is_empty()
        && report.temp_removed.is_empty();
    Check {
        id: "T1_HAPPY_PATH",
        name: "temp→flush→rename→metadata; hash/khóa metadata khớp file final",
        passed,
        detail: format!(
            "final={final_exists} hash_ok={hash_ok} metadata={metadata} unresolved={} quarantined={}",
            report.metadata_unresolved.len(),
            report.final_quarantined.len()
        ),
        measurement: json!({
            "final_exists": final_exists, "hash_ok": hash_ok, "metadata": metadata,
            "unresolved": report.metadata_unresolved, "quarantined": report.final_quarantined
        }),
    }
}

fn crash_case(root: &Path, name: &str, artifact_id: &str, mode: &str) -> Check {
    let store = Store::new(root.join(name));
    let marker = run_crash_writer(&store.root, artifact_id, mode);
    let temp_exists = store.temp_path(artifact_id).exists();
    let final_exists_initial = store.final_path(artifact_id).exists();
    let initial_ok = match mode {
        "after-rename" => !temp_exists && final_exists_initial,
        _ => temp_exists && !final_exists_initial,
    };
    let first = reconcile(&store, Duration::from_secs(5));
    let protected_early = first.protected.iter().any(|p| p.contains(artifact_id));
    let removed_early = first
        .temp_removed
        .iter()
        .chain(first.final_quarantined.iter())
        .any(|p| p.contains(artifact_id));
    std::thread::sleep(Duration::from_millis(600));
    let second = reconcile(&store, Duration::from_millis(300));
    let removed_late = second
        .temp_removed
        .iter()
        .chain(second.final_quarantined.iter())
        .any(|p| p.contains(artifact_id));
    let temp_gone = !store.temp_path(artifact_id).exists();
    let final_gone = !store.final_path(artifact_id).exists();
    let metadata = metadata_count(&store, artifact_id);
    let passed = marker
        .as_deref()
        .is_some_and(|m| m.contains(mode))
        && initial_ok
        && protected_early
        && !removed_early
        && removed_late
        && temp_gone
        && final_gone
        && metadata == 0;
    Check {
        id: match name {
            "t2" => "T2_MID_WRITE_CRASH",
            "t3" => "T3_BEFORE_RENAME_CRASH",
            _ => "T4_AFTER_RENAME_CRASH",
        },
        name: "crash từng bước: không metadata trỏ file chưa finalize; chỉ dọn sau grace",
        passed,
        detail: format!(
            "marker={marker:?} initial_ok={initial_ok} temp_exists={temp_exists} final_exists_initial={final_exists_initial} protected_early={protected_early} removed_early={removed_early} removed_late={removed_late} temp_gone={temp_gone} final_gone={final_gone} metadata={metadata}"
        ),
        measurement: json!({
            "marker": marker, "initial_ok": initial_ok, "temp_exists": temp_exists,
            "final_exists_initial": final_exists_initial, "protected_early": protected_early,
            "removed_early": removed_early, "removed_late": removed_late,
            "temp_gone": temp_gone, "final_gone": final_gone, "metadata": metadata
        }),
    }
}

fn check_mid_write_crash(root: &Path) -> Check {
    crash_case(root, "t2", "a2", "mid-write")
}

fn check_before_rename_crash(root: &Path) -> Check {
    crash_case(root, "t3", "a3", "before-rename")
}

fn check_after_rename_crash(root: &Path) -> Check {
    let check = crash_case(root, "t4", "a4", "after-rename");
    let quarantine_exists = root.join("t4").join("quarantine").exists()
        && fs::read_dir(root.join("t4").join("quarantine"))
            .map(|mut entries| entries.next().is_some())
            .unwrap_or(false);
    Check {
        id: check.id,
        name: check.name,
        passed: check.passed && quarantine_exists,
        detail: format!("{} quarantine_nonempty={quarantine_exists}", check.detail),
        measurement: check.measurement,
    }
}

fn check_concurrent_scanner(root: &Path) -> Check {
    let store = Arc::new(Store::new(root.join("t5")));
    let payload = vec![9u8; 128 * 1024];
    let writer_store = store.clone();
    let writer = std::thread::spawn(move || {
        let temp = writer_store.write_temp("a-t5", &payload);
        std::thread::sleep(Duration::from_millis(500));
        let final_path = writer_store.final_path("a-t5");
        fs::create_dir_all(final_path.parent().unwrap()).unwrap();
        fs::rename(&temp, &final_path).unwrap();
        writer_store.commit_metadata("a-t5", &payload);
        fs::remove_file(writer_store.inflight_path("a-t5")).ok();
    });

    let mut protected_seen = false;
    let mut active_touched = false;
    while !writer.is_finished() {
        let report = reconcile(&store, Duration::from_millis(0));
        if report.protected.iter().any(|p| p.contains("a-t5")) {
            protected_seen = true;
        }
        if report
            .temp_removed
            .iter()
            .chain(report.final_quarantined.iter())
            .any(|p| p.contains("a-t5"))
        {
            active_touched = true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    writer.join().unwrap();

    let final_exists = store.final_path("a-t5").exists();
    let metadata = metadata_count(&store, "a-t5");
    let after = reconcile(&store, Duration::from_millis(0));
    let passed = protected_seen
        && !active_touched
        && final_exists
        && metadata == 1
        && after.final_quarantined.is_empty()
        && after.temp_removed.is_empty();
    Check {
        id: "T5_CONCURRENT_SCANNER",
        name: "scanner chạy đồng thời không dọn file đang commit (inflight marker + pid)",
        passed,
        detail: format!(
            "protected_seen={protected_seen} active_touched={active_touched} final={final_exists} metadata={metadata} late_quarantine={}",
            after.final_quarantined.len()
        ),
        measurement: json!({
            "protected_seen": protected_seen, "active_touched": active_touched,
            "final_exists": final_exists, "metadata": metadata,
            "late_quarantine": after.final_quarantined, "late_temp_removed": after.temp_removed
        }),
    }
}

fn check_metadata_resolves(root: &Path) -> Check {
    let mut unresolved = Vec::new();
    let mut mismatches = Vec::new();
    for dir in ["t1", "t5"] {
        let store = Store::new(root.join(dir));
        let report = reconcile(&store, Duration::from_secs(5));
        unresolved.extend(report.metadata_unresolved);
        mismatches.extend(report.hash_mismatches);
    }
    let passed = unresolved.is_empty() && mismatches.is_empty();
    Check {
        id: "T6_METADATA_RESOLVES",
        name: "mọi metadata trỏ tới file final tồn tại và hash khớp",
        passed,
        detail: format!("unresolved={} hash_mismatches={}", unresolved.len(), mismatches.len()),
        measurement: json!({"unresolved": unresolved, "hash_mismatches": mismatches}),
    }
}

fn check_orphan_ledger(root: &Path) -> Check {
    let mut resolved = 0i64;
    for dir in ["t2", "t3", "t4"] {
        let store = Store::new(root.join(dir));
        let count: i64 = store
            .connection()
            .query_row(
                "SELECT COUNT(*) FROM artifact_orphans WHERE resolved_at IS NOT NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        resolved += count;
    }
    let passed = resolved >= 3;
    Check {
        id: "T7_ORPHAN_LEDGER",
        name: "orphan có first_seen/resolved_at để audit",
        passed,
        detail: format!("resolved_orphan_rows={resolved}"),
        measurement: json!({"resolved_orphan_rows": resolved}),
    }
}
