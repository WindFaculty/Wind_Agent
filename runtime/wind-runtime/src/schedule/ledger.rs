//! Durable schedule ledger: jobs and occurrences behind a dedupe key.
//!
//! The engine never touches bytes: it calls [`ScheduleLedger`]. The in-memory
//! implementation is for pure planner tests; [`DurableScheduleLedger`] replaces
//! the whole ledger atomically after every mutation so a host restart re-reads
//! the same `(schedule_id, scheduled_occurrence_utc_ms)` dedupe decisions.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::error::ScheduleError;
use super::job::{occurrence_key, OccurrenceRecord, ScheduleId, ScheduledJob};

/// Result of recording an occurrence against the dedupe key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OccurrenceInsert {
    /// The occurrence was not present and is now persisted.
    Inserted,
    /// `(schedule_id, scheduled_occurrence_utc_ms)` already existed.
    Duplicate,
}

/// Persistence contract for schedules and occurrences.
pub trait ScheduleLedger: Send + Sync {
    fn put_job(&self, job: &ScheduledJob) -> Result<(), ScheduleError>;
    fn job(&self, id: &ScheduleId) -> Result<Option<ScheduledJob>, ScheduleError>;
    fn jobs(&self) -> Result<Vec<ScheduledJob>, ScheduleError>;
    fn set_job_enabled(&self, id: &ScheduleId, enabled: bool) -> Result<(), ScheduleError>;
    fn update_job_run_times(
        &self,
        id: &ScheduleId,
        last_run_at_ms: Option<i64>,
        next_run_at_ms: Option<i64>,
    ) -> Result<(), ScheduleError>;
    fn record_occurrence(
        &self,
        record: &OccurrenceRecord,
    ) -> Result<OccurrenceInsert, ScheduleError>;
    fn update_occurrence(&self, record: &OccurrenceRecord) -> Result<(), ScheduleError>;
    fn occurrence(
        &self,
        schedule_id: &ScheduleId,
        occurrence_ms: i64,
    ) -> Result<Option<OccurrenceRecord>, ScheduleError>;
    fn occurrences(&self, schedule_id: &ScheduleId)
        -> Result<Vec<OccurrenceRecord>, ScheduleError>;
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct LedgerState {
    jobs: BTreeMap<String, ScheduledJob>,
    occurrences: BTreeMap<String, OccurrenceRecord>,
}

/// Shared ledger mechanics used by both implementations.
struct LedgerCore {
    state: Mutex<LedgerState>,
    path: Option<PathBuf>,
}

impl LedgerCore {
    fn new(state: LedgerState, path: Option<PathBuf>) -> Self {
        Self {
            state: Mutex::new(state),
            path,
        }
    }

    fn read<T>(
        &self,
        work: impl FnOnce(&LedgerState) -> Result<T, ScheduleError>,
    ) -> Result<T, ScheduleError> {
        let guard = self
            .state
            .lock()
            .map_err(|_| ScheduleError::Ledger("ledger lock poisoned".to_string()))?;
        work(&guard)
    }

    fn write<T>(
        &self,
        work: impl FnOnce(&mut LedgerState) -> Result<T, ScheduleError>,
    ) -> Result<T, ScheduleError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| ScheduleError::Ledger("ledger lock poisoned".to_string()))?;
        let result = work(&mut guard)?;
        self.persist(&guard)?;
        Ok(result)
    }

    fn persist(&self, state: &LedgerState) -> Result<(), ScheduleError> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let json = serde_json::to_string_pretty(state)
            .map_err(|error| ScheduleError::Json(error.to_string()))?;
        wind_platform::filesystem::write_atomic(path, json.as_bytes())
            .map_err(|error| ScheduleError::Ledger(error.to_string()))
    }

    fn put_job(&self, job: &ScheduledJob) -> Result<(), ScheduleError> {
        self.write(|state| {
            state.jobs.insert(job.id.as_str().to_string(), job.clone());
            Ok(())
        })
    }

    fn job(&self, id: &ScheduleId) -> Result<Option<ScheduledJob>, ScheduleError> {
        self.read(|state| Ok(state.jobs.get(id.as_str()).cloned()))
    }

    fn jobs(&self) -> Result<Vec<ScheduledJob>, ScheduleError> {
        self.read(|state| Ok(state.jobs.values().cloned().collect()))
    }

    fn set_job_enabled(&self, id: &ScheduleId, enabled: bool) -> Result<(), ScheduleError> {
        self.write(|state| {
            let job = state
                .jobs
                .get_mut(id.as_str())
                .ok_or_else(|| ScheduleError::NotFound(id.as_str().to_string()))?;
            job.enabled = enabled;
            Ok(())
        })
    }

    fn update_job_run_times(
        &self,
        id: &ScheduleId,
        last_run_at_ms: Option<i64>,
        next_run_at_ms: Option<i64>,
    ) -> Result<(), ScheduleError> {
        self.write(|state| {
            let job = state
                .jobs
                .get_mut(id.as_str())
                .ok_or_else(|| ScheduleError::NotFound(id.as_str().to_string()))?;
            if last_run_at_ms.is_some() {
                job.last_run_at_ms = last_run_at_ms;
            }
            job.next_run_at_ms = next_run_at_ms;
            Ok(())
        })
    }

    fn record_occurrence(
        &self,
        record: &OccurrenceRecord,
    ) -> Result<OccurrenceInsert, ScheduleError> {
        self.write(|state| {
            let key = occurrence_key(&record.schedule_id, record.scheduled_occurrence_utc_ms);
            if state.occurrences.contains_key(&key) {
                return Ok(OccurrenceInsert::Duplicate);
            }
            state.occurrences.insert(key, record.clone());
            Ok(OccurrenceInsert::Inserted)
        })
    }

    fn update_occurrence(&self, record: &OccurrenceRecord) -> Result<(), ScheduleError> {
        self.write(|state| {
            let key = occurrence_key(&record.schedule_id, record.scheduled_occurrence_utc_ms);
            state.occurrences.insert(key, record.clone());
            Ok(())
        })
    }

    fn occurrence(
        &self,
        schedule_id: &ScheduleId,
        occurrence_ms: i64,
    ) -> Result<Option<OccurrenceRecord>, ScheduleError> {
        self.read(|state| {
            Ok(state
                .occurrences
                .get(&occurrence_key(schedule_id, occurrence_ms))
                .cloned())
        })
    }

    fn occurrences(
        &self,
        schedule_id: &ScheduleId,
    ) -> Result<Vec<OccurrenceRecord>, ScheduleError> {
        self.read(|state| {
            let mut records: Vec<OccurrenceRecord> = state
                .occurrences
                .values()
                .filter(|record| &record.schedule_id == schedule_id)
                .cloned()
                .collect();
            records.sort_by_key(|record| record.scheduled_occurrence_utc_ms);
            Ok(records)
        })
    }
}

macro_rules! impl_schedule_ledger {
    ($ty:ty, $core:ident) => {
        impl ScheduleLedger for $ty {
            fn put_job(&self, job: &ScheduledJob) -> Result<(), ScheduleError> {
                self.$core.put_job(job)
            }
            fn job(&self, id: &ScheduleId) -> Result<Option<ScheduledJob>, ScheduleError> {
                self.$core.job(id)
            }
            fn jobs(&self) -> Result<Vec<ScheduledJob>, ScheduleError> {
                self.$core.jobs()
            }
            fn set_job_enabled(&self, id: &ScheduleId, enabled: bool) -> Result<(), ScheduleError> {
                self.$core.set_job_enabled(id, enabled)
            }
            fn update_job_run_times(
                &self,
                id: &ScheduleId,
                last_run_at_ms: Option<i64>,
                next_run_at_ms: Option<i64>,
            ) -> Result<(), ScheduleError> {
                self.$core
                    .update_job_run_times(id, last_run_at_ms, next_run_at_ms)
            }
            fn record_occurrence(
                &self,
                record: &OccurrenceRecord,
            ) -> Result<OccurrenceInsert, ScheduleError> {
                self.$core.record_occurrence(record)
            }
            fn update_occurrence(&self, record: &OccurrenceRecord) -> Result<(), ScheduleError> {
                self.$core.update_occurrence(record)
            }
            fn occurrence(
                &self,
                schedule_id: &ScheduleId,
                occurrence_ms: i64,
            ) -> Result<Option<OccurrenceRecord>, ScheduleError> {
                self.$core.occurrence(schedule_id, occurrence_ms)
            }
            fn occurrences(
                &self,
                schedule_id: &ScheduleId,
            ) -> Result<Vec<OccurrenceRecord>, ScheduleError> {
                self.$core.occurrences(schedule_id)
            }
        }
    };
}

/// Volatile ledger for deterministic planner tests.
pub struct MemoryScheduleLedger {
    core: LedgerCore,
}

impl Default for MemoryScheduleLedger {
    fn default() -> Self {
        Self {
            core: LedgerCore::new(LedgerState::default(), None),
        }
    }
}

impl MemoryScheduleLedger {
    pub fn new() -> Self {
        Self::default()
    }
}

impl_schedule_ledger!(MemoryScheduleLedger, core);

/// File-backed ledger; every mutation atomically replaces the ledger file.
pub struct DurableScheduleLedger {
    core: LedgerCore,
}

impl DurableScheduleLedger {
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, ScheduleError> {
        let path = path.into();
        let state = load_state(&path)?;
        Ok(Self {
            core: LedgerCore::new(state, Some(path)),
        })
    }

    pub fn path(&self) -> Option<&Path> {
        self.core.path.as_deref()
    }
}

impl_schedule_ledger!(DurableScheduleLedger, core);

fn load_state(path: &Path) -> Result<LedgerState, ScheduleError> {
    if !path.exists() {
        return Ok(LedgerState::default());
    }
    let text = std::fs::read_to_string(path).map_err(|error| ScheduleError::io(path, error))?;
    if text.trim().is_empty() {
        return Ok(LedgerState::default());
    }
    serde_json::from_str(&text).map_err(|error| ScheduleError::Json(error.to_string()))
}
