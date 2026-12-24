//! What the run queue asks about schedules, answered by their table.

use std::sync::Arc;

use windagent_db::DbResult;
use windagent_db::rusqlite::Connection;
use windagent_run::ScheduleGate;
use windagent_schedule::ScheduleStore;
use windagent_types::{RunState, ScheduleId};

pub(crate) struct Gate(pub Arc<ScheduleStore>);

impl ScheduleGate for Gate {
    fn is_open(&self, conn: &Connection, schedule: &ScheduleId) -> DbResult<bool> {
        windagent_schedule::is_open(conn, schedule)
    }

    fn run_ended(&self, schedule: &ScheduleId, state: RunState, at_ms: i64) {
        // The run itself is settled; the schedule only shows how it went.
        let _ = self.0.mark_outcome(schedule, state, at_ms);
    }
}
