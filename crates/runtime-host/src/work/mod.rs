//! The database of work: schedules, runs, worktrees, the company tier and
//! orchestration (DES-G5-302/303, ADR-G5-010).
//!
//! These parts share one WAL database because they change together in one
//! transaction. Each file here owns its tables; nothing in this module knows
//! the services built on top. The services reach it as `Base::work`.

pub mod attention;
pub mod catalog;
pub mod company;
pub(crate) mod company_runs;
pub mod evals;
pub mod maintenance;
pub mod orchestration;
pub(crate) mod triggers;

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

/// Reaches the run tables through [`RunLedger`]; the other tables have their
/// functions here.
pub struct WorkStore {
    db: Arc<Db>,
    runs: Arc<RunLedger>,
    schedules: Arc<ScheduleStore>,
}

impl Deref for WorkStore {
    type Target = RunLedger;

    fn deref(&self) -> &RunLedger {
        &self.runs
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
        let conn = db.lock()?;
        company::ensure_schema(&conn)?;
        catalog::ensure_schema(&conn)?;
        evals::ensure_schema(&conn)?;
        maintenance::ensure_schema(&conn)?;
        orchestration::ensure_schema(&conn)?;
        triggers::ensure_schema(&conn)?;
        company_runs::ensure_schema(&conn)?;
        crate::session_config::ensure_schema(&conn)?;
        drop(conn);
        Ok(Self {
            db,
            runs,
            schedules,
        })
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

    /// Runs `f` on the shared connection under the store lock; used by the
    /// orchestration tables that live in this same SQLite database.
    pub(crate) fn with_conn<T>(
        &self,
        f: impl FnOnce(&Connection) -> StoreResult<T>,
    ) -> StoreResult<T> {
        self.db.read(f)
    }
}

#[cfg(test)]
mod tests;
