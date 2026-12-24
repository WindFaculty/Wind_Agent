//! What the company asks of schedules and runs.

use std::collections::BTreeMap;

use windagent_db::DbResult;
use windagent_db::rusqlite::Connection;
use windagent_schedule_api::Schedule;
use windagent_types::{EmployeeId, Failure, ScheduleId};

/// Whose work to stop.
#[derive(Debug, Clone, Copy)]
pub enum Reach<'a> {
    Everyone,
    Employee(&'a EmployeeId),
    Schedules(&'a [ScheduleId]),
}

pub trait Routines: Send + Sync {
    /// Pauses the schedules in reach and cancels their queued runs; for
    /// [`Reach::Everyone`] also the runs that already started. Answers how
    /// many runs were cancelled.
    fn stop(&self, reach: Reach<'_>) -> Result<u64, Failure>;

    /// Checks new schedules and gives each an id, before anything is stored.
    fn prepare(&self, schedules: Vec<Schedule>) -> Result<Vec<Schedule>, Failure>;

    /// Stores prepared schedules inside the company's transaction.
    fn insert(&self, conn: &Connection, schedules: &[Schedule]) -> DbResult<()>;

    /// The transaction with these schedules is committed.
    fn inserted(&self, schedules: &[ScheduleId]);

    /// Runs of employees, counted by state.
    fn runs_by_state(&self) -> Result<BTreeMap<String, u64>, Failure>;
}
