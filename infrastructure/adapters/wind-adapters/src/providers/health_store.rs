//! SQLite-backed [`ProviderHealthStore`]: one local database shared by every
//! Wind process/worker that opens the same path.
//!
//! The P35 health tracker keeps provider cooldowns in memory; a multi-worker
//! benchmark (or a second Wind process) would then hammer a rate-limited
//! account until its own copy of the state says otherwise. This store persists
//! the same [`HealthRecord`] wall-clock timestamps in SQLite and performs each
//! read-modify-write inside an immediate transaction, so the half-open probe
//! slot is contended correctly across processes too.
//!
//! No credential is stored: the row key is the non-secret
//! `provider|credential:<ref name>` identity produced by
//! [`wind_model::routing::provider_health_key`].

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;
use wind_model::routing::{HealthRecord, HealthState, ProviderHealthStore};

/// Store-level failure (open/schema). Health updates are best-effort: a
/// transient SQLite error must never block a model request, so the store
/// tolerates lock contention with a busy timeout and degrades to "no record"
/// rather than failing the dispatch loop.
#[derive(Debug, thiserror::Error)]
pub enum HealthStoreError {
    #[error("provider health store: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("provider health store io: {0}")]
    Io(#[from] std::io::Error),
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS provider_health (
    scope_key TEXT PRIMARY KEY,
    state TEXT NOT NULL,
    consecutive_failures INTEGER NOT NULL,
    window_started_ms INTEGER,
    last_failure_at_ms INTEGER,
    cooldown_until_ms INTEGER,
    probes_in_flight INTEGER NOT NULL,
    rate_limit_streak INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
"#;

/// SQLite-backed shared health store.
pub struct SqliteProviderHealthStore {
    connection: Mutex<Connection>,
}

impl std::fmt::Debug for SqliteProviderHealthStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SqliteProviderHealthStore")
            .finish_non_exhaustive()
    }
}

impl SqliteProviderHealthStore {
    /// Open (or create) the shared store at `path`. WAL mode plus a busy
    /// timeout keeps concurrent workers from failing on lock contention.
    pub fn open(path: &Path) -> Result<Self, HealthStoreError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let connection = Connection::open(path)?;
        connection.busy_timeout(Duration::from_millis(5_000))?;
        // WAL is a persistent database property; a failure here (for example
        // on a filesystem without shared-memory support) is not fatal.
        let _ = connection.pragma_update(None, "journal_mode", "WAL");
        connection.pragma_update(None, "synchronous", "NORMAL")?;
        connection.execute_batch(SCHEMA)?;
        Ok(Self {
            connection: Mutex::new(connection),
        })
    }

    /// Open an in-memory store (tests; single process only).
    pub fn open_in_memory() -> Result<Self, HealthStoreError> {
        let connection = Connection::open_in_memory()?;
        connection.execute_batch(SCHEMA)?;
        Ok(Self {
            connection: Mutex::new(connection),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.connection
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

fn decode_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Option<HealthRecord>> {
    let state_text: String = row.get(1)?;
    let state = HealthState::from_str(&state_text).unwrap_or(HealthState::Degraded);
    Ok(Some(HealthRecord {
        state,
        consecutive_failures: row.get::<_, i64>(2)? as u32,
        window_started_ms: row.get::<_, Option<i64>>(3)?.map(|value| value as u64),
        last_failure_at_ms: row.get::<_, Option<i64>>(4)?.map(|value| value as u64),
        cooldown_until_ms: row.get::<_, Option<i64>>(5)?.map(|value| value as u64),
        probes_in_flight: row.get::<_, i64>(6)? as u32,
        rate_limit_streak: row.get::<_, i64>(7)? as u32,
    }))
}

fn load_with(connection: &Connection, key: &str) -> Result<Option<HealthRecord>, rusqlite::Error> {
    connection
        .query_row(
            "SELECT scope_key, state, consecutive_failures, window_started_ms, \
             last_failure_at_ms, cooldown_until_ms, probes_in_flight, rate_limit_streak \
             FROM provider_health WHERE scope_key = ?1",
            params![key],
            decode_row,
        )
        .optional()
        .map(Option::flatten)
}

fn upsert_with(
    connection: &Connection,
    key: &str,
    record: &HealthRecord,
    now_ms: u64,
) -> Result<(), rusqlite::Error> {
    connection.execute(
        "INSERT INTO provider_health (
            scope_key, state, consecutive_failures, window_started_ms,
            last_failure_at_ms, cooldown_until_ms, probes_in_flight,
            rate_limit_streak, updated_at_ms
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(scope_key) DO UPDATE SET
            state = excluded.state,
            consecutive_failures = excluded.consecutive_failures,
            window_started_ms = excluded.window_started_ms,
            last_failure_at_ms = excluded.last_failure_at_ms,
            cooldown_until_ms = excluded.cooldown_until_ms,
            probes_in_flight = excluded.probes_in_flight,
            rate_limit_streak = excluded.rate_limit_streak,
            updated_at_ms = excluded.updated_at_ms",
        params![
            key,
            record.state.as_str(),
            record.consecutive_failures as i64,
            record.window_started_ms.map(|value| value as i64),
            record.last_failure_at_ms.map(|value| value as i64),
            record.cooldown_until_ms.map(|value| value as i64),
            record.probes_in_flight as i64,
            record.rate_limit_streak as i64,
            now_ms as i64,
        ],
    )?;
    Ok(())
}

impl ProviderHealthStore for SqliteProviderHealthStore {
    fn load(&self, key: &str) -> Option<HealthRecord> {
        load_with(&self.lock(), key).ok().flatten()
    }

    fn store(&self, key: &str, record: &HealthRecord) {
        let connection = self.lock();
        let _ = upsert_with(&connection, key, record, wind_model::routing::now_ms());
    }

    fn remove(&self, key: &str) {
        let connection = self.lock();
        let _ = connection.execute(
            "DELETE FROM provider_health WHERE scope_key = ?1",
            params![key],
        );
    }

    fn keys(&self) -> Vec<String> {
        let connection = self.lock();
        let Ok(mut statement) = connection.prepare("SELECT scope_key FROM provider_health") else {
            return Vec::new();
        };
        let Ok(rows) = statement.query_map([], |row| row.get::<_, String>(0)) else {
            return Vec::new();
        };
        rows.filter_map(Result::ok).collect()
    }

    /// `updated_at_ms` is written by every `upsert_with`, so the age of a
    /// cooldown is answerable without re-deriving it from the failure stamps.
    fn updated_at(&self, key: &str) -> Option<u64> {
        self.lock()
            .query_row(
                "SELECT updated_at_ms FROM provider_health WHERE scope_key = ?1",
                params![key],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .ok()
            .flatten()
            .and_then(|value| u64::try_from(value).ok())
    }

    /// Atomic across processes: `BEGIN IMMEDIATE` takes the write lock before
    /// the read, so two workers cannot both observe "probe slot free".
    fn update(
        &self,
        key: &str,
        apply: &mut dyn FnMut(Option<&HealthRecord>) -> Option<HealthRecord>,
    ) -> Option<HealthRecord> {
        let mut connection = self.lock();
        let transaction = match connection.transaction_with_behavior(TransactionBehavior::Immediate)
        {
            Ok(transaction) => transaction,
            Err(error) => {
                tracing::warn!(
                    component = "wind-model",
                    event = "provider.health.store_error",
                    error = %error,
                    "shared health store unavailable; treating the scope as healthy"
                );
                return None;
            }
        };
        let current = load_with(&transaction, key).ok().flatten();
        let next = apply(current.as_ref());
        match &next {
            Some(record) => {
                if let Err(error) =
                    upsert_with(&transaction, key, record, wind_model::routing::now_ms())
                {
                    tracing::warn!(
                        component = "wind-model",
                        event = "provider.health.store_error",
                        error = %error,
                        "failed to persist provider health"
                    );
                    return None;
                }
            }
            None => {
                let _ = transaction.execute(
                    "DELETE FROM provider_health WHERE scope_key = ?1",
                    params![key],
                );
            }
        }
        if transaction.commit().is_err() {
            return None;
        }
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_roundtrip_through_sqlite() {
        let store = SqliteProviderHealthStore::open_in_memory().unwrap();
        let record = HealthRecord {
            state: HealthState::RateLimited,
            consecutive_failures: 0,
            window_started_ms: None,
            last_failure_at_ms: Some(1_000),
            cooldown_until_ms: Some(2_000),
            probes_in_flight: 1,
            rate_limit_streak: 2,
        };
        assert!(store.load("a").is_none());
        store.store("a", &record);
        assert_eq!(store.load("a"), Some(record));
        assert_eq!(store.keys(), vec!["a".to_string()]);
        store.remove("a");
        assert!(store.load("a").is_none());
    }

    #[test]
    fn update_is_atomic_and_deletes_on_none() {
        let store = SqliteProviderHealthStore::open_in_memory().unwrap();
        store.update("a", &mut |_| Some(HealthRecord::healthy()));
        assert_eq!(store.load("a"), Some(HealthRecord::healthy()));
        store.update("a", &mut |_| None);
        assert!(store.load("a").is_none());
    }
}
