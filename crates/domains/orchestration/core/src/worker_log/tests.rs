use tempfile::tempdir;

use super::*;
use crate::store::new_orch_run_id;

fn open_store() -> (OrchStore, tempfile::TempDir) {
    let dir = tempdir().unwrap();
    let store = OrchStore::open_file(&dir.path().join("scheduler.sqlite")).unwrap();
    (store, dir)
}

fn seed_worker(store: &OrchStore, worker_id: &OrchDispatchId) {
    use windagent_orchestration_api::{
        OrchDispatch, OrchDispatchState, OrchIsolation, OrchWorker, OrchWorkerState,
    };
    let run_id = new_orch_run_id();
    let task_id = windagent_types::OrchTaskId::from("task_1");
    store
        .with_conn(|conn| {
            conn.execute(
                "INSERT INTO orch_runs (id, objective, coordinator_session_id, created_ms, updated_ms) \
                 VALUES (?1, 'obj', 'sess', 1, 1)",
                params![run_id.as_str()],
            )?;
            conn.execute(
                "INSERT INTO orch_tasks (id, run_id, title, spec, deps_json, state, created_ms, updated_ms) \
                 VALUES ('task_1', ?1, 'Task', 'spec', '[]', 'dispatched', 1, 1)",
                params![run_id.as_str()],
            )?;
            Ok(())
        })
        .unwrap();
    let dispatch = OrchDispatch {
        id: worker_id.clone(),
        run_id,
        task_id,
        retry_of: None,
        state: OrchDispatchState::Dispatched,
        worker: OrchWorker {
            agent: "internal".to_string(),
            model_ref: None,
            effort: None,
            kind: None,
            isolation: OrchIsolation::Shared,
            worktree_id: None,
            session_id: None,
            state: OrchWorkerState::Ready,
            last_error: None,
        },
        depth: SafeU64::new(0),
        outcome: None,
        summary: None,
        files_modified: Vec::new(),
        changeset_id: None,
        created_ms: SafeU64::new(1),
        updated_ms: SafeU64::new(1),
    };
    store.insert_orch_dispatch(&dispatch).unwrap();
}

fn at(ms: u64) -> SafeU64 {
    SafeU64::new(ms)
}

#[test]
fn pages_walk_from_newest_to_oldest_without_gaps_or_repeats() {
    let (store, _dir) = open_store();
    let worker = OrchDispatchId::from("disp_1");
    seed_worker(&store, &worker);
    for index in 0..7 {
        append_worker_log(&store, &worker, &format!("dòng {index}"), at(100 + index)).unwrap();
    }
    let first = list_worker_log(&store, &worker, None, Some(3)).unwrap();
    assert_eq!(
        first
            .items
            .iter()
            .map(|e| e.text.as_str())
            .collect::<Vec<_>>(),
        ["dòng 4", "dòng 5", "dòng 6"],
        "newest page is oldest-first inside the page"
    );
    let second = list_worker_log(&store, &worker, first.next_cursor.as_deref(), Some(3)).unwrap();
    assert_eq!(
        second
            .items
            .iter()
            .map(|e| e.text.as_str())
            .collect::<Vec<_>>(),
        ["dòng 1", "dòng 2", "dòng 3"]
    );
    let third = list_worker_log(&store, &worker, second.next_cursor.as_deref(), Some(3)).unwrap();
    assert_eq!(
        third
            .items
            .iter()
            .map(|e| e.text.as_str())
            .collect::<Vec<_>>(),
        ["dòng 0"]
    );
    assert_eq!(third.next_cursor, None);
}

#[test]
fn lines_added_while_paging_do_not_shift_or_repeat_a_page() {
    let (store, _dir) = open_store();
    let worker = OrchDispatchId::from("disp_1");
    seed_worker(&store, &worker);
    for index in 0..5 {
        append_worker_log(&store, &worker, &format!("cũ {index}"), at(10 + index)).unwrap();
    }
    let first = list_worker_log(&store, &worker, None, Some(3)).unwrap();
    assert_eq!(first.items.len(), 3);
    let cursor = first.next_cursor.clone().expect("older lines exist");
    // New lines arrive between page loads.
    for index in 0..4 {
        append_worker_log(&store, &worker, &format!("mới {index}"), at(50 + index)).unwrap();
    }
    let second = list_worker_log(&store, &worker, Some(&cursor), Some(3)).unwrap();
    assert_eq!(
        second
            .items
            .iter()
            .map(|e| e.text.as_str())
            .collect::<Vec<_>>(),
        ["cũ 0", "cũ 1"]
    );
    assert_eq!(second.next_cursor, None);
    // The newest page is unchanged for a fresh reader.
    let fresh = list_worker_log(&store, &worker, None, Some(2)).unwrap();
    assert_eq!(
        fresh
            .items
            .iter()
            .map(|e| e.text.as_str())
            .collect::<Vec<_>>(),
        ["mới 2", "mới 3"]
    );
}

#[test]
fn each_worker_keeps_the_newest_lines_up_to_the_cap() {
    let (store, _dir) = open_store();
    let worker = OrchDispatchId::from("disp_1");
    seed_worker(&store, &worker);
    for index in 0..(MAX_LINES_PER_WORKER + 5) {
        append_worker_log(
            &store,
            &worker,
            &format!("dòng {index}"),
            at(index as u64 + 1),
        )
        .unwrap();
    }
    let count: i64 = store
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM orch_worker_logs WHERE worker_id=?1",
                params![worker.as_str()],
                |row| row.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(count, MAX_LINES_PER_WORKER as i64);
    let newest = list_worker_log(&store, &worker, None, Some(1)).unwrap();
    assert_eq!(
        newest.items[0].text,
        format!("dòng {}", MAX_LINES_PER_WORKER + 4)
    );
    let mut cursor = None;
    let mut seen = 0usize;
    loop {
        let page = list_worker_log(&store, &worker, cursor.as_deref(), Some(200)).unwrap();
        seen += page.items.len();
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(seen, MAX_LINES_PER_WORKER);
}

#[test]
fn a_new_line_is_cleaned_and_bad_input_is_refused() {
    let (store, _dir) = open_store();
    let worker = OrchDispatchId::from("disp_1");
    seed_worker(&store, &worker);
    let entry = append_worker_log(&store, &worker, "  Nhận   việc\n", at(7)).unwrap();
    assert_eq!(entry.text, "Nhận việc", "one trimmed line");
    assert!(matches!(
        append_worker_log(&store, &OrchDispatchId::from("disp_missing"), "x", at(1)),
        Err(LifecycleError { .. })
    ));
    assert!(list_worker_log(&store, &worker, Some("abc"), None).is_err());
    assert!(list_worker_log(&store, &OrchDispatchId::from("disp_missing"), None, None).is_err());
}
