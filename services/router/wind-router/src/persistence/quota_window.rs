//! Durable quota windows (Phase 5 §6.4) — the mirror of the pool's window book.
//!
//! The pool owns the *decision* (is this group out of window?) in memory; this
//! table is what makes the answer survive a restart and what an operator reads
//! and writes by hand. The split is deliberate:
//!
//! ```text
//! configuration  window_seconds, token_ceiling, resets_at_utc  (WIND_ROUTER_CONFIG)
//! observation    used_tokens, used_usd                          (this table)
//! ```
//!
//! A boot loads the configuration and *overlays* these rows, so a restart resumes
//! the window the router was actually in rather than handing every group a fresh
//! ceiling. The columns therefore follow the same honesty as the rest of the
//! schema: the table is created by the `IF NOT EXISTS` batch in
//! [`super::schema::SCHEMA`] on every open, which is the whole migration for a
//! file created by an earlier build.
//!
//! The table is keyed by `group_id` and carries no reference to a request, an
//! attempt or a secret, so it cannot leak one.

use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension};
use wind_model::domain::Timestamp;

use crate::persistence::schema::QUOTA_WINDOW_SCHEMA;
use crate::persistence::StoreError;
use crate::pool::QuotaWindow;

const WINDOW_COLUMNS: &str =
    "group_id, window_seconds, token_ceiling, resets_at_utc, used_tokens, used_usd";

/// Read/write handle on `router_quota_windows`. `rusqlite::Connection` is `Send`
/// but not `Sync`, and the pool shares one store across every dispatch task, so
/// the connection is behind a mutex exactly like [`super::RequestStore`]'s.
#[derive(Debug)]
pub struct QuotaWindowStore {
    conn: Mutex<Connection>,
}

impl QuotaWindowStore {
    /// Open (or create) the table. `path` is the router's own store file — a
    /// *second connection* to it, not a second file.
    ///
    /// Same file so the table is part of the one durable contract a backup or a
    /// `router.db` copy carries, and so an existing file picks it up through the
    /// `IF NOT EXISTS` batch. A separate connection because the write happens on
    /// the dispatch path and must not queue behind the request store's own mutex
    /// — the prune sweep holds that one for the length of a batch (Phase 4 H2).
    /// Unlike the budget journal this is a single small `UPSERT`, not a write
    /// transaction held across async work, so WAL's file-level locking plus a 5s
    /// busy timeout is the whole story.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        Self::from_connection(Connection::open(path)?)
    }

    /// In-memory store for tests and for a service that was told not to persist
    /// usage. Same statements, no file.
    pub fn open_in_memory() -> Result<Self, StoreError> {
        Self::from_connection(Connection::open_in_memory()?)
    }

    fn from_connection(conn: Connection) -> Result<Self, StoreError> {
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;\n\
             PRAGMA synchronous = NORMAL;",
        )?;
        conn.execute_batch(QUOTA_WINDOW_SCHEMA)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Every stored window, ordered by group.
    pub fn load_all(&self) -> Result<Vec<QuotaWindow>, StoreError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(&format!(
            "SELECT {WINDOW_COLUMNS} FROM router_quota_windows ORDER BY group_id"
        ))?;
        let rows = stmt.query_map([], map_window)?;
        let mut windows = Vec::new();
        for row in rows {
            windows.push(row?);
        }
        Ok(windows)
    }

    pub fn load(&self, group_id: &str) -> Result<Option<QuotaWindow>, StoreError> {
        self.lock()
            .query_row(
                &format!("SELECT {WINDOW_COLUMNS} FROM router_quota_windows WHERE group_id = ?1"),
                params![group_id],
                map_window,
            )
            .optional()
            .map_err(StoreError::from)
    }

    /// Insert or replace one window, usage included. This is the single write
    /// the pool makes per observed dispatch and the single write an operator
    /// endpoint makes per edit, so it is a plain UPSERT with no transaction:
    /// there is nothing to batch it with.
    ///
    /// ponytail: one `INSERT ... ON CONFLICT DO UPDATE` per dispatch, on the
    /// dispatch path. That is the same shape as the attempt/event writes the
    /// request already does, so it adds no new lock ordering; if a profile ever
    /// shows this write, batch it into the request's own transaction (which
    /// means moving the store onto the request store's connection) rather than
    /// adding a queue.
    pub fn upsert(&self, window: &QuotaWindow) -> Result<(), StoreError> {
        self.lock().execute(
            "INSERT INTO router_quota_windows \
                 (group_id, window_seconds, token_ceiling, resets_at_utc, used_tokens, used_usd) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
             ON CONFLICT(group_id) DO UPDATE SET \
                 window_seconds = excluded.window_seconds, \
                 token_ceiling  = excluded.token_ceiling, \
                 resets_at_utc  = excluded.resets_at_utc, \
                 used_tokens    = excluded.used_tokens, \
                 used_usd       = excluded.used_usd",
            params![
                window.group_id,
                window.window_seconds as i64,
                window.token_ceiling as i64,
                window.resets_at_utc.to_rfc3339_utc(),
                window.used_tokens as i64,
                window.used_usd,
            ],
        )?;
        Ok(())
    }
}

fn map_window(row: &rusqlite::Row<'_>) -> rusqlite::Result<QuotaWindow> {
    let group_id: String = row.get(0)?;
    let resets_raw: String = row.get(3)?;
    let resets_at_utc = Timestamp::parse(&resets_raw).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            3,
            rusqlite::types::Type::Text,
            Box::new(StoreError::InvalidTimestamp(format!(
                "router_quota_windows[{group_id}].resets_at_utc = {resets_raw:?}: {error}"
            ))),
        )
    })?;
    Ok(QuotaWindow {
        group_id,
        window_seconds: row.get::<_, i64>(1)?.max(0) as u64,
        token_ceiling: row.get::<_, i64>(2)?.max(0) as u64,
        resets_at_utc,
        used_tokens: row.get::<_, i64>(4)?.max(0) as u64,
        used_usd: row.get::<_, f64>(5)?.max(0.0),
    })
}
