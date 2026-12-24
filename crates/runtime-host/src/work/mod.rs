//! The database of work: schedules, runs, worktrees, the company tier and
//! orchestration (DES-G5-302/303, ADR-G5-010).
//!
//! These parts share one WAL database because they change together in one
//! transaction. Each file here owns its tables; nothing in this module knows
//! the services built on top. The services reach it as `Base::work`.

pub mod catalog;
pub mod company;
pub(crate) mod company_runs;
pub mod evals;
pub mod maintenance;

use std::ops::Deref;
use std::path::Path;
use std::sync::Arc;

use rusqlite::Connection;
use windagent_db::{Db, DbOptions};
pub use windagent_db::{DbError as StoreError, DbResult as StoreResult};
pub(crate) use windagent_db::{
    ensure_columns, enum_text, parse_enum as parse_company_enum, parse_json as parse_company_json,
    to_i64, to_u64,
};
use windagent_orchestration::OrchStore;
use windagent_run::RunLedger;
use windagent_schedule::ScheduleStore;

pub(crate) fn bare<T: serde::Serialize>(value: &T) -> String {
    enum_text(value).unwrap_or_default()
}

pub(crate) fn num(value: u64) -> windagent_types::SafeU64 {
    windagent_types::SafeU64::saturating(value)
}

pub(crate) fn json_text<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

/// Is the [`OrchStore`] that most of the host works with; the other domains of
/// work have their own stores on the same database.
pub struct WorkStore {
    db: Arc<Db>,
    orchestration: OrchStore,
    runs: Arc<RunLedger>,
    schedules: Arc<ScheduleStore>,
}

impl Deref for WorkStore {
    type Target = OrchStore;

    fn deref(&self) -> &OrchStore {
        &self.orchestration
    }
}

impl WorkStore {
    pub fn open(path: &Path) -> StoreResult<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| StoreError::Rejected(error.to_string()))?;
        }
        let options = DbOptions {
            foreign_keys: false,
            ..DbOptions::default()
        };
        let db = Arc::new(Db::open_with(path, options)?);
        let runs = Arc::new(RunLedger::open(Arc::clone(&db))?);
        let schedules = Arc::new(ScheduleStore::open(Arc::clone(&db))?);
        let orchestration = OrchStore::open(Arc::clone(&db))?;
        let conn = db.lock()?;
        company::ensure_schema(&conn)?;
        catalog::ensure_schema(&conn)?;
        evals::ensure_schema(&conn)?;
        maintenance::ensure_schema(&conn)?;
        company_runs::ensure_schema(&conn)?;
        crate::session_config::ensure_schema(&conn)?;
        drop(conn);
        Ok(Self {
            db,
            orchestration,
            runs,
            schedules,
        })
    }

    /// For a domain that opens its own tables next to these.
    pub fn db(&self) -> &Arc<Db> {
        &self.db
    }

    pub fn runs(&self) -> &Arc<RunLedger> {
        &self.runs
    }

    pub fn schedules(&self) -> &Arc<ScheduleStore> {
        &self.schedules
    }

    fn lock(&self) -> StoreResult<std::sync::MutexGuard<'_, Connection>> {
        self.db.lock()
    }
}

#[cfg(test)]
mod tests;
