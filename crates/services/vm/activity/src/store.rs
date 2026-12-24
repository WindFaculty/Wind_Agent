use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use tokio::sync::broadcast;

use crate::{
    Activity, Category, Error, FrameStore, Kind, MAX_FRAME_BYTES, MAX_ITEMS, NewActivity, Page,
    Query,
};

/// Schema version stored in `PRAGMA user_version`.
pub const SCHEMA_VERSION: u32 = 2;
const DEFAULT_LIMIT: u32 = 50;
const MAX_LIMIT: u32 = 200;

const SCHEMA: &str = "
CREATE TABLE activities (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    activity_id TEXT NOT NULL UNIQUE,
    vm_id TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    kind TEXT NOT NULL,
    is_command INTEGER NOT NULL,
    session_id TEXT NOT NULL,
    worker TEXT,
    summary TEXT NOT NULL,
    text TEXT,
    text_len INTEGER,
    x INTEGER,
    y INTEGER,
    screen_width INTEGER,
    screen_height INTEGER,
    frame TEXT,
    frame_bytes INTEGER NOT NULL DEFAULT 0,
    ok INTEGER,
    tool_call_id TEXT,
    exec_id TEXT,
    exit_code INTEGER
);
CREATE INDEX activities_newest ON activities(vm_id, at_ms DESC, activity_id);
";

const SELECT: &str = "SELECT activity_id, at_ms, kind, session_id, worker, summary, text, text_len, x, y, screen_width, screen_height, frame, ok, tool_call_id, exec_id, exit_code FROM activities";

/// Limits per machine; [`StoreOptions::default`] is [`MAX_ITEMS`] and
/// [`MAX_FRAME_BYTES`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoreOptions {
    pub max_items: usize,
    pub max_frame_bytes: u64,
}

impl Default for StoreOptions {
    fn default() -> Self {
        Self {
            max_items: MAX_ITEMS,
            max_frame_bytes: MAX_FRAME_BYTES,
        }
    }
}

/// Activities kept in a SQLite file, with frames in a [`FrameStore`]. Safe to
/// share between threads; each call takes the connection lock.
pub struct ActivityStore {
    conn: Mutex<Connection>,
    frames: Arc<dyn FrameStore>,
    options: StoreOptions,
    added: broadcast::Sender<(String, Activity)>,
}

struct Record {
    at_ms: u64,
    kind: Kind,
    session_id: String,
    worker: Option<String>,
    summary: String,
    text: Option<String>,
    text_len: Option<u32>,
    x: Option<u32>,
    y: Option<u32>,
    screen_width: Option<u32>,
    screen_height: Option<u32>,
    ok: Option<bool>,
    tool_call_id: Option<String>,
    exec_id: Option<String>,
    exit_code: Option<i32>,
}

impl ActivityStore {
    /// Opens or creates the database at `path` with the default limits.
    ///
    /// Blocks on SQLite; call it from a blocking thread (`spawn_blocking`).
    pub fn open(path: impl AsRef<Path>, frames: Arc<dyn FrameStore>) -> Result<Self, Error> {
        Self::open_with(path, frames, StoreOptions::default())
    }

    /// Opens or creates the database at `path` with other limits.
    ///
    /// Blocks on SQLite; call it from a blocking thread (`spawn_blocking`).
    pub fn open_with(
        path: impl AsRef<Path>,
        frames: Arc<dyn FrameStore>,
        options: StoreOptions,
    ) -> Result<Self, Error> {
        let conn = open_connection(path.as_ref())?;
        Ok(Self {
            conn: Mutex::new(conn),
            frames,
            options,
            added: broadcast::Sender::new(256),
        })
    }

    /// Records an activity of a machine. `frame` bytes, when given, are put
    /// through the [`FrameStore`] and their id is kept on the activity.
    ///
    /// A secret `Kind::Type` or `Kind::SetValue` keeps only the length of the
    /// text, in `text_len`; the characters are dropped before anything is
    /// stored. Per machine, entries past `max_items` and frames past
    /// `max_frame_bytes` are dropped oldest first; an entry whose frame is
    /// dropped stays.
    ///
    /// Blocks on SQLite and on the frame store; call it from a blocking
    /// thread (`spawn_blocking`).
    pub fn add(
        &self,
        vm_id: &str,
        new: NewActivity,
        frame: Option<&[u8]>,
    ) -> Result<Activity, Error> {
        let NewActivity {
            at_ms,
            kind,
            session_id,
            worker,
            summary,
            text,
            x,
            y,
            screen_width,
            screen_height,
            ok,
            tool_call_id,
            exec_id,
            exit_code,
        } = new;
        let (text, text_len) = match kind {
            Kind::Type { secret: true } | Kind::SetValue { secret: true } => {
                let length = text
                    .as_deref()
                    .map(|text| u32::try_from(text.chars().count()).unwrap_or(u32::MAX));
                (None, length)
            }
            _ => (text, None),
        };
        let record = Record {
            at_ms,
            kind,
            session_id,
            worker,
            summary,
            text,
            text_len,
            x,
            y,
            screen_width,
            screen_height,
            ok,
            tool_call_id,
            exec_id,
            exit_code,
        };
        let stored_frame = match frame {
            Some(bytes) => Some((
                self.frames.put(bytes)?,
                u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            )),
            None => None,
        };
        match self.insert(vm_id, &record, stored_frame.as_ref()) {
            Ok((activity, evicted)) => {
                for id in evicted {
                    self.frames.remove(&id);
                }
                let _ = self.added.send((vm_id.to_owned(), activity.clone()));
                Ok(activity)
            }
            Err(error) => {
                if let Some((id, _)) = stored_frame {
                    self.frames.remove(&id);
                }
                Err(error)
            }
        }
    }

    /// Activities of a machine, newest first by `(at_ms, activity_id)`. The
    /// cursor is the position of the last item of the previous page, so
    /// activities added later do not shift the pages after it.
    ///
    /// Blocks on SQLite; call it from a blocking thread (`spawn_blocking`).
    pub fn list(&self, vm_id: &str, query: &Query) -> Result<Page, Error> {
        let limit = limit_of(query.limit)?;
        let (cursor_ms, cursor_id) = match &query.cursor {
            Some(cursor) => {
                let (at_ms, id) = parse_cursor(cursor)?;
                (Some(at_ms), Some(id))
            }
            None => (None, None),
        };
        let category = query
            .category
            .map(|category| i64::from(category == Category::Command));
        let from = query.from_ms.map(millis);
        let to = query.to_ms.map(millis);
        let conn = lock(&self.conn);
        let mut statement = conn.prepare(&format!(
            "{SELECT}
             WHERE vm_id = ?1
               AND (?2 IS NULL OR session_id = ?2)
               AND (?3 IS NULL OR worker = ?3)
               AND (?4 IS NULL OR is_command = ?4)
               AND (?5 IS NULL OR at_ms >= ?5)
               AND (?6 IS NULL OR at_ms <= ?6)
               AND (?7 IS NULL OR at_ms < ?7 OR (at_ms = ?7 AND activity_id > ?8))
             ORDER BY at_ms DESC, activity_id ASC
             LIMIT ?9"
        ))?;
        let rows = statement.query_map(
            params![
                vm_id,
                query.session_id.as_deref(),
                query.worker.as_deref(),
                category,
                from,
                to,
                cursor_ms,
                cursor_id,
                i64::from(limit) + 1
            ],
            read_activity,
        )?;
        let mut items = Vec::new();
        for row in rows {
            items.push(row?);
        }
        let next_cursor = if items.len() > limit as usize {
            items.truncate(limit as usize);
            items
                .last()
                .map(|last| format!("{}|{}", last.at_ms, last.activity_id))
        } else {
            None
        };
        Ok(Page { items, next_cursor })
    }

    /// Every activity added from now on, with the id of its machine. Dropped
    /// frames are not broadcast.
    pub fn subscribe(&self) -> broadcast::Receiver<(String, Activity)> {
        self.added.subscribe()
    }

    fn insert(
        &self,
        vm_id: &str,
        record: &Record,
        frame: Option<&(String, u64)>,
    ) -> Result<(Activity, Vec<String>), Error> {
        let kind = serde_json::to_string(&record.kind)?;
        let is_command = i64::from(record.kind.category() == Category::Command);
        let frame_id = frame.map(|(id, _)| id.as_str());
        let frame_bytes = frame
            .map(|(_, bytes)| i64::try_from(*bytes).unwrap_or(i64::MAX))
            .unwrap_or(0);
        let mut conn = lock(&self.conn);
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO activities
                 (activity_id, vm_id, at_ms, kind, is_command, session_id, worker, summary, text, text_len,
                  x, y, screen_width, screen_height, frame, frame_bytes, ok, tool_call_id, exec_id, exit_code)
             VALUES ('', ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
            params![
                vm_id,
                millis(record.at_ms),
                kind,
                is_command,
                record.session_id,
                record.worker,
                record.summary,
                record.text,
                record.text_len.map(i64::from),
                record.x.map(i64::from),
                record.y.map(i64::from),
                record.screen_width.map(i64::from),
                record.screen_height.map(i64::from),
                frame_id,
                frame_bytes,
                record.ok.map(i64::from),
                record.tool_call_id,
                record.exec_id,
                record.exit_code
            ],
        )?;
        let seq = tx.last_insert_rowid();
        let activity_id = format!("act_{seq:06}");
        tx.execute(
            "UPDATE activities SET activity_id = ?1 WHERE seq = ?2",
            params![activity_id, seq],
        )?;
        let evicted = enforce_limits(&tx, vm_id, self.options)?;
        let activity = row_by_seq(&tx, seq)?;
        tx.commit()?;
        Ok((activity, evicted))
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
        1 => {
            conn.execute_batch("ALTER TABLE activities ADD COLUMN exit_code INTEGER")?;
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

/// Drops the oldest frames while the machine is over its frame bytes, then
/// the oldest entries while it is over its item count. Returns the frame ids
/// to remove from the frame store.
fn enforce_limits(
    tx: &Transaction<'_>,
    vm_id: &str,
    options: StoreOptions,
) -> Result<Vec<String>, rusqlite::Error> {
    let mut evicted = Vec::new();
    let max_bytes = i64::try_from(options.max_frame_bytes).unwrap_or(i64::MAX);
    loop {
        let total: i64 = tx.query_row(
            "SELECT COALESCE(SUM(frame_bytes), 0) FROM activities WHERE vm_id = ?1 AND frame IS NOT NULL",
            params![vm_id],
            |row| row.get(0),
        )?;
        if total <= max_bytes {
            break;
        }
        let oldest: Option<(i64, String)> = tx
            .query_row(
                "SELECT seq, frame FROM activities
                 WHERE vm_id = ?1 AND frame IS NOT NULL
                 ORDER BY at_ms ASC, activity_id DESC LIMIT 1",
                params![vm_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((seq, frame)) = oldest else {
            break;
        };
        tx.execute(
            "UPDATE activities SET frame = NULL, frame_bytes = 0 WHERE seq = ?1",
            params![seq],
        )?;
        evicted.push(frame);
    }
    let max_items = i64::try_from(options.max_items).unwrap_or(i64::MAX);
    loop {
        let count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM activities WHERE vm_id = ?1",
            params![vm_id],
            |row| row.get(0),
        )?;
        if count <= max_items {
            break;
        }
        let oldest: Option<(i64, Option<String>)> = tx
            .query_row(
                "SELECT seq, frame FROM activities WHERE vm_id = ?1
                 ORDER BY at_ms ASC, activity_id DESC LIMIT 1",
                params![vm_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((seq, frame)) = oldest else {
            break;
        };
        tx.execute("DELETE FROM activities WHERE seq = ?1", params![seq])?;
        if let Some(frame) = frame {
            evicted.push(frame);
        }
    }
    Ok(evicted)
}

fn row_by_seq(conn: &Connection, seq: i64) -> rusqlite::Result<Activity> {
    conn.query_row(
        &format!("{SELECT} WHERE seq = ?1"),
        params![seq],
        read_activity,
    )
}

fn read_activity(row: &rusqlite::Row<'_>) -> rusqlite::Result<Activity> {
    let kind: String = row.get(2)?;
    let kind = serde_json::from_str::<Kind>(&kind).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, Box::new(error))
    })?;
    let to_u32 = |value: i64| u32::try_from(value).unwrap_or(u32::MAX);
    Ok(Activity {
        activity_id: row.get(0)?,
        at_ms: from_millis(row.get(1)?),
        kind,
        session_id: row.get(3)?,
        worker: row.get(4)?,
        summary: row.get(5)?,
        text: row.get(6)?,
        text_len: row.get::<_, Option<i64>>(7)?.map(to_u32),
        x: row.get::<_, Option<i64>>(8)?.map(to_u32),
        y: row.get::<_, Option<i64>>(9)?.map(to_u32),
        screen_width: row.get::<_, Option<i64>>(10)?.map(to_u32),
        screen_height: row.get::<_, Option<i64>>(11)?.map(to_u32),
        frame: row.get(12)?,
        ok: row.get::<_, Option<i64>>(13)?.map(|value| value != 0),
        tool_call_id: row.get(14)?,
        exec_id: row.get(15)?,
        exit_code: row.get(16)?,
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

    struct NoFrames;

    impl FrameStore for NoFrames {
        fn put(&self, _bytes: &[u8]) -> std::io::Result<String> {
            Ok("frame".to_owned())
        }

        fn remove(&self, _id: &str) {}
    }

    #[test]
    fn an_unknown_schema_version_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("activity.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "user_version", 99).unwrap();
        }
        let error = ActivityStore::open(&path, Arc::new(NoFrames))
            .err()
            .unwrap();
        assert!(matches!(
            error,
            Error::SchemaVersion {
                found: 99,
                expected: SCHEMA_VERSION
            }
        ));
    }

    #[test]
    fn a_version_one_database_is_migrated_to_exit_code() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("activity.db");
        {
            let conn = Connection::open(&path).unwrap();
            let old = SCHEMA.replace(
                "    exec_id TEXT,\n    exit_code INTEGER\n",
                "    exec_id TEXT\n",
            );
            assert_ne!(old, SCHEMA);
            conn.execute_batch(&old).unwrap();
            conn.pragma_update(None, "user_version", 1).unwrap();
        }
        let store = ActivityStore::open(&path, Arc::new(NoFrames)).unwrap();
        let mut new = NewActivity {
            at_ms: 100,
            kind: Kind::Command,
            session_id: "ses_1".to_owned(),
            worker: Some("Việc A".to_owned()),
            summary: "echo ok".to_owned(),
            text: Some("echo ok".to_owned()),
            x: None,
            y: None,
            screen_width: None,
            screen_height: None,
            ok: Some(true),
            tool_call_id: None,
            exec_id: None,
            exit_code: None,
        };
        new.exit_code = Some(3);
        let saved = store.add("host", new, None).unwrap();
        assert_eq!(saved.exit_code, Some(3));
        let conn = Connection::open(&path).unwrap();
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, i64::from(SCHEMA_VERSION));
    }

    #[test]
    fn a_new_database_records_its_schema_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("activity.db");
        drop(ActivityStore::open(&path, Arc::new(NoFrames)).unwrap());
        let conn = Connection::open(&path).unwrap();
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, i64::from(SCHEMA_VERSION));
    }
}
