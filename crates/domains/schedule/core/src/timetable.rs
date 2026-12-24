//! Schedules as the host uses them: edits, run now and the pass that queues
//! what is due.

use std::sync::Arc;

use windagent_clock::Clock;
use windagent_events::Events;
use windagent_schedule_api::{Schedule, SchedulesChangedNotification};
use windagent_types::{RunId, ScheduleId, WorkspaceId};

use crate::ScheduleError;
use crate::store::{MaterializeOutcome, RunNowOutcome, RunSink, ScheduleRow, ScheduleStore};
use crate::timing::{first_due, is_catch_up, next_due, validate};

/// What one pass over the due schedules did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Due {
    pub queued: Vec<RunId>,
    /// Due, but their policy or a run that has not ended held them back.
    pub skipped: Vec<ScheduleId>,
}

pub struct Timetable {
    store: Arc<ScheduleStore>,
    runs: Arc<dyn RunSink>,
    clock: Arc<dyn Clock>,
    events: Events,
}

fn new_run_id() -> RunId {
    RunId::new(format!("run-{}", uuid::Uuid::new_v4()))
}

impl Timetable {
    pub fn new(
        store: Arc<ScheduleStore>,
        runs: Arc<dyn RunSink>,
        clock: Arc<dyn Clock>,
        events: Events,
    ) -> Self {
        Self {
            store,
            runs,
            clock,
            events,
        }
    }

    /// Tells the client that a schedule changed.
    pub fn changed(&self, id: &ScheduleId) {
        self.events.send(SchedulesChangedNotification {
            schedule_id: id.clone(),
        });
    }

    /// Creates (no id) or updates a schedule. Host-owned fields in the
    /// input (next due, counters, timestamps) are recomputed/preserved;
    /// editing a schedule never alters already-materialized runs.
    pub fn upsert(&self, input: Schedule) -> Result<Schedule, ScheduleError> {
        validate(&input)?;
        let now = self.clock.wall_ms();
        // Editing with an unchanged trigger (cron timezone included in
        // the comparison) preserves the stored next due time: a fired
        // `at` stays fired, an `every` keeps its phase, and an overdue
        // slot stays pending for the catch-up tick.
        let mut preserve_next = false;
        let row = match &input.id {
            Some(id) => {
                let existing = self.store.get(id)?.ok_or(ScheduleError::NotFound)?;
                preserve_next = existing.trigger == input.trigger;
                let next = if preserve_next {
                    existing.next_run_at_ms
                } else {
                    first_due(&input.trigger, now)?
                };
                ScheduleRow {
                    id: id.clone(),
                    last_run_at_ms: existing.last_run_at_ms,
                    last_outcome: existing.last_outcome,
                    run_count: existing.run_count,
                    skipped_count: existing.skipped_count,
                    created_at_ms: existing.created_at_ms,
                    runs_today: existing.runs_today,
                    runs_day_key: existing.runs_day_key.clone(),
                    ..ScheduleRow::new(&input, id.clone(), next, now)
                }
            }
            None => {
                let next = first_due(&input.trigger, now)?;
                let id = ScheduleId::new(format!("sched-{}", uuid::Uuid::new_v4()));
                ScheduleRow::new(&input, id, next, now)
            }
        };
        let id = row.id.clone();
        let saved = if input.id.is_some() {
            if !self.store.update(&row, preserve_next)? {
                return Err(ScheduleError::NotFound);
            }
            // Re-read so counters/next reflect the stored row, not the
            // snapshot taken before the update.
            self.store.get(&id)?.unwrap_or(row)
        } else {
            self.store.insert(&row)?;
            row
        };
        self.changed(&id);
        Ok(saved.to_dto())
    }

    pub fn list(&self, workspace: Option<&WorkspaceId>) -> Result<Vec<Schedule>, ScheduleError> {
        Ok(self
            .store
            .list(workspace)?
            .iter()
            .map(ScheduleRow::to_dto)
            .collect())
    }

    pub fn row(&self, id: &ScheduleId) -> Result<ScheduleRow, ScheduleError> {
        self.store.get(id)?.ok_or(ScheduleError::NotFound)
    }

    /// Deletes the schedule and cancels its active runs; run history is
    /// kept (DES-G5-313).
    pub fn remove(&self, id: &ScheduleId) -> Result<(), ScheduleError> {
        self.row(id)?;
        self.runs.cancel_all(id).map_err(ScheduleError::Internal)?;
        self.store.delete(id)?;
        self.changed(id);
        Ok(())
    }

    pub fn set_paused(&self, id: &ScheduleId, paused: bool) -> Result<(), ScheduleError> {
        if !self.store.set_paused(id, paused, self.clock.wall_ms())? {
            return Err(ScheduleError::NotFound);
        }
        self.changed(id);
        Ok(())
    }

    /// Materializes one queued run now, regardless of due time.
    pub fn run_now(&self, id: &ScheduleId) -> Result<RunId, ScheduleError> {
        let now = self.clock.wall_ms();
        match self.store.run_now(id, new_run_id(), now, &*self.runs)? {
            RunNowOutcome::Inserted(run) => {
                self.runs.queued(&run);
                Ok(run.id)
            }
            RunNowOutcome::ScheduleMissing => Err(ScheduleError::NotFound),
            RunNowOutcome::Active(run_id, state) => Err(ScheduleError::Busy { run_id, state }),
        }
    }

    /// Queues one run for every schedule whose time has come.
    pub fn queue_due(&self) -> Result<Due, ScheduleError> {
        let wall = self.clock.wall_ms();
        let mut due = Due::default();
        for snapshot in self.store.due(wall)? {
            // One schedule at a time, atomically re-read inside the
            // store transaction. A schedule whose stored trigger can
            // no longer be evaluated is recorded and skipped so it
            // cannot block the remaining schedules or the claim phase.
            let outcome =
                self.store
                    .materialize(&snapshot.id, wall, new_run_id(), &*self.runs, |fresh| {
                        let fired = fresh.next_run_at_ms.unwrap_or(wall);
                        let next =
                            next_due(&fresh.trigger, fired, wall).map_err(|e| e.to_string())?;
                        Ok((next, is_catch_up(&fresh.trigger, fired, wall)))
                    })?;
            match outcome {
                Err(message) => {
                    eprintln!(
                        "windagent-runtime-host: scheduler materialize skipped schedule={} error={message}",
                        snapshot.id
                    );
                }
                Ok(MaterializeOutcome::Materialized(run)) => {
                    self.runs.queued(&run);
                    self.changed(&snapshot.id);
                    due.queued.push(run.id);
                }
                Ok(MaterializeOutcome::Skipped) => {
                    self.changed(&snapshot.id);
                    due.skipped.push(snapshot.id.clone());
                }
                Ok(MaterializeOutcome::NotDue) => {}
            }
        }
        Ok(due)
    }
}
