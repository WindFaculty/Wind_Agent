//! Retention policy for durable request data (ADR-017 Phase 2 §4).
//!
//! Terminal request rows (with their attempt and event rows) are operational
//! diagnostics, not permanent records. This policy bounds the store by age and
//! by count; **non-terminal requests are never pruned**. Pruning runs on service
//! startup, periodically from the binary and on demand through
//! `POST /v1/admin/prune` / `wind router prune`.

use serde::{Deserialize, Serialize};

use wind_model::domain::Timestamp;

/// Age/count bounds for terminal requests. Both bounds are optional so an
/// operator can keep data indefinitely by declaring both `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RetentionPolicy {
    /// Delete terminal requests last updated more than this many milliseconds
    /// ago. `None` disables the age bound.
    pub terminal_retention_ms: Option<u64>,
    /// Keep at most this many terminal requests (newest by creation first);
    /// older ones are deleted even inside the age window. `None` disables the
    /// count bound.
    pub max_terminal_requests: Option<usize>,
    /// Periodic prune cadence used by the `wind-router` binary.
    pub prune_interval_ms: u64,
}

impl Default for RetentionPolicy {
    fn default() -> Self {
        Self {
            terminal_retention_ms: Some(30 * 24 * 60 * 60 * 1_000),
            max_terminal_requests: Some(50_000),
            prune_interval_ms: 60 * 60 * 1_000,
        }
    }
}

impl RetentionPolicy {
    /// Explicitly keep every terminal request forever.
    pub const fn disabled() -> Self {
        Self {
            terminal_retention_ms: None,
            max_terminal_requests: None,
            prune_interval_ms: 60 * 60 * 1_000,
        }
    }

    pub const fn is_enabled(&self) -> bool {
        self.terminal_retention_ms.is_some() || self.max_terminal_requests.is_some()
    }

    /// Resolve the prune call parameters against `now`: the age threshold and
    /// the count cap.
    pub fn bounds(&self, now: Timestamp) -> (Option<Timestamp>, Option<usize>) {
        let threshold = self.terminal_retention_ms.map(|ms| {
            let delta = -(ms.min(i64::MAX as u64) as i64);
            now.plus_millis(delta).unwrap_or_else(|| {
                Timestamp::parse("1970-01-01T00:00:00Z").expect("epoch parses")
            })
        });
        (threshold, self.max_terminal_requests)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_policy_bounds_age_and_count() {
        let policy = RetentionPolicy::default();
        assert!(policy.is_enabled());
        let now = Timestamp::parse("2026-09-17T12:00:00Z").unwrap();
        let (threshold, cap) = policy.bounds(now);
        assert_eq!(cap, Some(50_000));
        assert_eq!(
            threshold,
            Some(Timestamp::parse("2026-08-18T12:00:00Z").unwrap())
        );
    }

    #[test]
    fn disabled_policy_prunes_nothing() {
        let policy = RetentionPolicy::disabled();
        assert!(!policy.is_enabled());
        let (threshold, cap) = policy.bounds(Timestamp::now_utc());
        assert_eq!(threshold, None);
        assert_eq!(cap, None);
    }
}
