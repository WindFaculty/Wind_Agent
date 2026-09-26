//! Schedule domain vocabulary: jobs, triggers, occurrences and budget ceilings.
//!
//! These are pure data records. The engine decides *when* something is due and
//! the ledger decides *how* it is persisted; neither leaks into this module.

use serde::{Deserialize, Serialize};

use super::error::ScheduleError;

/// WindAgent default schedule timezone (§5.2).
pub const DEFAULT_TIMEZONE: &str = "Asia/Ho_Chi_Minh";

/// Upper bound for occurrences materialized in one scan window. A trigger whose
/// interval is tiny must never spin the engine forever.
pub const MAX_OCCURRENCES_PER_SCAN: usize = 4096;

/// Stable identifier of a scheduled job (`sch_...`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ScheduleId(String);

impl ScheduleId {
    pub fn new(value: impl Into<String>) -> Result<Self, ScheduleError> {
        let value = value.into();
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return Err(ScheduleError::InvalidId(value));
        }
        Ok(Self(trimmed.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for ScheduleId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// When a schedule fires. Occurrences are always derived from the trigger and
/// stored in UTC milliseconds; the timezone is presentation metadata only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TriggerSpec {
    /// Repeating trigger: `anchor_ms + k * every_ms` for `k >= 0`.
    Interval { every_ms: i64, anchor_ms: i64 },
    /// Single-shot trigger.
    Once { at_ms: i64 },
}

impl TriggerSpec {
    pub fn interval(every_ms: i64, anchor_ms: i64) -> Result<Self, ScheduleError> {
        if every_ms <= 0 {
            return Err(ScheduleError::InvalidTrigger(format!(
                "interval must be positive, got {every_ms}"
            )));
        }
        Ok(Self::Interval {
            every_ms,
            anchor_ms,
        })
    }

    pub fn once(at_ms: i64) -> Self {
        Self::Once { at_ms }
    }

    /// Smallest occurrence at or after `t_ms`.
    pub fn first_occurrence_at_or_after(&self, t_ms: i64) -> Option<i64> {
        match self {
            Self::Interval {
                every_ms,
                anchor_ms,
            } => {
                if t_ms <= *anchor_ms {
                    Some(*anchor_ms)
                } else {
                    let delta = t_ms - *anchor_ms;
                    let steps =
                        delta.div_euclid(*every_ms) + i64::from(delta.rem_euclid(*every_ms) != 0);
                    Some(*anchor_ms + steps * *every_ms)
                }
            }
            Self::Once { at_ms } => (t_ms <= *at_ms).then_some(*at_ms),
        }
    }

    /// Smallest occurrence strictly after `t_ms`.
    pub fn next_after(&self, t_ms: i64) -> Option<i64> {
        match self {
            Self::Interval { .. } => self.first_occurrence_at_or_after(t_ms.saturating_add(1)),
            Self::Once { at_ms } => (t_ms < *at_ms).then_some(*at_ms),
        }
    }

    /// Every occurrence in `(from_exclusive_ms, through_inclusive_ms]`.
    pub fn occurrences_in(&self, from_exclusive_ms: i64, through_inclusive_ms: i64) -> Vec<i64> {
        let mut occurrences = Vec::new();
        let mut cursor = from_exclusive_ms;
        while occurrences.len() < MAX_OCCURRENCES_PER_SCAN {
            let Some(occurrence) = self.next_after(cursor) else {
                break;
            };
            if occurrence > through_inclusive_ms {
                break;
            }
            occurrences.push(occurrence);
            cursor = occurrence;
        }
        occurrences
    }
}

/// What to do when the host was offline across several occurrences (§5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MissedRunPolicy {
    /// Dispatch only the most recent missed occurrence, mark the rest missed.
    RunLatestOnce,
    /// Mark every missed occurrence and wait for the next future one.
    SkipAllMissed,
}

impl MissedRunPolicy {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::RunLatestOnce => "RunLatestOnce",
            Self::SkipAllMissed => "SkipAllMissed",
        }
    }
}

/// Eligibility class of a job (§5.1 / WP08 §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobKind {
    /// Build, code analysis, headless render — runs without a desktop session.
    Headless,
    /// Needs an unlocked interactive desktop session to drive GUI input.
    InteractiveGui,
    /// Blender/Unreal-class heavy job that must not overlap another heavy job.
    GpuHeavy,
}

impl JobKind {
    pub fn requires_interactive_session(&self) -> bool {
        matches!(self, Self::InteractiveGui)
    }

    pub fn holds_gpu(&self) -> bool {
        matches!(self, Self::GpuHeavy)
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Headless => "Headless",
            Self::InteractiveGui => "InteractiveGui",
            Self::GpuHeavy => "GpuHeavy",
        }
    }
}

/// Pre-granted spending envelope carried by a scheduled job (§5.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetCeiling {
    pub spend_ceiling_micros: i64,
    pub deadline_ms: Option<i64>,
}

impl BudgetCeiling {
    pub fn unlimited() -> Self {
        Self {
            spend_ceiling_micros: i64::MAX,
            deadline_ms: None,
        }
    }

    pub fn usd(amount: f64) -> Self {
        let micros = (amount.max(0.0) * 1_000_000.0).round() as i64;
        Self {
            spend_ceiling_micros: micros,
            deadline_ms: None,
        }
    }

    pub fn within(&self, spent_micros: i64) -> bool {
        spent_micros <= self.spend_ceiling_micros
    }
}

/// A durable scheduled job (data contract §4.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledJob {
    pub id: ScheduleId,
    pub name: String,
    pub workflow_target: String,
    pub trigger: TriggerSpec,
    pub timezone: String,
    pub missed_run_policy: MissedRunPolicy,
    pub job_kind: JobKind,
    pub permissions_scope: Vec<String>,
    pub budget_ceiling: BudgetCeiling,
    pub enabled: bool,
    pub next_run_at_ms: Option<i64>,
    pub last_run_at_ms: Option<i64>,
}

impl ScheduledJob {
    pub fn new(
        id: ScheduleId,
        name: impl Into<String>,
        workflow_target: impl Into<String>,
        trigger: TriggerSpec,
    ) -> Self {
        Self {
            id,
            name: name.into(),
            workflow_target: workflow_target.into(),
            trigger,
            timezone: DEFAULT_TIMEZONE.to_string(),
            missed_run_policy: MissedRunPolicy::RunLatestOnce,
            job_kind: JobKind::Headless,
            permissions_scope: Vec::new(),
            budget_ceiling: BudgetCeiling::unlimited(),
            enabled: true,
            next_run_at_ms: None,
            last_run_at_ms: None,
        }
    }

    pub fn with_kind(mut self, job_kind: JobKind) -> Self {
        self.job_kind = job_kind;
        self
    }

    pub fn with_missed_run_policy(mut self, policy: MissedRunPolicy) -> Self {
        self.missed_run_policy = policy;
        self
    }

    pub fn with_timezone(mut self, timezone: impl Into<String>) -> Self {
        self.timezone = timezone.into();
        self
    }

    pub fn with_permissions_scope(mut self, scope: Vec<String>) -> Self {
        self.permissions_scope = scope;
        self
    }

    pub fn with_budget_ceiling(mut self, ceiling: BudgetCeiling) -> Self {
        self.budget_ceiling = ceiling;
        self
    }

    pub fn disabled(mut self) -> Self {
        self.enabled = false;
        self
    }
}

/// Lifecycle of one scheduled occurrence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OccurrenceStatus {
    /// A task was created for this occurrence.
    Dispatched,
    /// The occurrence was skipped because the host was offline (missed run).
    Missed,
    /// Explicitly skipped by policy (e.g. no-overlap).
    Skipped,
    /// Parked until an interactive desktop session is available.
    WaitingInteractiveSession,
    /// Parked until a provider quota/rate-limit window resets.
    WaitingQuota,
    /// Parked until the network is reachable.
    WaitingNetwork,
    /// Parked for another resource reason.
    Parked,
}

impl OccurrenceStatus {
    /// Terminal occurrences are never re-dispatched.
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Dispatched | Self::Missed | Self::Skipped)
    }

    /// Retryable occurrences are re-evaluated on later scans.
    pub fn is_retryable(&self) -> bool {
        !self.is_terminal()
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Dispatched => "Dispatched",
            Self::Missed => "Missed",
            Self::Skipped => "Skipped",
            Self::WaitingInteractiveSession => "WaitingInteractiveSession",
            Self::WaitingQuota => "WaitingQuota",
            Self::WaitingNetwork => "WaitingNetwork",
            Self::Parked => "Parked",
        }
    }
}

/// Durable record of one occurrence. `(schedule_id, scheduled_occurrence_utc_ms)`
/// is the dedupe key that survives a host restart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OccurrenceRecord {
    pub schedule_id: ScheduleId,
    pub scheduled_occurrence_utc_ms: i64,
    pub status: OccurrenceStatus,
    pub job_kind: JobKind,
    pub workflow_target: String,
    pub task_id: Option<String>,
    pub reason: Option<String>,
    pub retry_at_ms: Option<i64>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

impl OccurrenceRecord {
    pub fn for_job(
        job: &ScheduledJob,
        occurrence_ms: i64,
        status: OccurrenceStatus,
        now_ms: i64,
    ) -> Self {
        Self {
            schedule_id: job.id.clone(),
            scheduled_occurrence_utc_ms: occurrence_ms,
            status,
            job_kind: job.job_kind,
            workflow_target: job.workflow_target.clone(),
            task_id: None,
            reason: None,
            retry_at_ms: None,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        }
    }

    pub fn dispatched(
        job: &ScheduledJob,
        occurrence_ms: i64,
        task_id: impl Into<String>,
        now_ms: i64,
    ) -> Self {
        let mut record = Self::for_job(job, occurrence_ms, OccurrenceStatus::Dispatched, now_ms);
        record.task_id = Some(task_id.into());
        record
    }

    pub fn with_reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }

    pub fn with_retry_at(mut self, retry_at_ms: i64) -> Self {
        self.retry_at_ms = Some(retry_at_ms);
        self
    }
}

/// Deterministic task id for an occurrence; re-dispatching the same occurrence
/// can never mint a second id.
pub fn task_id_for(schedule_id: &ScheduleId, occurrence_ms: i64) -> String {
    format!("task-{}-{occurrence_ms}", schedule_id.as_str())
}

/// Stable ledger key for an occurrence record.
pub fn occurrence_key(schedule_id: &ScheduleId, occurrence_ms: i64) -> String {
    format!("{}\u{1f}{occurrence_ms}", schedule_id.as_str())
}
