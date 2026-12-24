use tempfile::TempDir;
use tempfile::tempdir;
use windagent_orchestration_api::{
    OrchDispatch, OrchDispatchState, OrchIsolation, OrchTask, OrchTaskState, OrchWorker,
    OrchWorkerState,
};

use super::*;
use crate::store::{
    insert_orch_dispatch_row, insert_orch_task_row, new_orch_dispatch_id, new_orch_run_id,
    new_orch_task_id,
};

fn open_store() -> (OrchStore, TempDir) {
    let dir = tempdir().unwrap();
    let store = OrchStore::open_file(&dir.path().join("scheduler.sqlite")).unwrap();
    (store, dir)
}

fn seed_dispatch(store: &OrchStore) -> (OrchRunId, OrchDispatchId) {
    let run_id = new_orch_run_id();
    let task_id = new_orch_task_id();
    let dispatch_id = new_orch_dispatch_id();
    store
        .with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute(
                "INSERT INTO orch_runs (id, objective, coordinator_session_id, created_ms, updated_ms) \
                 VALUES (?1, 'token test', 'sess', 1, 1)",
                params![run_id.as_str()],
            )?;
            let task = OrchTask {
                id: task_id.clone(),
                run_id: run_id.clone(),
                kind: Default::default(),
                parent_id: None,
                title: "t".to_string(),
                spec: "s".to_string(),
                deps: Vec::new(),
                state: OrchTaskState::Dispatched,
                result: None,
                note: None,
                attempt: SafeU64::new(0),
                created_ms: SafeU64::new(1),
                updated_ms: SafeU64::new(1),
            };
            insert_orch_task_row(&tx, &task)?;
            let dispatch = OrchDispatch {
                id: dispatch_id.clone(),
                run_id: run_id.clone(),
                task_id: task_id.clone(),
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
                depth: SafeU64::new(1),
                outcome: None,
                summary: None,
                files_modified: Vec::new(),
                changeset_id: None,
                created_ms: SafeU64::new(1),
                updated_ms: SafeU64::new(1),
            };
            insert_orch_dispatch_row(&tx, &dispatch)?;
            tx.commit()?;
            Ok(())
        })
        .unwrap();
    (run_id, dispatch_id)
}

#[test]
fn token_format_hash_and_debug_redaction() {
    let token = WorkerToken::generate().unwrap();
    let raw = token.expose().to_string();
    assert!(raw.starts_with("wao_"), "{raw}");
    assert_eq!(raw.len(), 4 + 64);
    assert!(
        raw[4..]
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    );
    assert_eq!(hash_token(&raw).len(), 64);
    assert!(!format!("{token:?}").contains(&raw));
    assert_eq!(format!("{token:?}"), "WorkerToken(***)");
    // Two generated tokens differ (CSPRNG).
    let other = WorkerToken::generate().unwrap();
    assert_ne!(other.expose(), raw);
}

#[test]
fn issue_stores_only_hash_and_revoke_keeps_hash_with_revoked_ms() {
    let (store, _dir) = open_store();
    let (run_id, dispatch_id) = seed_dispatch(&store);
    let now = SafeU64::new(1_000);
    let raw = store
        .with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let token = issue_tx(&tx, &run_id, &dispatch_id, now).unwrap();
            tx.commit()?;
            Ok(token.expose().to_string())
        })
        .unwrap();
    let hash = hash_token(&raw);
    assert_ne!(hash, raw);
    let row = store
        .with_conn(|conn| fetch_worker_token_row(conn, &dispatch_id))
        .unwrap()
        .expect("token row");
    assert_eq!(row.token_hash.as_deref(), Some(hash.as_str()));
    assert_eq!(row.revoked_ms, None);
    assert_eq!(
        store
            .with_conn(|conn| find_worker_token_by_hash(conn, &hash))
            .unwrap(),
        Some(WorkerTokenMatch {
            dispatch_id: dispatch_id.clone(),
            revoked: false,
        })
    );
    // Raw token is never stored in the database files (main + WAL).
    for name in ["scheduler.sqlite", "scheduler.sqlite-wal"] {
        let path = _dir.path().join(name);
        if let Ok(bytes) = std::fs::read(&path) {
            let text = String::from_utf8_lossy(&bytes);
            assert!(!text.contains(&raw), "raw token leaked into {name}");
        }
    }

    store
        .with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            revoke_tx(&tx, &dispatch_id, SafeU64::new(2_000)).unwrap();
            tx.commit()?;
            Ok(())
        })
        .unwrap();
    let row = store
        .with_conn(|conn| fetch_worker_token_row(conn, &dispatch_id))
        .unwrap()
        .unwrap();
    // Revoke stamps revoked_ms and keeps the hash so the bridge can
    // recognize a revoked token for matching-receipt replay.
    assert_eq!(row.token_hash.as_deref(), Some(hash.as_str()));
    assert_eq!(row.revoked_ms, Some(2_000));
    assert_eq!(
        store
            .with_conn(|conn| find_worker_token_by_hash(conn, &hash))
            .unwrap(),
        Some(WorkerTokenMatch {
            dispatch_id: dispatch_id.clone(),
            revoked: true,
        })
    );
    // Re-issuing rotates the token and clears revoked_ms; the old hash no
    // longer matches anything.
    let rotated = store
        .with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let token = issue_tx(&tx, &run_id, &dispatch_id, SafeU64::new(3_000)).unwrap();
            tx.commit()?;
            Ok(token.expose().to_string())
        })
        .unwrap();
    assert_ne!(rotated, raw);
    let rotated_hash = hash_token(&rotated);
    let row = store
        .with_conn(|conn| fetch_worker_token_row(conn, &dispatch_id))
        .unwrap()
        .unwrap();
    assert_eq!(row.token_hash.as_deref(), Some(rotated_hash.as_str()));
    assert_eq!(row.revoked_ms, None);
    assert_eq!(
        store
            .with_conn(|conn| find_worker_token_by_hash(conn, &hash))
            .unwrap(),
        None
    );
    assert_eq!(
        store
            .with_conn(|conn| find_worker_token_by_hash(conn, &rotated_hash))
            .unwrap(),
        Some(WorkerTokenMatch {
            dispatch_id: dispatch_id.clone(),
            revoked: false,
        })
    );
}

#[test]
fn in_memory_map_returns_and_removes_raw_tokens() {
    let tokens = OrchTokens::new();
    let dispatch_id = OrchDispatchId::from("disp_mem");
    tokens.store(
        dispatch_id.clone(),
        WorkerToken::from_raw("wao_abc".to_string()),
    );
    assert_eq!(tokens.raw(&dispatch_id).as_deref(), Some("wao_abc"));
    tokens.remove(&dispatch_id);
    assert_eq!(tokens.raw(&dispatch_id), None);
}
