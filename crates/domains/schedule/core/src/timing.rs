//! When a schedule is due: the first slot, the slot after one that fired, and
//! whether a slot is a catch-up.

use windagent_clock::cron;
use windagent_schedule_api::{Schedule, ScheduleTrigger};

use crate::ScheduleError;

/// Whether the trigger and the limits of a schedule make sense.
pub fn validate(schedule: &Schedule) -> Result<(), ScheduleError> {
    match &schedule.trigger {
        ScheduleTrigger::Every { every_seconds } if every_seconds.get() < 60 => {
            return Err(ScheduleError::InvalidParams(
                "every interval must be at least 60 seconds".to_string(),
            ));
        }
        ScheduleTrigger::Cron { expr, timezone } => {
            cron::CronExpr::parse(expr).map_err(|e| ScheduleError::InvalidParams(e.0))?;
            cron::time_zone(timezone.as_deref()).map_err(|e| ScheduleError::InvalidParams(e.0))?;
        }
        _ => {}
    }
    for ceiling in [
        schedule.per_run_max_turns,
        schedule.per_run_max_tokens,
        schedule.per_run_timeout_secs,
    ]
    .into_iter()
    .flatten()
    {
        if ceiling.get() == 0 {
            return Err(ScheduleError::InvalidParams(
                "per-run ceilings must be positive".to_string(),
            ));
        }
    }
    Ok(())
}

pub fn first_due(trigger: &ScheduleTrigger, now_ms: i64) -> Result<Option<i64>, ScheduleError> {
    match trigger {
        ScheduleTrigger::At { at_ms } => Ok(Some(i64::try_from(at_ms.get()).unwrap_or(i64::MAX))),
        ScheduleTrigger::Every { every_seconds } => {
            Ok(now_ms.checked_add(i64::try_from(every_seconds.get() * 1_000).unwrap_or(i64::MAX)))
        }
        ScheduleTrigger::Cron { expr, timezone } => {
            let expr =
                cron::CronExpr::parse(expr).map_err(|e| ScheduleError::InvalidParams(e.0))?;
            let tz = cron::time_zone(timezone.as_deref())
                .map_err(|e| ScheduleError::InvalidParams(e.0))?;
            match cron::next_after(&expr, &tz, now_ms) {
                Some(next) => Ok(Some(next)),
                None => Err(ScheduleError::InvalidParams(
                    "cron expression never fires".to_string(),
                )),
            }
        }
    }
}

/// Next due slot after a slot that just fired at `fired_ms`, evaluated at
/// `now_ms`: missed slots collapse into the first slot after now.
pub(crate) fn next_due(
    trigger: &ScheduleTrigger,
    fired_ms: i64,
    now_ms: i64,
) -> Result<Option<i64>, ScheduleError> {
    match trigger {
        ScheduleTrigger::At { .. } => Ok(None),
        ScheduleTrigger::Every { every_seconds } => {
            let step = i64::try_from(every_seconds.get() * 1_000).unwrap_or(i64::MAX);
            if step <= 0 {
                return Ok(None);
            }
            let skip = if now_ms < fired_ms {
                0
            } else {
                (now_ms - fired_ms) / step
            };
            Ok(fired_ms.checked_add((skip + 1).saturating_mul(step)))
        }
        ScheduleTrigger::Cron { expr, timezone } => {
            let expr =
                cron::CronExpr::parse(expr).map_err(|e| ScheduleError::InvalidParams(e.0))?;
            let tz = cron::time_zone(timezone.as_deref())
                .map_err(|e| ScheduleError::InvalidParams(e.0))?;
            Ok(cron::next_after(&expr, &tz, now_ms))
        }
    }
}

/// A fired slot is a catch-up when the following slot is already due too,
/// i.e. at least one whole occurrence was missed (sleep/quit/off period).
pub(crate) fn is_catch_up(trigger: &ScheduleTrigger, fired_ms: i64, now_ms: i64) -> bool {
    match trigger {
        ScheduleTrigger::At { .. } => false,
        ScheduleTrigger::Every { every_seconds } => {
            let step = i64::try_from(every_seconds.get() * 1_000).unwrap_or(i64::MAX);
            step > 0 && fired_ms + step <= now_ms
        }
        ScheduleTrigger::Cron { expr, timezone } => {
            let (Ok(expr), Ok(tz)) = (
                cron::CronExpr::parse(expr),
                cron::time_zone(timezone.as_deref()),
            ) else {
                return false;
            };
            cron::next_after(&expr, &tz, fired_ms).is_some_and(|next| next <= now_ms)
        }
    }
}
