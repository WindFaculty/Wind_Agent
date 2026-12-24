use std::sync::Arc;

use windagent_db::rusqlite::{self, Connection, OptionalExtension, Transaction, params};
use windagent_db::{Db, Migration};

use crate::{Anchor, Error, LineAnchor, ListQuery, NewNote, Note, Relocation, locate};

const MIGRATIONS: &[Migration] = &[Migration::sql(
    1,
    "
CREATE TABLE notes (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    note_id TEXT NOT NULL UNIQUE,
    workspace_id TEXT NOT NULL,
    change_id TEXT,
    path TEXT NOT NULL,
    anchor TEXT NOT NULL,
    body TEXT NOT NULL,
    resolved INTEGER NOT NULL,
    outdated INTEGER NOT NULL,
    revision INTEGER NOT NULL,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL
);
CREATE INDEX notes_list ON notes(workspace_id, created_ms, note_id);
CREATE TABLE note_files (
    note_id TEXT PRIMARY KEY NOT NULL,
    size INTEGER NOT NULL,
    mtime_ns INTEGER NOT NULL,
    hash TEXT
);
",
)];

/// Fingerprint of the file when the note was last placed on it. `hash` is the
/// SHA-256 hex of the content, or `None` when the file was missing then.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileMark {
    pub size: u64,
    /// Modification time in nanoseconds since the Unix epoch.
    pub mtime_ns: i64,
    pub hash: Option<String>,
}

const BY_ID: &str = "SELECT note_id, workspace_id, change_id, path, anchor, body, resolved, outdated, revision, created_ms, updated_ms FROM notes WHERE note_id = ?1";

const BY_WORKSPACE: &str = "
SELECT note_id, workspace_id, change_id, path, anchor, body, resolved, outdated, revision, created_ms, updated_ms
FROM notes
WHERE workspace_id = ?1 AND (?2 IS NULL OR path = ?2) AND (?3 IS NULL OR change_id = ?3)
ORDER BY created_ms ASC, note_id ASC
";

/// Notes kept in a database. Safe to share between threads; each call takes
/// the connection lock.
pub struct NoteStore {
    db: Arc<Db>,
}

impl NoteStore {
    /// Creates the tables of this store in `db` when they are missing.
    ///
    /// Blocks on SQLite; call it from a blocking thread (`spawn_blocking`).
    pub fn open(db: Arc<Db>) -> Result<Self, Error> {
        db.migrate("note", MIGRATIONS)?;
        Ok(Self { db })
    }

    /// Adds a note with revision 1.
    ///
    /// Blocks on SQLite; call it from a blocking thread (`spawn_blocking`).
    pub fn add(&self, new: NewNote, now_ms: u64) -> Result<Note, Error> {
        let anchor = serde_json::to_string(&new.anchor)?;
        let at = millis(now_ms);
        let mut conn = self.db.lock()?;
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO notes
                 (note_id, workspace_id, change_id, path, anchor, body, resolved, outdated, revision, created_ms, updated_ms)
             VALUES ('', ?1, ?2, ?3, ?4, ?5, 0, 0, 1, ?6, ?6)",
            params![
                new.workspace_id,
                new.change_id,
                new.path,
                anchor,
                new.body,
                at
            ],
        )?;
        let seq = tx.last_insert_rowid();
        let note_id = format!("note_{seq:06}");
        tx.execute(
            "UPDATE notes SET note_id = ?1 WHERE seq = ?2",
            params![note_id, seq],
        )?;
        tx.commit()?;
        Ok(Note {
            note_id,
            workspace_id: new.workspace_id,
            change_id: new.change_id,
            path: new.path,
            anchor: new.anchor,
            body: new.body,
            resolved: false,
            outdated: false,
            revision: 1,
            created_ms: now_ms,
            updated_ms: now_ms,
        })
    }

    /// Changes the body and/or the anchor. Replacing the anchor clears
    /// `outdated`. Fails with [`Error::Conflict`] when `expected_revision` is
    /// given and stale. With neither field the note is returned unchanged.
    ///
    /// Blocks on SQLite; call it from a blocking thread (`spawn_blocking`).
    pub fn update(
        &self,
        note_id: &str,
        expected_revision: Option<u64>,
        body: Option<String>,
        anchor: Option<Anchor>,
        now_ms: u64,
    ) -> Result<Note, Error> {
        let mut conn = self.db.lock()?;
        let tx = conn.transaction()?;
        let mut note = by_id(&tx, note_id)?.ok_or(Error::NotFound)?;
        check_revision(&note, expected_revision)?;
        if body.is_none() && anchor.is_none() {
            tx.commit()?;
            return Ok(note);
        }
        if let Some(body) = body {
            note.body = body;
        }
        if let Some(anchor) = anchor {
            note.anchor = anchor;
            note.outdated = false;
        }
        note.revision += 1;
        note.updated_ms = now_ms;
        save(&tx, &note)?;
        tx.commit()?;
        Ok(note)
    }

    /// Marks the note resolved or open again. Setting the same value changes
    /// nothing.
    ///
    /// Blocks on SQLite; call it from a blocking thread (`spawn_blocking`).
    pub fn resolve(
        &self,
        note_id: &str,
        expected_revision: Option<u64>,
        resolved: bool,
        now_ms: u64,
    ) -> Result<Note, Error> {
        let mut conn = self.db.lock()?;
        let tx = conn.transaction()?;
        let mut note = by_id(&tx, note_id)?.ok_or(Error::NotFound)?;
        check_revision(&note, expected_revision)?;
        if note.resolved != resolved {
            note.resolved = resolved;
            note.revision += 1;
            note.updated_ms = now_ms;
            save(&tx, &note)?;
        }
        tx.commit()?;
        Ok(note)
    }

    /// Deletes the note and returns what was deleted.
    ///
    /// Blocks on SQLite; call it from a blocking thread (`spawn_blocking`).
    pub fn delete(&self, note_id: &str, expected_revision: Option<u64>) -> Result<Note, Error> {
        let mut conn = self.db.lock()?;
        let tx = conn.transaction()?;
        let note = by_id(&tx, note_id)?.ok_or(Error::NotFound)?;
        check_revision(&note, expected_revision)?;
        tx.execute("DELETE FROM notes WHERE note_id = ?1", params![note_id])?;
        tx.execute(
            "DELETE FROM note_files WHERE note_id = ?1",
            params![note_id],
        )?;
        tx.commit()?;
        Ok(note)
    }

    /// The file fingerprint saved for a note, when there is one.
    ///
    /// Blocks on SQLite; call it from a blocking thread (`spawn_blocking`).
    pub fn file_mark(&self, note_id: &str) -> Result<Option<FileMark>, Error> {
        let conn = self.db.lock()?;
        let mark = conn
            .query_row(
                "SELECT size, mtime_ns, hash FROM note_files WHERE note_id = ?1",
                params![note_id],
                |row| {
                    Ok(FileMark {
                        size: from_millis(row.get(0)?),
                        mtime_ns: row.get(1)?,
                        hash: row.get(2)?,
                    })
                },
            )
            .optional()?;
        Ok(mark)
    }

    /// Saves the file fingerprint after a note was placed on its file.
    ///
    /// Blocks on SQLite; call it from a blocking thread (`spawn_blocking`).
    pub fn set_file_mark(&self, note_id: &str, mark: &FileMark) -> Result<(), Error> {
        let conn = self.db.lock()?;
        conn.execute(
            "INSERT INTO note_files (note_id, size, mtime_ns, hash) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(note_id) DO UPDATE SET
                size = excluded.size, mtime_ns = excluded.mtime_ns, hash = excluded.hash",
            params![
                note_id,
                millis(mark.size),
                mark.mtime_ns,
                mark.hash.as_deref()
            ],
        )?;
        Ok(())
    }

    /// Notes of a workspace, oldest first, filtered by file and/or change set
    /// when given.
    ///
    /// Blocks on SQLite; call it from a blocking thread (`spawn_blocking`).
    pub fn list(&self, query: &ListQuery) -> Result<Vec<Note>, Error> {
        let conn = self.db.lock()?;
        let mut statement = conn.prepare(BY_WORKSPACE)?;
        let rows = statement.query_map(
            params![
                query.workspace_id.as_str(),
                query.path.as_deref(),
                query.change_id.as_deref()
            ],
            read_note,
        )?;
        let mut notes = Vec::new();
        for row in rows {
            notes.push(row?);
        }
        Ok(notes)
    }

    /// Looks for the note's anchor in `text`: marks it `outdated` when it is
    /// [`Lost`](crate::Lost), and otherwise clears `outdated`, moves a line
    /// anchor to where its lines are now (capturing their new text and
    /// context). Bumps `revision` and `updated_ms` only when `outdated` or the
    /// line range changed.
    ///
    /// Blocks on SQLite; call it from a blocking thread (`spawn_blocking`).
    pub fn relocate(&self, note_id: &str, text: &str, now_ms: u64) -> Result<Relocation, Error> {
        let mut conn = self.db.lock()?;
        let tx = conn.transaction()?;
        let mut note = by_id(&tx, note_id)?.ok_or(Error::NotFound)?;
        let changed = match locate(text, &note.anchor) {
            Ok(located) => {
                let range_changed = match &mut note.anchor {
                    Anchor::Line(line) => {
                        let old = line.range;
                        *line = LineAnchor::capture(text, located.range);
                        old != located.range
                    }
                    Anchor::Quote(_) => false,
                };
                let changed = note.outdated || range_changed;
                note.outdated = false;
                changed
            }
            Err(_) => {
                let changed = !note.outdated;
                note.outdated = true;
                changed
            }
        };
        if changed {
            note.revision += 1;
            note.updated_ms = now_ms;
        }
        // Also saves a refreshed line anchor when only its text or context
        // changed; that is not visible in the note, so the revision stays.
        save(&tx, &note)?;
        tx.commit()?;
        Ok(Relocation { note, changed })
    }
}

fn check_revision(note: &Note, expected: Option<u64>) -> Result<(), Error> {
    match expected {
        Some(expected) if expected != note.revision => Err(Error::Conflict {
            expected,
            actual: note.revision,
        }),
        _ => Ok(()),
    }
}

fn by_id(conn: &Connection, note_id: &str) -> rusqlite::Result<Option<Note>> {
    conn.query_row(BY_ID, params![note_id], read_note)
        .optional()
}

fn save(tx: &Transaction<'_>, note: &Note) -> Result<(), Error> {
    let anchor = serde_json::to_string(&note.anchor)?;
    tx.execute(
        "UPDATE notes
         SET anchor = ?1, body = ?2, resolved = ?3, outdated = ?4, revision = ?5, updated_ms = ?6
         WHERE note_id = ?7",
        params![
            anchor,
            note.body,
            i64::from(note.resolved),
            i64::from(note.outdated),
            millis(note.revision),
            millis(note.updated_ms),
            note.note_id
        ],
    )?;
    Ok(())
}

fn read_note(row: &rusqlite::Row<'_>) -> rusqlite::Result<Note> {
    let anchor: String = row.get(4)?;
    let anchor = serde_json::from_str::<Anchor>(&anchor).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(error))
    })?;
    Ok(Note {
        note_id: row.get(0)?,
        workspace_id: row.get(1)?,
        change_id: row.get(2)?,
        path: row.get(3)?,
        anchor,
        body: row.get(5)?,
        resolved: row.get::<_, i64>(6)? != 0,
        outdated: row.get::<_, i64>(7)? != 0,
        revision: from_millis(row.get(8)?),
        created_ms: from_millis(row.get(9)?),
        updated_ms: from_millis(row.get(10)?),
    })
}

fn millis(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn from_millis(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}
