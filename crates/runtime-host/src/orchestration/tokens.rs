//! Per-dispatch worker tokens for the `windagent-orch` MCP bridge
//! (DOC-AUTO-005 · DES-ORCH-014, TASK-ORCH-012).
//!
//! Each dispatch gets one random bearer token (`wao_` + 64 hex chars). Only
//! `sha256(token)` is stored in `orch_worker_tokens`; the raw token lives in
//! memory (`HostState.orchestration_tokens`, zeroized on drop) while the
//! worker is active. Tokens are revoked in the same transaction as every
//! transition that stops or ends a worker: `revoked_ms` is stamped while the
//! hash is kept, so the bridge can still recognize the revoked token and
//! allow only an idempotent replay of an existing matching receipt (a worker
//! resending `done` after a lost HTTP response gets its old result back);
//! every other request with a revoked token is rejected.

use std::collections::HashMap;
use std::fmt;
use std::fmt::Write as _;
use std::sync::Mutex;

use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use windagent_protocol::v3::{OrchDispatchId, OrchRunId, SafeU64};
use zeroize::Zeroizing;

use super::lifecycle::LifecycleError;
use super::store::to_i64;
use crate::scheduler::store::{SchedulerStore, StoreResult};

/// Raw worker token. `Debug` never prints the value and the buffer is
/// zeroized on drop through [`Zeroizing`].
pub struct WorkerToken(Zeroizing<String>);

impl WorkerToken {
    #[must_use]
    pub fn from_raw(raw: String) -> Self {
        Self(Zeroizing::new(raw))
    }

    /// Generates `wao_` + 32 CSPRNG bytes as lowercase hex (256 bits).
    pub(crate) fn generate() -> Result<Self, LifecycleError> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|error| LifecycleError {
            code: Box::new(windagent_protocol::v3::ErrorCode::Internal),
            message: format!("worker token generation failed: {error}"),
        })?;
        let mut raw = String::with_capacity(4 + 64);
        raw.push_str("wao_");
        for byte in bytes {
            let _ = write!(raw, "{byte:02x}");
        }
        Ok(Self(Zeroizing::new(raw)))
    }

    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for WorkerToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("WorkerToken(***)")
    }
}

/// `sha256(token)` as lowercase hex (the only token form persisted).
#[must_use]
pub fn hash_token(raw: &str) -> String {
    let digest = Sha256::digest(raw.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Issues (or rotates) the token row for `dispatch_id` inside `tx`: the raw
/// token is returned to the caller, only its hash is written to SQLite.
pub(crate) fn issue_tx(
    tx: &Connection,
    run_id: &OrchRunId,
    dispatch_id: &OrchDispatchId,
    now_ms: SafeU64,
) -> Result<WorkerToken, LifecycleError> {
    let token = WorkerToken::generate()?;
    let hash = hash_token(token.expose());
    tx.execute(
        "INSERT INTO orch_worker_tokens (dispatch_id, run_id, token_hash, issued_ms, revoked_ms) \
         VALUES (?1, ?2, ?3, ?4, NULL) \
         ON CONFLICT(dispatch_id) DO UPDATE SET \
           run_id=excluded.run_id, token_hash=excluded.token_hash, \
           issued_ms=excluded.issued_ms, revoked_ms=NULL",
        params![dispatch_id.as_str(), run_id.as_str(), hash, to_i64(now_ms),],
    )?;
    Ok(token)
}

/// Revokes the token of `dispatch_id` inside `tx` by stamping `revoked_ms`
/// while keeping `token_hash` (needed to recognize the revoked token for
/// receipt replay). Idempotent; a dispatch without a token row is a no-op.
pub(crate) fn revoke_tx(
    tx: &Connection,
    dispatch_id: &OrchDispatchId,
    now_ms: SafeU64,
) -> Result<(), LifecycleError> {
    tx.execute(
        "UPDATE orch_worker_tokens SET revoked_ms=?2 \
         WHERE dispatch_id=?1 AND revoked_ms IS NULL",
        params![dispatch_id.as_str(), to_i64(now_ms)],
    )?;
    Ok(())
}

/// Token row metadata needed by `ensure_worker_token` to validate a cached
/// in-memory raw token before reusing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WorkerTokenRow {
    pub token_hash: Option<String>,
    pub revoked_ms: Option<i64>,
}

pub(crate) fn fetch_worker_token_row(
    conn: &Connection,
    dispatch_id: &OrchDispatchId,
) -> StoreResult<Option<WorkerTokenRow>> {
    Ok(conn
        .query_row(
            "SELECT token_hash, revoked_ms FROM orch_worker_tokens WHERE dispatch_id=?1",
            params![dispatch_id.as_str()],
            |row| {
                Ok(WorkerTokenRow {
                    token_hash: row.get(0)?,
                    revoked_ms: row.get(1)?,
                })
            },
        )
        .optional()?)
}

/// Result of matching a presented token hash, active or revoked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WorkerTokenMatch {
    pub dispatch_id: OrchDispatchId,
    pub revoked: bool,
}

/// Finds the dispatch whose token hash is `hash`, whether the token is still
/// active or already revoked (`revoked_ms` set). Unknown hashes return `None`.
pub(crate) fn find_worker_token_by_hash(
    conn: &Connection,
    hash: &str,
) -> StoreResult<Option<WorkerTokenMatch>> {
    let found: Option<(String, Option<i64>)> = conn
        .query_row(
            "SELECT dispatch_id, revoked_ms FROM orch_worker_tokens WHERE token_hash=?1",
            params![hash],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    Ok(found.map(|(dispatch_id, revoked_ms)| WorkerTokenMatch {
        dispatch_id: OrchDispatchId::from(dispatch_id),
        revoked: revoked_ms.is_some(),
    }))
}

/// Best-effort revoke from the bridge when a token resolves to an inactive
/// dispatch (abnormal state where the token was not revoked with the
/// transition).
pub(crate) fn revoke_in_store(
    store: &SchedulerStore,
    dispatch_id: &OrchDispatchId,
    now_ms: SafeU64,
) -> StoreResult<()> {
    store.with_conn(|conn| {
        conn.execute(
            "UPDATE orch_worker_tokens SET revoked_ms=?2 \
             WHERE dispatch_id=?1 AND revoked_ms IS NULL",
            params![dispatch_id.as_str(), to_i64(now_ms)],
        )?;
        Ok(())
    })
}

/// In-memory raw tokens keyed by dispatch id (`HostState.orchestration_tokens`).
/// Entries are zeroized when removed/replaced/dropped.
#[derive(Default)]
pub struct OrchTokens {
    inner: Mutex<HashMap<OrchDispatchId, WorkerToken>>,
}

impl OrchTokens {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn store(&self, dispatch_id: OrchDispatchId, token: WorkerToken) {
        let mut guard = match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.insert(dispatch_id, token);
    }

    /// Raw token for `dispatch_id`, if it is still cached in memory.
    #[must_use]
    pub fn raw(&self, dispatch_id: &OrchDispatchId) -> Option<String> {
        let guard = match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard
            .get(dispatch_id)
            .map(|token| token.expose().to_string())
    }

    pub fn remove(&self, dispatch_id: &OrchDispatchId) {
        let mut guard = match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.remove(dispatch_id);
    }

    pub fn clear(&self) {
        let mut guard = match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.clear();
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;
    use tempfile::tempdir;
    use windagent_protocol::v3::{
        OrchDispatch, OrchDispatchState, OrchIsolation, OrchTask, OrchTaskState, OrchWorker,
        OrchWorkerState,
    };

    use super::*;
    use crate::orchestration::store::{
        insert_orch_dispatch_row, insert_orch_task_row, new_orch_dispatch_id, new_orch_run_id,
        new_orch_task_id,
    };

    fn open_store() -> (SchedulerStore, TempDir) {
        let dir = tempdir().unwrap();
        let store = SchedulerStore::open(&dir.path().join("scheduler.sqlite")).unwrap();
        (store, dir)
    }

    fn seed_dispatch(store: &SchedulerStore) -> (OrchRunId, OrchDispatchId) {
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
}
