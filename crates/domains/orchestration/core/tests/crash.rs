//! A process killed in the middle of a `work.db` transaction leaves nothing of
//! that transaction behind, and the next process can write at once.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windagent_db::Db;
use windagent_orchestration::store::{
    OrchStore, insert_orch_task_row, new_orch_task_id, set_orch_task_state,
};
use windagent_orchestration_api::{OrchRun, OrchTask, OrchTaskKind, OrchTaskState};
use windagent_types::{OrchRunId, OrchTaskId, SafeU64, SessionId};

const DIR: &str = "WINDAGENT_CRASH_TEST_DIR";
const RUN: &str = "run_crash";
const TASK: &str = "task_before";

fn open(dir: &Path) -> (Arc<Db>, OrchStore) {
    let db = Arc::new(Db::open(dir.join("work.db")).unwrap());
    let store = OrchStore::open(Arc::clone(&db)).unwrap();
    (db, store)
}

fn task(id: OrchTaskId) -> OrchTask {
    OrchTask {
        id,
        run_id: OrchRunId::from(RUN),
        parent_id: None,
        kind: OrchTaskKind::default(),
        attempt: SafeU64::new(1),
        title: "task".to_string(),
        spec: "x".repeat(4_096),
        state: OrchTaskState::Ready,
        deps: Vec::new(),
        result: None,
        note: None,
        created_ms: SafeU64::new(1),
        updated_ms: SafeU64::new(1),
    }
}

/// Runs only as the child: commits a run and a task, then stops for good with
/// a large transaction still open.
#[test]
#[ignore = "started by a_process_killed_mid_transaction_leaves_no_half_change"]
fn child_stops_inside_a_transaction() {
    let Some(dir) = std::env::var_os(DIR).map(PathBuf::from) else {
        return;
    };
    let (db, store) = open(&dir);
    store
        .insert_orch_run(&OrchRun {
            id: OrchRunId::from(RUN),
            objective: "crash".to_string(),
            coordinator_session_id: SessionId::from("session"),
            created_ms: SafeU64::new(1),
            updated_ms: SafeU64::new(1),
        })
        .unwrap();
    store
        .insert_orch_task(&task(OrchTaskId::from(TASK)))
        .unwrap();

    let _ = db.immediate(|tx| -> Result<(), windagent_db::DbError> {
        // A tiny page cache makes SQLite write the open transaction to disk.
        tx.execute_batch("PRAGMA cache_size=1;")?;
        set_orch_task_state(
            tx,
            &OrchTaskId::from(TASK),
            OrchTaskState::Completed,
            Some("half"),
            2,
        )
        .unwrap();
        for _ in 0..500 {
            insert_orch_task_row(tx, &task(new_orch_task_id())).unwrap();
        }
        std::fs::write(dir.join("ready"), b"ready").unwrap();
        std::thread::sleep(Duration::from_secs(60));
        Ok(())
    });
}

#[test]
fn a_process_killed_mid_transaction_leaves_no_half_change() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_stops_inside_a_transaction", "--ignored"])
        .env(DIR, dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !dir.path().join("ready").exists() {
        if let Some(status) = child.try_wait().unwrap() {
            panic!("the child ended before it was killed: {status}");
        }
        assert!(Instant::now() < deadline, "the child was not ready in time");
        std::thread::sleep(Duration::from_millis(10));
    }
    let wal = std::fs::metadata(dir.path().join("work.db-wal")).unwrap();
    assert!(
        wal.len() > 1_000_000,
        "the open transaction must have reached the disk: {} bytes",
        wal.len()
    );
    child.kill().unwrap();
    child.wait().unwrap();

    let (db, store) = open(dir.path());
    let tasks = store.list_orch_tasks(&OrchRunId::from(RUN), None).unwrap();
    assert_eq!(tasks, vec![task(OrchTaskId::from(TASK))]);
    let check: String = db
        .read(|conn| Ok(conn.query_row("PRAGMA integrity_check", [], |row| row.get(0))?))
        .unwrap();
    assert_eq!(check, "ok");
    store.insert_orch_task(&task(new_orch_task_id())).unwrap();
}
