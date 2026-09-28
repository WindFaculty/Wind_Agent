//! Beta activation: bounded, health-checked and reversible (WA09.P4).
//!
//! The policy lives here; the driving does not. This module has **no production
//! caller** — its only consumer in the whole workspace is the system test
//! `tests/system/promotion/gates.rs`. Beta activation that actually runs is
//! `wind-supervisor`'s `RollbackManager` / `attempt_activation`, and the
//! crash-loop detector that watches a live process is
//! `wind_supervisor::health::CrashLoopDetector`, not [`CrashLoopDetector`]
//! below. Read this as the rule those callers are written against, and expect
//! their thresholds to differ where noted.
//!
//! The rule itself: a candidate is activated inside the beta zone only after
//! its health checks pass; a failing activation or a crash loop rolls back to
//! the last-good release. Work that is already running (a task, a capture
//! session) keeps its pinned release — see [`pins_preserved`], there is no hot
//! patch; new work picks up the new release.

use serde::{Deserialize, Serialize};
use wind_kernel::string_enum;

use crate::EvolutionError;

string_enum!(
    /// Health status of one activation probe.
    HealthStatus {
        Healthy => "HEALTHY",
        Unhealthy => "UNHEALTHY",
        Unknown => "UNKNOWN",
    }
);

string_enum!(
    /// Kinds of work that hold a pinned release.
    WorkKind {
        Task => "TASK",
        Capture => "CAPTURE",
        Session => "SESSION",
    }
);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HealthCheck {
    pub name: String,
    pub status: HealthStatus,
    pub detail: String,
}

impl HealthCheck {
    pub fn healthy(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            status: HealthStatus::Healthy,
            detail: String::new(),
        }
    }

    pub fn unhealthy(name: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            status: HealthStatus::Unhealthy,
            detail: detail.into(),
        }
    }
}

/// A request to activate a candidate in the beta channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActivationRequest {
    pub candidate_id: String,
    pub digest: String,
    /// Only the beta channel is accepted here; stable promotion is separate.
    pub channel: String,
    pub health_checks: Vec<HealthCheck>,
}

/// Work that is currently running and must keep its pinned release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedWork {
    pub work_id: String,
    pub kind: WorkKind,
    pub pinned_release_digest: String,
}

/// A hot-patch is a forbidden outcome; callers must see an empty list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinReport {
    pub preserved: Vec<String>,
    pub hot_patched: Vec<String>,
    pub note: String,
}

impl PinReport {
    pub fn hot_patch_free(&self) -> bool {
        self.hot_patched.is_empty()
    }
}

/// Running work keeps its pinned release; activation only affects new work.
pub fn pins_preserved(work: &[PinnedWork]) -> PinReport {
    PinReport {
        preserved: work.iter().map(|item| item.work_id.clone()).collect(),
        hot_patched: Vec::new(),
        note: "running work keeps its pinned release; no hot patch".to_string(),
    }
}

/// Result of one activation attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActivationOutcome {
    pub candidate_id: String,
    pub release_digest: String,
    pub activated: bool,
    pub rolled_back: bool,
    pub last_good_digest: Option<String>,
    pub reason: String,
    pub pin_report: PinReport,
}

/// Detects a restart storm inside a rolling window.
///
/// NOT THE SAME TYPE as `wind_supervisor::health::CrashLoopDetector`
/// (`apps/supervisor/src/health.rs`). The two share a name and disagree by one
/// unit at the boundary, on purpose:
///
/// | crashes in window | this crate (`max_crashes`) | supervisor (`max_restarts`) |
/// |---|---|---|
/// | exactly `max`   | not a loop (`>`)          | a loop (`>=`)               |
///
/// This one tolerates `max_crashes` crashes and trips on the next; the
/// supervisor's gives up at `max_restarts`. The difference is pinned by
/// `the_crash_loop_threshold_is_exclusive_and_window_bounded` below, so it is a
/// checked difference rather than a drift. If you are looking for the detector
/// that actually guards the running process, that is the supervisor's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrashLoopDetector {
    pub window_ms: u64,
    pub max_crashes: u32,
}

impl CrashLoopDetector {
    pub const fn new(window_ms: u64, max_crashes: u32) -> Self {
        Self {
            window_ms,
            max_crashes,
        }
    }

    /// `true` when more than `max_crashes` crashes happened inside the window.
    pub fn is_looping(&self, crashes: &[u64], now_ms: u64) -> bool {
        let recent = crashes
            .iter()
            .filter(|at| now_ms.saturating_sub(**at) <= self.window_ms)
            .count();
        recent > self.max_crashes as usize
    }
}

/// Owns the beta release selection and its crash history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BetaController {
    pub active_digest: Option<String>,
    pub last_good_digest: Option<String>,
    pub crashes: Vec<u64>,
    pub detector: CrashLoopDetector,
}

impl BetaController {
    pub fn new(last_good_digest: Option<String>, detector: CrashLoopDetector) -> Self {
        Self {
            active_digest: last_good_digest.clone(),
            last_good_digest,
            crashes: Vec::new(),
            detector,
        }
    }

    /// Try to activate a beta candidate. A failed health check or a crash loop
    /// refuses activation and rolls back to the last-good release. `work` is the
    /// running work that must keep its pinned release; the returned
    /// [`PinReport`] proves nothing was hot-patched.
    pub fn activate(
        &mut self,
        request: &ActivationRequest,
        work: &[PinnedWork],
        at_ms: u64,
    ) -> ActivationOutcome {
        if request.channel != "beta" {
            return self.rollback_with_work(
                format!(
                    "activation channel {:?} is not the beta channel",
                    request.channel
                ),
                work,
            );
        }
        if request.digest.trim().is_empty() {
            return self.rollback_with_work("activation digest is empty".to_string(), work);
        }
        let unhealthy: Vec<&HealthCheck> = request
            .health_checks
            .iter()
            .filter(|check| check.status != HealthStatus::Healthy)
            .collect();
        if !unhealthy.is_empty() {
            let names: Vec<&str> = unhealthy.iter().map(|check| check.name.as_str()).collect();
            return self.rollback_with_work(
                format!("unhealthy at activation: {}", names.join(", ")),
                work,
            );
        }
        if self.detector.is_looping(&self.crashes, at_ms) {
            return self.rollback_with_work("crash loop detected".to_string(), work);
        }
        self.active_digest = Some(request.digest.clone());
        ActivationOutcome {
            candidate_id: request.candidate_id.clone(),
            release_digest: request.digest.clone(),
            activated: true,
            rolled_back: false,
            last_good_digest: self.last_good_digest.clone(),
            reason: "health checks passed".to_string(),
            pin_report: pins_preserved(work),
        }
    }

    fn rollback_with_work(&mut self, reason: String, work: &[PinnedWork]) -> ActivationOutcome {
        let mut outcome = self.rollback(reason);
        outcome.pin_report = pins_preserved(work);
        outcome
    }

    pub fn record_crash(&mut self, at_ms: u64) {
        self.crashes.push(at_ms);
    }

    /// Restore the last-good release; the active digest becomes last-good.
    pub fn rollback(&mut self, reason: String) -> ActivationOutcome {
        self.active_digest = self.last_good_digest.clone();
        ActivationOutcome {
            candidate_id: String::new(),
            release_digest: self
                .last_good_digest
                .clone()
                .unwrap_or_else(|| "none".to_string()),
            activated: false,
            rolled_back: true,
            last_good_digest: self.last_good_digest.clone(),
            reason,
            pin_report: pins_preserved(&[]),
        }
    }

    /// Confirm activation and remember the previous release as last-good.
    pub fn commit(&mut self, previous_digest: String) {
        self.last_good_digest = Some(previous_digest);
        self.crashes.clear();
    }
}

/// Reject a candidate digest that does not match the expected bundle.
pub fn verify_digest(expected: &str, actual: &str) -> Result<(), EvolutionError> {
    if expected == actual {
        Ok(())
    } else {
        Err(EvolutionError::DigestMismatch {
            subject: "activation".to_string(),
            expected: expected.to_string(),
            actual: actual.to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_crash_loop_threshold_is_exclusive_and_window_bounded() {
        // Pins the exact boundary so the divergence from the supervisor's
        // `>=`-based detector is a documented, checked difference rather than
        // an accident. See the cross-reference on `CrashLoopDetector`.
        let detector = CrashLoopDetector::new(100, 2);
        assert!(
            !detector.is_looping(&[10, 20], 30),
            "exactly max_crashes crashes is tolerated here"
        );
        assert!(
            detector.is_looping(&[10, 20, 30], 30),
            "more than max_crashes crashes is a loop here"
        );
        assert!(
            !detector.is_looping(&[10, 20], 500),
            "crashes older than the window do not count"
        );
        assert!(
            !detector.is_looping(&[399, 450, 500], 500),
            "a crash one millisecond older than the window does not count"
        );
        assert!(
            detector.is_looping(&[400, 450, 500], 500),
            "a crash exactly window_ms old still counts"
        );
    }

    #[test]
    fn a_failed_health_check_rolls_back_to_last_good() {
        let mut controller = BetaController::new(
            Some("sha256:last-good".to_string()),
            CrashLoopDetector::new(1000, 2),
        );
        let request = ActivationRequest {
            candidate_id: "c1".to_string(),
            digest: "sha256:c1".to_string(),
            channel: "beta".to_string(),
            health_checks: vec![HealthCheck::unhealthy("router", "timeout")],
        };
        let outcome = controller.activate(&request, &[], 10);
        assert!(!outcome.activated);
        assert!(outcome.rolled_back);
        assert_eq!(
            controller.active_digest.as_deref(),
            Some("sha256:last-good")
        );
    }

    #[test]
    fn a_crash_loop_blocks_activation() {
        let mut controller = BetaController::new(
            Some("sha256:last-good".to_string()),
            CrashLoopDetector::new(100, 1),
        );
        controller.record_crash(10);
        controller.record_crash(20);
        let request = ActivationRequest {
            candidate_id: "c1".to_string(),
            digest: "sha256:c1".to_string(),
            channel: "beta".to_string(),
            health_checks: vec![HealthCheck::healthy("router")],
        };
        let outcome = controller.activate(&request, &[], 30);
        assert!(!outcome.activated);
        assert!(outcome.reason.contains("crash loop"));
    }
}
