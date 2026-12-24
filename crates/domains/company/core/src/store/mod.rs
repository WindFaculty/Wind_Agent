//! The tables of the company, next to the other work of the profile.

pub mod eval;
pub mod org;
pub mod tasks;
pub mod team;

use std::sync::{Arc, MutexGuard};

use windagent_db::rusqlite::Connection;
use windagent_db::{Db, DbResult, enum_text};

pub struct CompanyStore {
    db: Arc<Db>,
}

impl CompanyStore {
    pub fn open(db: Arc<Db>) -> DbResult<Self> {
        {
            let conn = db.lock()?;
            org::ensure_schema(&conn)?;
            tasks::ensure_schema(&conn)?;
            team::ensure_schema(&conn)?;
            eval::ensure_schema(&conn)?;
        }
        Ok(Self { db })
    }

    fn lock(&self) -> DbResult<MutexGuard<'_, Connection>> {
        self.db.lock()
    }

    pub fn with_conn<T>(&self, f: impl FnOnce(&Connection) -> DbResult<T>) -> DbResult<T> {
        f(&*self.lock()?)
    }
}

/// JSON text of a value this crate defines; those always serialize.
fn json<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

/// The wire word of an enum value.
fn bare<T: serde::Serialize>(value: &T) -> String {
    enum_text(value).unwrap_or_default()
}
