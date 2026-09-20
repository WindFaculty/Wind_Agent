//! Schedule planner: occurrence dedupe, missed-run policy and session gating.
//!
//! The engine is deliberately deterministic. Given the durable ledger and a
//! clock reading, it decides which occurrences are due, which are missed, which
//! must park (locked session / offline) and which dispatch. It never fakes a
//! dispatch: an interactive GUI job on a locked desktop becomes
//! `WaitingInteractiveSession`, never a successful task.

use super::error::ScheduleError;
use super::job::{
    task_id_for, BudgetCeiling, JobKind, MissedRunPolicy, OccurrenceRecord, OccurrenceStatus,
    ScheduleId, ScheduledJob,
};
use super::ledger::{OccurrenceInsert, ScheduleLedger};

/// Observable desktop / network state used for job eligibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionAvailability {
    /// An interactive desktop session exists (a user is logged in).
    pub interactive: bool,
    /// The desktop is locked, so GUI input automation is forbidden.
    pub locked: bool,
    /// The network is reachable.
    pub network: bool,
}

impl SessionAvailability {
    pub fn available() -> Self {
        Self {
            interactive: true,
            locked: false,
            network: true,
        }
    }

    pub fn locked() -> Self {
        Self {
            interactive: true,
            locked: true,
            network: true,
        }
    }

    pub fn offline() -> Self {
        Self {
            interactive: true,
            locked: false,
            network: false,
        }
    }

    /// Whether a job of `kind` may run in this session.
    pub fn accepts(&self, kind: JobKind) -> bool {
        if kind.requires_interactive_session() && (!self.interactive || self.locked) {
            return false;
        }
        self.network
    }

    /// The parking state to record when a job cannot run now.
    pub fn park_status(&self, kind: JobKind) -> OccurrenceStatus {
        if kind.requires_interactive_session() && (!self.interactive || self.locked) {
            OccurrenceStatus::WaitingInteractiveSession
        } else if !self.network {
            OccurrenceStatus::WaitingNetwork
        } else {
            OccurrenceStatus::Parked
        }
    }
}

/// An occurrence that produced a real task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchedOccurrence {
    pub schedule_id: ScheduleId,
    pub scheduled_occurrence_utc_ms: i64,
    pub task_id: String,
    pub job_kind: JobKind,
    pub workflow_target: String,
    pub permissions_scope: Vec<String>,
    pub budget_ceiling: BudgetCeiling,
}

/// An occurrence that could not run and was parked with a reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParkedOccurrence {
    pub schedule_id: ScheduleId,
    pub scheduled_occurrence_utc_ms: i64,
    pub job_kind: JobKind,
    pub status: OccurrenceStatus,
    pub reason: String,
}

/// An occurrence that was skipped because the host missed its window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissedOccurrence {
    pub schedule_id: ScheduleId,
    pub scheduled_occurrence_utc_ms: i64,
}

/// Everything one scan produced.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScheduleTick {
    pub scanned_jobs: usize,
    pub dispatched: Vec<DispatchedOccurrence>,
    pub parked: Vec<ParkedOccurrence>,
    pub missed: Vec<MissedOccurrence>,
}

impl ScheduleTick {
    pub fn dispatched_count(&self) -> usize {
        self.dispatched.len()
    }
}

/// Durable scheduler over a [`ScheduleLedger`].
pub struct ScheduleEngine<L: ScheduleLedger> {
    ledger: L,
}

impl<L: ScheduleLedger> ScheduleEngine<L> {
    pub fn new(ledger: L) -> Self {
        Self { ledger }
    }

    pub fn ledger(&self) -> &L {
        &self.ledger
    }

    /// Persist a job, computing its first `next_run_at` when unset.
    pub fn register_job(
        &self,
        mut job: ScheduledJob,
        now_ms: i64,
    ) -> Result<ScheduledJob, ScheduleError> {
        if job.next_run_at_ms.is_none() {
            job.next_run_at_ms = job.trigger.first_occurrence_at_or_after(now_ms);
        }
        self.ledger.put_job(&job)?;
        Ok(job)
    }

    pub fn set_enabled(&self, id: &ScheduleId, enabled: bool) -> Result<(), ScheduleError> {
        self.ledger.set_job_enabled(id, enabled)
    }

    pub fn job(&self, id: &ScheduleId) -> Result<Option<ScheduledJob>, ScheduleError> {
        self.ledger.job(id)
    }

    /// Advance every enabled job to `now_ms`.
    pub fn scan(
        &self,
        now_ms: i64,
        session: SessionAvailability,
    ) -> Result<ScheduleTick, ScheduleError> {
        let mut tick = ScheduleTick::default();
        for job in self.ledger.jobs()? {
            if !job.enabled {
                continue;
            }
            tick.scanned_jobs += 1;
            self.retry_parked(&job, now_ms, session, &mut tick)?;
            self.process_due(&job, now_ms, session, &mut tick)?;
        }
        Ok(tick)
    }

    fn retry_parked(
        &self,
        job: &ScheduledJob,
        now_ms: i64,
        session: SessionAvailability,
        tick: &mut ScheduleTick,
    ) -> Result<(), ScheduleError> {
        for record in self.ledger.occurrences(&job.id)? {
            if !record.status.is_retryable() {
                continue;
            }
            if record.retry_at_ms.is_some_and(|retry_at| now_ms < retry_at) {
                continue;
            }
            if !session.accepts(job.job_kind) {
                let status = session.park_status(job.job_kind);
                tick.parked.push(ParkedOccurrence {
                    schedule_id: job.id.clone(),
                    scheduled_occurrence_utc_ms: record.scheduled_occurrence_utc_ms,
                    job_kind: job.job_kind,
                    status,
                    reason: reason_for(status).to_string(),
                });
                continue;
            }
            let task_id = task_id_for(&job.id, record.scheduled_occurrence_utc_ms);
            let mut updated = record.clone();
            updated.status = OccurrenceStatus::Dispatched;
            updated.task_id = Some(task_id.clone());
            updated.reason = None;
            updated.retry_at_ms = None;
            updated.updated_at_ms = now_ms;
            self.ledger.update_occurrence(&updated)?;
            tick.dispatched.push(dispatch_of(
                job,
                record.scheduled_occurrence_utc_ms,
                task_id,
            ));
        }
        Ok(())
    }

    fn process_due(
        &self,
        job: &ScheduledJob,
        now_ms: i64,
        session: SessionAvailability,
        tick: &mut ScheduleTick,
    ) -> Result<(), ScheduleError> {
        let Some(cursor) = job.next_run_at_ms else {
            return Ok(());
        };
        let due = job
            .trigger
            .occurrences_in(cursor.saturating_sub(1), now_ms);
        if due.is_empty() {
            return Ok(());
        }

        let (dispatch_ms, missed_ms) = classify(job, &due);
        for occurrence_ms in &missed_ms {
            let record =
                OccurrenceRecord::for_job(job, *occurrence_ms, OccurrenceStatus::Missed, now_ms);
            if self.ledger.record_occurrence(&record)? == OccurrenceInsert::Inserted {
                tick.missed.push(MissedOccurrence {
                    schedule_id: job.id.clone(),
                    scheduled_occurrence_utc_ms: *occurrence_ms,
                });
            }
        }

        let mut last_dispatched = None;
        for occurrence_ms in &dispatch_ms {
            if let Some(existing) = self.ledger.occurrence(&job.id, *occurrence_ms)? {
                if existing.status.is_terminal() {
                    continue;
                }
            }
            if !session.accepts(job.job_kind) {
                let status = session.park_status(job.job_kind);
                let record = OccurrenceRecord::for_job(job, *occurrence_ms, status, now_ms)
                    .with_reason(reason_for(status));
                match self.ledger.record_occurrence(&record)? {
                    OccurrenceInsert::Inserted => {}
                    OccurrenceInsert::Duplicate => self.ledger.update_occurrence(&record)?,
                }
                tick.parked.push(ParkedOccurrence {
                    schedule_id: job.id.clone(),
                    scheduled_occurrence_utc_ms: *occurrence_ms,
                    job_kind: job.job_kind,
                    status,
                    reason: reason_for(status).to_string(),
                });
                continue;
            }

            let task_id = task_id_for(&job.id, *occurrence_ms);
            let record = OccurrenceRecord::dispatched(job, *occurrence_ms, task_id.clone(), now_ms);
            match self.ledger.record_occurrence(&record)? {
                OccurrenceInsert::Inserted => {}
                OccurrenceInsert::Duplicate => continue,
            }
            last_dispatched = Some(*occurrence_ms);
            tick.dispatched.push(dispatch_of(job, *occurrence_ms, task_id));
        }

        let next_run = job.trigger.next_after(now_ms);
        self.ledger
            .update_job_run_times(&job.id, last_dispatched, next_run)?;
        Ok(())
    }
}

fn classify(job: &ScheduledJob, due: &[i64]) -> (Vec<i64>, Vec<i64>) {
    if due.len() <= 1 {
        return (due.to_vec(), Vec::new());
    }
    match job.missed_run_policy {
        MissedRunPolicy::RunLatestOnce => {
            let latest = due.len() - 1;
            (vec![due[latest]], due[..latest].to_vec())
        }
        MissedRunPolicy::SkipAllMissed => (Vec::new(), due.to_vec()),
    }
}

fn dispatch_of(job: &ScheduledJob, occurrence_ms: i64, task_id: String) -> DispatchedOccurrence {
    DispatchedOccurrence {
        schedule_id: job.id.clone(),
        scheduled_occurrence_utc_ms: occurrence_ms,
        task_id,
        job_kind: job.job_kind,
        workflow_target: job.workflow_target.clone(),
        permissions_scope: job.permissions_scope.clone(),
        budget_ceiling: job.budget_ceiling.clone(),
    }
}

fn reason_for(status: OccurrenceStatus) -> &'static str {
    match status {
        OccurrenceStatus::WaitingInteractiveSession => {
            "desktop session is locked; GUI input automation is parked"
        }
        OccurrenceStatus::WaitingNetwork => "network is unreachable",
        OccurrenceStatus::WaitingQuota => "provider quota window has not reset",
        _ => "job is parked",
    }
}
