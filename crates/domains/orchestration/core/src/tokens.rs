//! Per-dispatch worker tokens for the `windagent-orch` MCP bridge
//! (DOC-AUTO-005 · DES-ORCH-014, TASK-ORCH-012).
//!
//! Each dispatch gets one random bearer token (`wao_` + 64 hex chars). Only
//! `sha256(token)` is stored in `orch_worker_tokens`; the raw token lives in
//! memory (`Orchestrator.orchestration_tokens`, zeroized on drop) while the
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
use windagent_types::{OrchDispatchId, OrchRunId, SafeU64};
use zeroize::Zeroizing;

use crate::error::LifecycleError;
use crate::store::to_i64;
use crate::{OrchStore, StoreResult};

/// Raw worker token. `Debug` never prints the value and the buffer is
/// zeroized on drop through [`Zeroizing`].
pub struct WorkerToken(Zeroizing<String>);

impl WorkerToken {
    #[must_use]
    pub fn from_raw(raw: String) -> Self {
        Self(Zeroizing::new(raw))
    }

    /// Generates `wao_` + 32 CSPRNG bytes as lowercase hex (256 bits).
    pub fn generate() -> Result<Self, LifecycleError> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|error| LifecycleError {
            code: Box::new(windagent_types::ErrorCode::Internal),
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
pub fn issue_tx(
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
pub fn revoke_tx(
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
pub struct WorkerTokenRow {
    pub token_hash: Option<String>,
    pub revoked_ms: Option<i64>,
}

pub fn fetch_worker_token_row(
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
pub struct WorkerTokenMatch {
    pub dispatch_id: OrchDispatchId,
    pub revoked: bool,
}

/// Finds the dispatch whose token hash is `hash`, whether the token is still
/// active or already revoked (`revoked_ms` set). Unknown hashes return `None`.
pub fn find_worker_token_by_hash(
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
pub fn revoke_in_store(
    store: &OrchStore,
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

/// In-memory raw tokens keyed by dispatch id (`Orchestrator.orchestration_tokens`).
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
mod tests;
