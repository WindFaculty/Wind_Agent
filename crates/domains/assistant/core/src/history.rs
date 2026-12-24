//! What was said to and by the assistant, and which messages of chat sessions
//! went through a voice call.
//!
//! The log of a session does not say how a message was given, so those marks
//! are kept here.

use std::collections::HashSet;
use std::sync::Arc;

use windagent_db::rusqlite::{self, params};
use windagent_db::{Db, DbResult, Migration, to_i64, to_u64};

/// Older sentences are deleted.
pub const MAX_HISTORY: usize = 2000;

const MIGRATIONS: &[Migration] = &[Migration::sql(
    1,
    "
CREATE TABLE assistant_history (
    entry_id INTEGER PRIMARY KEY,
    at_ms INTEGER NOT NULL,
    speaker TEXT NOT NULL,
    text TEXT NOT NULL,
    spoken INTEGER NOT NULL
);
CREATE TABLE assistant_spoken_items (
    session_id TEXT NOT NULL,
    item_id TEXT NOT NULL,
    PRIMARY KEY (session_id, item_id)
) WITHOUT ROWID;
",
)];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Speaker {
    User,
    Assistant,
}

/// One sentence. Ids count up without gaps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    pub id: u64,
    pub at_ms: u64,
    pub speaker: Speaker,
    pub text: String,
    /// It was heard or read aloud, not typed.
    pub spoken: bool,
}

pub struct HistoryStore {
    db: Arc<Db>,
}

impl HistoryStore {
    pub fn open(db: Arc<Db>) -> DbResult<Self> {
        db.migrate("assistant", MIGRATIONS)?;
        Ok(Self { db })
    }

    /// Oldest first.
    pub fn entries(&self) -> DbResult<Vec<HistoryEntry>> {
        self.db.read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT entry_id, at_ms, speaker, text, spoken \
                 FROM assistant_history ORDER BY entry_id",
            )?;
            let rows = stmt.query_map([], entry_from_row)?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    pub fn add(&self, entry: &HistoryEntry) -> DbResult<()> {
        self.db.immediate(|tx| {
            tx.execute(
                "INSERT INTO assistant_history (entry_id, at_ms, speaker, text, spoken) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    to_i64(entry.id),
                    to_i64(entry.at_ms),
                    speaker_text(entry.speaker),
                    entry.text,
                    entry.spoken,
                ],
            )?;
            tx.execute(
                "DELETE FROM assistant_history WHERE entry_id <= ?1",
                [to_i64(entry.id.saturating_sub(MAX_HISTORY as u64))],
            )?;
            Ok(())
        })
    }

    pub fn mark_spoken(&self, session_id: &str, item_id: &str) -> DbResult<()> {
        self.db.read(|conn| {
            conn.execute(
                "INSERT OR IGNORE INTO assistant_spoken_items (session_id, item_id) \
                 VALUES (?1, ?2)",
                [session_id, item_id],
            )?;
            Ok(())
        })
    }

    pub fn spoken_items(&self, session_id: &str) -> DbResult<HashSet<String>> {
        self.db.read(|conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT item_id FROM assistant_spoken_items WHERE session_id = ?1",
            )?;
            let rows = stmt.query_map([session_id], |row| row.get(0))?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
    }

    pub fn forget_session(&self, session_id: &str) -> DbResult<()> {
        self.db.read(|conn| {
            conn.execute(
                "DELETE FROM assistant_spoken_items WHERE session_id = ?1",
                [session_id],
            )?;
            Ok(())
        })
    }
}

fn entry_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<HistoryEntry> {
    Ok(HistoryEntry {
        id: to_u64(row.get(0)?),
        at_ms: to_u64(row.get(1)?),
        speaker: match row.get::<_, String>(2)?.as_str() {
            "assistant" => Speaker::Assistant,
            _ => Speaker::User,
        },
        text: row.get(3)?,
        spoken: row.get(4)?,
    })
}

fn speaker_text(speaker: Speaker) -> &'static str {
    match speaker {
        Speaker::User => "user",
        Speaker::Assistant => "assistant",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: u64) -> HistoryEntry {
        HistoryEntry {
            id,
            at_ms: id * 10,
            speaker: if id.is_multiple_of(2) {
                Speaker::Assistant
            } else {
                Speaker::User
            },
            text: format!("câu {id}"),
            spoken: id.is_multiple_of(3),
        }
    }

    #[test]
    fn the_newest_sentences_are_kept_in_order() {
        let dir = windagent_testkit::TempDir::new();
        let db = Arc::new(Db::open(dir.path().join("library.db")).unwrap());
        let store = HistoryStore::open(Arc::clone(&db)).unwrap();
        let last = MAX_HISTORY as u64 + 2;
        for id in 1..=last {
            store.add(&entry(id)).unwrap();
        }
        let kept = HistoryStore::open(db).unwrap().entries().unwrap();
        assert_eq!(kept.len(), MAX_HISTORY);
        assert_eq!(kept.first(), Some(&entry(3)));
        assert_eq!(kept.last(), Some(&entry(last)));
    }

    #[test]
    fn spoken_marks_belong_to_their_session() {
        let dir = windagent_testkit::TempDir::new();
        let db = Arc::new(Db::open(dir.path().join("library.db")).unwrap());
        let store = HistoryStore::open(db).unwrap();
        store.mark_spoken("one", "a").unwrap();
        store.mark_spoken("one", "a").unwrap();
        store.mark_spoken("two", "b").unwrap();
        assert_eq!(
            store.spoken_items("one").unwrap(),
            HashSet::from(["a".into()])
        );
        store.forget_session("one").unwrap();
        assert!(store.spoken_items("one").unwrap().is_empty());
        assert_eq!(store.spoken_items("two").unwrap().len(), 1);
    }
}
