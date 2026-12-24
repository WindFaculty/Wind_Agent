//! The database of work: schedules, runs, worktrees, the company tier and
//! orchestration (DES-G5-302/303, ADR-G5-010).
//!
//! These parts share one WAL database because they change together in one
//! transaction. Each file here owns its tables; nothing in this module knows
//! the services built on top. The services reach it as `Base::work`.

use std::ops::Deref;
use std::path::Path;
use std::sync::Arc;

use windagent_company::CompanyStore;
use windagent_db::{Db, DbOptions};
pub use windagent_db::{DbError as StoreError, DbResult as StoreResult};
use windagent_orchestration::OrchStore;
use windagent_run::RunLedger;
use windagent_schedule::{LookAroundStore, ScheduleStore};

/// Is the [`OrchStore`] that most of the host works with; the other domains of
/// work have their own stores on the same database.
pub struct WorkStore {
    db: Arc<Db>,
    orchestration: OrchStore,
    runs: Arc<RunLedger>,
    schedules: Arc<ScheduleStore>,
    company: Arc<CompanyStore>,
    look_around: LookAroundStore,
}

impl Deref for WorkStore {
    type Target = OrchStore;

    fn deref(&self) -> &OrchStore {
        &self.orchestration
    }
}

impl WorkStore {
    pub fn open(path: &Path) -> StoreResult<Self> {
        let options = DbOptions {
            foreign_keys: false,
            ..DbOptions::default()
        };
        let db = Arc::new(Db::open_with(path, options)?);
        let runs = Arc::new(RunLedger::open(Arc::clone(&db))?);
        let schedules = Arc::new(ScheduleStore::open(Arc::clone(&db))?);
        let orchestration = OrchStore::open(Arc::clone(&db))?;
        let company = Arc::new(CompanyStore::open(Arc::clone(&db))?);
        let look_around = LookAroundStore::open(Arc::clone(&db))?;
        Ok(Self {
            db,
            orchestration,
            runs,
            schedules,
            company,
            look_around,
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

    pub fn company(&self) -> &Arc<CompanyStore> {
        &self.company
    }

    pub fn look_around(&self) -> &LookAroundStore {
        &self.look_around
    }
}

#[cfg(test)]
mod tests;
