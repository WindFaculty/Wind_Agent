use std::collections::HashSet;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::{
    Change, Error, Level, ListQuery, MAX_NOTIFICATIONS, NewNotification, Notification, Page,
    RETENTION_MS, ReadOutcome, Settings, Target,
};

/// Schema version stored in `PRAGMA user_version`.
pub const SCHEMA_VERSION: u32 = 1;
const DEFAULT_LIMIT: u32 = 50;
const MAX_LIMIT: u32 = 200;

const SCHEMA: &str = "
CREATE TABLE notifications (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    notification_id TEXT NOT NULL UNIQUE,
    key TEXT UNIQUE,
    level TEXT NOT NULL,
    title TEXT NOT NULL,
    body TEXT,
    workspace_id TEXT,
    target TEXT,
    created_ms INTEGER NOT NULL,
    read INTEGER NOT NULL,
    resolved INTEGER NOT NULL
);
CREATE INDEX notifications_newest ON notifications(created_ms DESC, notification_id);
";

const BY_ID: &str = "SELECT notification_id, level, title, body, workspace_id, target, created_ms, read, resolved FROM notifications WHERE seq = ?1";

const PAGE: &str = "
SELECT notification_id, level, title, body, workspace_id, target, created_ms, read, resolved
FROM notifications
WHERE (?1 = 0 OR read = 0)
  AND (?2 = 0 OR created_ms < ?3 OR (created_ms = ?3 AND notification_id > ?4))
ORDER BY created_ms DESC, notification_id ASC
LIMIT ?5
";

/// Notifications kept in a SQLite file. Safe to share between threads; each
/// call takes the connection lock.
pub struct NotificationStore {
    conn: Mutex<Connection>,
}

impl NotificationStore {
    /// Opens or creates the database at `path`, creating its schema on first
    /// use.
    ///
    /// Blocks on SQLite; call it from a blocking thread (`spawn_blocking`).
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        let conn = open_connection(path.as_ref())?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Adds `new`, or updates the notification with the same key in place:
    /// its fields and `created_ms` become the new ones, it is unread and
    /// unresolved again, and it keeps its id. Returns `None` when the settings
    /// turn this level off. Drops what is older than [`RETENTION_MS`] and keeps
    /// at most [`MAX_NOTIFICATIONS`].
    ///
    /// Blocks on SQLite; call it from a blocking thread (`spawn_blocking`).
    pub fn add(
        &self,
        new: NewNotification,
        settings: &Settings,
        now_ms: u64,
    ) -> Result<Option<Change>, Error> {
        if !settings.allows(new.level) {
            return Ok(None);
        }
        let created = millis(now_ms);
        let target = new.target.as_ref().map(serde_json::to_string).transpose()?;
        let mut conn = lock(&self.conn);
        let tx = conn.transaction()?;
        let existing: Option<String> = tx
            .query_row(
                "SELECT notification_id FROM notifications WHERE key = ?1",
                params![new.key],
                |row| row.get(0),
            )
            .optional()?;
        let change = match existing {
            Some(notification_id) => {
                tx.execute(
                    "UPDATE notifications
                     SET level = ?1, title = ?2, body = ?3, workspace_id = ?4, target = ?5,
                         created_ms = ?6, read = 0, resolved = 0
                     WHERE notification_id = ?7",
                    params![
                        new.level.as_str(),
                        new.title,
                        new.body,
                        new.workspace_id,
                        target,
                        created,
                        notification_id
                    ],
                )?;
                Change::Updated(Notification {
                    notification_id,
                    level: new.level,
                    title: new.title,
                    body: new.body,
                    workspace_id: new.workspace_id,
                    target: new.target,
                    created_ms: now_ms,
                    read: false,
                    resolved: false,
                })
            }
            None => {
                tx.execute(
                    "INSERT INTO notifications
                         (notification_id, key, level, title, body, workspace_id, target, created_ms, read, resolved)
                     VALUES ('', ?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, 0)",
                    params![
                        new.key,
                        new.level.as_str(),
                        new.title,
                        new.body,
                        new.workspace_id,
                        target,
                        created
                    ],
                )?;
                let seq = tx.last_insert_rowid();
                let notification_id = format!("ntf_{seq:06}");
                tx.execute(
                    "UPDATE notifications SET notification_id = ?1 WHERE seq = ?2",
                    params![notification_id, seq],
                )?;
                Change::Added(Notification {
                    notification_id,
                    level: new.level,
                    title: new.title,
                    body: new.body,
                    workspace_id: new.workspace_id,
                    target: new.target,
                    created_ms: now_ms,
                    read: false,
                    resolved: false,
                })
            }
        };
        prune(&tx, now_ms)?;
        tx.commit()?;
        Ok(Some(change))
    }

    /// Like [`add`](Self::add), but leaves an unresolved notification with the
    /// same key alone and returns `None`: its cause was reported already.
    ///
    /// Blocks on SQLite; call it from a blocking thread (`spawn_blocking`).
    pub fn add_once(
        &self,
        new: NewNotification,
        settings: &Settings,
        now_ms: u64,
    ) -> Result<Option<Change>, Error> {
        let waiting = lock(&self.conn).query_row(
            "SELECT EXISTS (SELECT 1 FROM notifications WHERE key = ?1 AND resolved = 0)",
            params![new.key],
            |row| row.get(0),
        )?;
        if waiting {
            return Ok(None);
        }
        self.add(new, settings, now_ms)
    }

    /// Keys starting with `prefix` whose notification is unresolved.
    ///
    /// Blocks on SQLite; call it from a blocking thread (`spawn_blocking`).
    pub fn unresolved_keys(&self, prefix: &str) -> Result<Vec<String>, Error> {
        let conn = lock(&self.conn);
        let mut statement = conn.prepare(
            "SELECT key FROM notifications
             WHERE resolved = 0 AND substr(key, 1, length(?1)) = ?1",
        )?;
        let keys = statement.query_map(params![prefix], |row| row.get(0))?;
        Ok(keys.collect::<Result<_, _>>()?)
    }

    /// Newest first, by `(created_ms, notification_id)`. The cursor is the
    /// position of the last item of the previous page, so notifications added
    /// later do not shift the pages after it.
    ///
    /// Blocks on SQLite; call it from a blocking thread (`spawn_blocking`).
    pub fn list(&self, query: &ListQuery) -> Result<Page, Error> {
        let limit = limit_of(query.limit)?;
        let (has_cursor, cursor_ms, cursor_id) = match &query.cursor {
            Some(cursor) => {
                let (at_ms, id) = parse_cursor(cursor)?;
                (1_i64, at_ms, id)
            }
            None => (0, 0, String::new()),
        };
        let conn = lock(&self.conn);
        let mut statement = conn.prepare(PAGE)?;
        let rows = statement.query_map(
            params![
                if query.only_unread { 1_i64 } else { 0 },
                has_cursor,
                cursor_ms,
                cursor_id,
                i64::from(limit) + 1
            ],
            read_notification,
        )?;
        let mut items = Vec::new();
        for row in rows {
            items.push(row?);
        }
        let next_cursor = if items.len() > limit as usize {
            items.truncate(limit as usize);
            items
                .last()
                .map(|last| format!("{}|{}", last.created_ms, last.notification_id))
        } else {
            None
        };
        let unread_count = unread_count(&conn)?;
        Ok(Page {
            items,
            next_cursor,
            unread_count,
        })
    }

    /// Number of unread notifications.
    ///
    /// Blocks on SQLite; call it from a blocking thread (`spawn_blocking`).
    pub fn unread_count(&self) -> Result<u32, Error> {
        let conn = lock(&self.conn);
        Ok(unread_count(&conn)?)
    }

    /// Marks the notifications with these ids read; unknown ids and ones
    /// already read are skipped. Returns the ones that changed, in the order
    /// asked.
    ///
    /// Blocks on SQLite; call it from a blocking thread (`spawn_blocking`).
    pub fn mark_read(&self, ids: &[String]) -> Result<ReadOutcome, Error> {
        let mut conn = lock(&self.conn);
        let tx = conn.transaction()?;
        let mut changed = Vec::new();
        let mut seen = HashSet::new();
        for id in ids {
            if !seen.insert(id.as_str()) {
                continue;
            }
            let row: Option<(i64, i64)> = tx
                .query_row(
                    "SELECT seq, read FROM notifications WHERE notification_id = ?1",
                    params![id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            if let Some((seq, read)) = row
                && read == 0
            {
                tx.execute(
                    "UPDATE notifications SET read = 1 WHERE seq = ?1",
                    params![seq],
                )?;
                changed.push(by_seq(&tx, seq)?);
            }
        }
        let unread_count = unread_count(&tx)?;
        tx.commit()?;
        Ok(ReadOutcome {
            changed,
            unread_count,
        })
    }

    /// Marks every unread notification read. Returns them newest first.
    ///
    /// Blocks on SQLite; call it from a blocking thread (`spawn_blocking`).
    pub fn mark_all_read(&self) -> Result<ReadOutcome, Error> {
        let mut conn = lock(&self.conn);
        let tx = conn.transaction()?;
        let mut statement = tx.prepare(
            "SELECT notification_id, level, title, body, workspace_id, target, created_ms, read, resolved
             FROM notifications WHERE read = 0
             ORDER BY created_ms DESC, notification_id ASC",
        )?;
        let rows = statement.query_map([], read_notification)?;
        let mut changed = Vec::new();
        for row in rows {
            changed.push(row?);
        }
        drop(statement);
        tx.execute("UPDATE notifications SET read = 1 WHERE read = 0", [])?;
        for notification in &mut changed {
            notification.read = true;
        }
        let unread_count = unread_count(&tx)?;
        tx.commit()?;
        Ok(ReadOutcome {
            changed,
            unread_count,
        })
    }

    /// Marks the notification of this dedupe key resolved. Returns it when it
    /// changed, `None` when there is none or it was already resolved.
    ///
    /// Blocks on SQLite; call it from a blocking thread (`spawn_blocking`).
    pub fn resolve_key(&self, key: &str) -> Result<Option<Notification>, Error> {
        let mut conn = lock(&self.conn);
        let tx = conn.transaction()?;
        let row: Option<(i64, i64)> = tx
            .query_row(
                "SELECT seq, resolved FROM notifications WHERE key = ?1",
                params![key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((seq, resolved)) = row else {
            return Ok(None);
        };
        if resolved != 0 {
            return Ok(None);
        }
        tx.execute(
            "UPDATE notifications SET resolved = 1 WHERE seq = ?1",
            params![seq],
        )?;
        let notification = by_seq(&tx, seq)?;
        tx.commit()?;
        Ok(Some(notification))
    }

    /// Marks every unresolved notification pointing at `target` resolved.
    /// Returns the ones that changed, newest first.
    ///
    /// Blocks on SQLite; call it from a blocking thread (`spawn_blocking`).
    pub fn resolve_target(&self, target: &Target) -> Result<Vec<Notification>, Error> {
        let target = serde_json::to_string(target)?;
        let mut conn = lock(&self.conn);
        let tx = conn.transaction()?;
        let mut statement = tx.prepare(
            "SELECT notification_id, level, title, body, workspace_id, target, created_ms, read, resolved
             FROM notifications WHERE target = ?1 AND resolved = 0
             ORDER BY created_ms DESC, notification_id ASC",
        )?;
        let rows = statement.query_map(params![target], read_notification)?;
        let mut changed = Vec::new();
        for row in rows {
            changed.push(row?);
        }
        drop(statement);
        tx.execute(
            "UPDATE notifications SET resolved = 1 WHERE target = ?1 AND resolved = 0",
            params![target],
        )?;
        for notification in &mut changed {
            notification.resolved = true;
        }
        tx.commit()?;
        Ok(changed)
    }
}

fn lock(conn: &Mutex<Connection>) -> MutexGuard<'_, Connection> {
    conn.lock().unwrap_or_else(PoisonError::into_inner)
}

fn open_connection(path: &Path) -> Result<Connection, Error> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let version = u32::try_from(version).unwrap_or(u32::MAX);
    match version {
        0 => {
            conn.execute_batch(SCHEMA)?;
            conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        found if found == SCHEMA_VERSION => {}
        found => {
            return Err(Error::SchemaVersion {
                found,
                expected: SCHEMA_VERSION,
            });
        }
    }
    Ok(conn)
}

fn prune(tx: &Transaction<'_>, now_ms: u64) -> Result<(), rusqlite::Error> {
    let cutoff = millis(now_ms.saturating_sub(RETENTION_MS));
    tx.execute(
        "DELETE FROM notifications WHERE created_ms < ?1",
        params![cutoff],
    )?;
    tx.execute(
        "DELETE FROM notifications WHERE seq NOT IN (
             SELECT seq FROM notifications ORDER BY created_ms DESC, notification_id ASC LIMIT ?1
         )",
        params![MAX_NOTIFICATIONS as i64],
    )?;
    Ok(())
}

fn by_seq(conn: &Connection, seq: i64) -> rusqlite::Result<Notification> {
    conn.query_row(BY_ID, params![seq], read_notification)
}

fn unread_count(conn: &Connection) -> Result<u32, rusqlite::Error> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM notifications WHERE read = 0",
        [],
        |row| row.get(0),
    )?;
    Ok(u32::try_from(count).unwrap_or(u32::MAX))
}

fn read_notification(row: &rusqlite::Row<'_>) -> rusqlite::Result<Notification> {
    let level: String = row.get(1)?;
    let level = Level::parse(&level).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            1,
            rusqlite::types::Type::Text,
            format!("unknown notification level {level:?}").into(),
        )
    })?;
    let target: Option<String> = row.get(5)?;
    let target = target
        .map(|text| serde_json::from_str::<Target>(&text))
        .transpose()
        .map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                5,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?;
    Ok(Notification {
        notification_id: row.get(0)?,
        level,
        title: row.get(2)?,
        body: row.get(3)?,
        workspace_id: row.get(4)?,
        target,
        created_ms: from_millis(row.get(6)?),
        read: row.get::<_, i64>(7)? != 0,
        resolved: row.get::<_, i64>(8)? != 0,
    })
}

fn parse_cursor(cursor: &str) -> Result<(i64, String), Error> {
    let (at_ms, id) = cursor.split_once('|').ok_or(Error::InvalidCursor)?;
    if id.is_empty() {
        return Err(Error::InvalidCursor);
    }
    let at_ms: u64 = at_ms.parse().map_err(|_| Error::InvalidCursor)?;
    Ok((millis(at_ms), id.to_owned()))
}

fn limit_of(limit: Option<u32>) -> Result<u32, Error> {
    match limit {
        None => Ok(DEFAULT_LIMIT),
        Some(0) => Err(Error::InvalidLimit),
        Some(limit) => Ok(limit.min(MAX_LIMIT)),
    }
}

fn millis(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn from_millis(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_schema_version_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notifications.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "user_version", 99).unwrap();
        }
        let error = NotificationStore::open(&path).err().unwrap();
        assert!(matches!(
            error,
            Error::SchemaVersion {
                found: 99,
                expected: SCHEMA_VERSION
            }
        ));
    }

    #[test]
    fn a_new_database_records_its_schema_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notifications.db");
        drop(NotificationStore::open(&path).unwrap());
        let conn = Connection::open(&path).unwrap();
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, i64::from(SCHEMA_VERSION));
    }
}
