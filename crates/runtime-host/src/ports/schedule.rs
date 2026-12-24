//! What schedules ask of the run queue.

use std::sync::Arc;

use windagent_db::DbResult;
use windagent_db::rusqlite::Connection;
use windagent_run::{RunQueue, RunRow, active_run, insert_run};
use windagent_run_api::NewRun;
use windagent_schedule::RunSink;
use windagent_types::{RunId, RunState, ScheduleId};

pub(crate) struct Queue(pub Arc<RunQueue>);

impl RunSink for Queue {
    fn active(
        &self,
        conn: &Connection,
        schedule: &ScheduleId,
    ) -> DbResult<Option<(RunId, RunState)>> {
        Ok(active_run(conn, schedule)?.map(|run| (run.id, run.state)))
    }

    fn insert(&self, conn: &Connection, run: &NewRun) -> DbResult<()> {
        insert_run(conn, &RunRow::from(run))
    }

    fn queued(&self, run: &NewRun) {
        self.0.changed(&run.id, &run.schedule_id, RunState::Queued);
    }

    fn cancel_all(&self, schedule: &ScheduleId) -> Result<(), String> {
        self.0
            .cancel_schedule(schedule)
            .map_err(|error| error.to_string())
    }
}
