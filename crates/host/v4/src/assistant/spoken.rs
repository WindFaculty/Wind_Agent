//! Which messages of a chat session went through a voice call.
//!
//! The log of a session does not say how a message was given, so the marks
//! live next to the history of the assistant. A session screen shows them on
//! the message, also after the host restarts.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use rusqlite::{Connection, params};

pub struct Spoken(Mutex<Inner>);

struct Inner {
    conn: Connection,
    /// Sentences on their way into a session, by session. The message they
    /// become has no id before the session writes it down.
    said: HashMap<String, Vec<String>>,
}

impl Spoken {
    pub fn open(profile: &Path) -> std::io::Result<Self> {
        let conn = Connection::open(profile.join("assistant-history.sqlite"))
            .map_err(std::io::Error::other)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS spoken_item (
                session_id TEXT NOT NULL,
                item_id TEXT NOT NULL,
                PRIMARY KEY (session_id, item_id)
            ) WITHOUT ROWID;",
        )
        .map_err(std::io::Error::other)?;
        Ok(Self(Mutex::new(Inner {
            conn,
            said: HashMap::new(),
        })))
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Announces a sentence that a call is about to send to a session.
    pub fn say(&self, session_id: &str, text: &str) {
        self.lock()
            .said
            .entry(session_id.to_owned())
            .or_default()
            .push(text.to_owned());
    }

    /// The sentence did not reach the session.
    pub fn unsay(&self, session_id: &str, text: &str) {
        self.lock().take(session_id, text);
    }

    /// Marks the message when it is one that a call announced.
    pub fn recognise(
        &self,
        session_id: &str,
        update: &windagent_session_api::SessionUpdate,
    ) -> Option<String> {
        let windagent_session_api::SessionUpdate::UserMessage {
            item_id, content, ..
        } = update
        else {
            return None;
        };
        let [windagent_session_api::ContentBlock::Text { text }] = content.as_slice() else {
            return None;
        };
        let mut inner = self.lock();
        if !inner.take(session_id, text) {
            return None;
        }
        inner.mark(session_id, item_id.as_str());
        Some(item_id.as_str().to_owned())
    }

    pub fn mark(&self, session_id: &str, item_id: &str) {
        self.lock().mark(session_id, item_id);
    }

    pub fn of_session(&self, session_id: &str) -> HashSet<String> {
        let inner = self.lock();
        inner.items(session_id).unwrap_or_else(|error| {
            report(&error);
            HashSet::new()
        })
    }

    pub fn forget_session(&self, session_id: &str) {
        let mut inner = self.lock();
        inner.said.remove(session_id);
        if let Err(error) = inner.conn.execute(
            "DELETE FROM spoken_item WHERE session_id = ?1",
            params![session_id],
        ) {
            report(&error);
        }
    }
}

impl Inner {
    fn take(&mut self, session_id: &str, text: &str) -> bool {
        let Some(said) = self.said.get_mut(session_id) else {
            return false;
        };
        let Some(at) = said.iter().position(|said| said == text) else {
            return false;
        };
        said.remove(at);
        if said.is_empty() {
            self.said.remove(session_id);
        }
        true
    }

    fn mark(&self, session_id: &str, item_id: &str) {
        if let Err(error) = self.conn.execute(
            "INSERT OR IGNORE INTO spoken_item (session_id, item_id) VALUES (?1, ?2)",
            params![session_id, item_id],
        ) {
            report(&error);
        }
    }

    fn items(&self, session_id: &str) -> rusqlite::Result<HashSet<String>> {
        self.conn
            .prepare_cached("SELECT item_id FROM spoken_item WHERE session_id = ?1")?
            .query_map(params![session_id], |row| row.get(0))?
            .collect()
    }
}

fn report(error: &rusqlite::Error) {
    eprintln!("windagent-runtime-host: api v4: spoken messages: {error}");
}
