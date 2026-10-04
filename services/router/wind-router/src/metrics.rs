//! Router observability: process counters and Prometheus exposition (Phase 7
//! hardening).
//!
//! The service already emits canonical events, structured logs and health
//! endpoints. This module adds the metrics surface operators asked for: request
//! outcomes, physical attempts, typed timeouts, abandoned workers and the live
//! gauges (transport slots, waiters, queue occupancy) exposed at `GET /metrics`
//! in Prometheus text format. Counters are process-wide atomics; gauges are
//! sampled from the scheduler and the durable store at scrape time.

use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;

use crate::timeout::TimeoutKind;

/// Live gauge values sampled at scrape time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct MetricsGauges {
    /// Transport slots currently held by running (or abandoned) workers.
    pub transport_in_flight: u64,
    /// Logical requests queued for a transport turn.
    pub transport_waiters: u64,
    /// Configured transport ceiling (`DispatchPolicy::max_transport_slots`).
    pub transport_capacity: u64,
    /// Non-terminal logical requests in the durable store (queue occupancy).
    pub active_requests: u64,
}

/// Process-wide counters. Cheap to clone-share behind an `Arc`.
#[derive(Debug, Default)]
pub struct RouterMetrics {
    requests_submitted: AtomicU64,
    idempotent_replays: AtomicU64,
    requests_rejected_full: AtomicU64,
    requests_succeeded: AtomicU64,
    requests_failed: AtomicU64,
    requests_cancelled: AtomicU64,
    requests_expired: AtomicU64,
    attempts_opened: AtomicU64,
    attempts_unknown: AtomicU64,
    /// Physical attempts whose durable terminal outcome landed in
    /// `router_attempts` (P3.1 observed-vs-persisted).
    ///
    /// Paired with `attempts_opened`, never divided by it: the ratio
    /// `persisted / opened` reads `0.0` both when every write failed and when
    /// no attempt was ever opened, and those are different facts. A reviewer
    /// compares the two counters; the pair keeps a real zero distinct from an
    /// absent one.
    attempts_persisted: AtomicU64,
    /// Durable attempt writes that returned an error.
    ///
    /// Incremented at the single choke point every attempt write passes
    /// through, so a store that starts failing is visible instead of silent.
    attempt_persist_failed: AtomicU64,
    timeouts: [AtomicU64; 6],
    abandoned_workers_total: AtomicU64,
    abandoned_workers_active: AtomicU64,
}

impl RouterMetrics {
    fn inc(counter: &AtomicU64) {
        counter.fetch_add(1, Ordering::Relaxed);
    }

    pub fn request_submitted(&self) {
        Self::inc(&self.requests_submitted);
    }

    pub fn idempotent_replay(&self) {
        Self::inc(&self.idempotent_replays);
    }

    pub fn request_rejected_full(&self) {
        Self::inc(&self.requests_rejected_full);
    }

    pub fn request_succeeded(&self) {
        Self::inc(&self.requests_succeeded);
    }

    pub fn request_failed(&self) {
        Self::inc(&self.requests_failed);
    }

    pub fn request_cancelled(&self) {
        Self::inc(&self.requests_cancelled);
    }

    pub fn request_expired(&self) {
        Self::inc(&self.requests_expired);
    }

    pub fn attempt_opened(&self) {
        Self::inc(&self.attempts_opened);
    }

    pub fn attempt_unknown(&self, count: u64) {
        self.attempts_unknown.fetch_add(count, Ordering::Relaxed);
    }

    /// A physical attempt's terminal outcome was written durably.
    pub fn attempt_persisted(&self) {
        Self::inc(&self.attempts_persisted);
    }

    /// A durable attempt write failed. The error still propagates to the
    /// caller; this counter exists so the failure is also countable.
    pub fn attempt_persist_failed(&self) {
        Self::inc(&self.attempt_persist_failed);
    }

    /// Record one typed timeout stop (`QueueTimeout` … `LogicalDeadlineExceeded`).
    pub fn timeout(&self, kind: TimeoutKind) {
        let index = TimeoutKind::ALL
            .iter()
            .position(|candidate| *candidate == kind)
            .unwrap_or(0);
        Self::inc(&self.timeouts[index]);
    }

    /// A worker ignored cancellation past the cleanup grace and keeps its slot.
    pub fn abandoned_worker_started(&self) {
        Self::inc(&self.abandoned_workers_total);
        self.abandoned_workers_active
            .fetch_add(1, Ordering::Relaxed);
    }

    /// The abandoned worker finally returned; its slot is released.
    pub fn abandoned_worker_retired(&self) {
        self.abandoned_workers_active
            .fetch_sub(1, Ordering::Relaxed);
    }

    /// Abandoned workers that still hold their slot.
    pub fn abandoned_workers_active(&self) -> u64 {
        self.abandoned_workers_active.load(Ordering::Relaxed)
    }

    /// Merge counters with live gauges into one serializable snapshot.
    pub fn snapshot(&self, gauges: MetricsGauges) -> MetricsSnapshot {
        MetricsSnapshot {
            requests_submitted: self.requests_submitted.load(Ordering::Relaxed),
            idempotent_replays: self.idempotent_replays.load(Ordering::Relaxed),
            requests_rejected_full: self.requests_rejected_full.load(Ordering::Relaxed),
            requests_succeeded: self.requests_succeeded.load(Ordering::Relaxed),
            requests_failed: self.requests_failed.load(Ordering::Relaxed),
            requests_cancelled: self.requests_cancelled.load(Ordering::Relaxed),
            requests_expired: self.requests_expired.load(Ordering::Relaxed),
            attempts_opened: self.attempts_opened.load(Ordering::Relaxed),
            attempts_unknown: self.attempts_unknown.load(Ordering::Relaxed),
            attempts_persisted: self.attempts_persisted.load(Ordering::Relaxed),
            attempt_persist_failed: self.attempt_persist_failed.load(Ordering::Relaxed),
            timeouts: std::array::from_fn(|index| self.timeouts[index].load(Ordering::Relaxed)),
            abandoned_workers_total: self.abandoned_workers_total.load(Ordering::Relaxed),
            abandoned_workers_active: self.abandoned_workers_active.load(Ordering::Relaxed),
            gauges,
        }
    }
}

/// Point-in-time metrics snapshot (JSON-friendly) with Prometheus rendering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MetricsSnapshot {
    pub requests_submitted: u64,
    pub idempotent_replays: u64,
    pub requests_rejected_full: u64,
    pub requests_succeeded: u64,
    pub requests_failed: u64,
    pub requests_cancelled: u64,
    pub requests_expired: u64,
    pub attempts_opened: u64,
    pub attempts_unknown: u64,
    /// Attempts whose terminal outcome landed durably (P3.1).
    pub attempts_persisted: u64,
    /// Durable attempt writes that returned an error (P3.1).
    pub attempt_persist_failed: u64,
    /// Counters indexed like [`TimeoutKind::ALL`].
    pub timeouts: [u64; 6],
    pub abandoned_workers_total: u64,
    pub abandoned_workers_active: u64,
    pub gauges: MetricsGauges,
}

impl MetricsSnapshot {
    /// Prometheus text exposition (version 0.0.4). Label values are quoted and
    /// the label set is fixed, so no escaping is required.
    pub fn to_prometheus(&self) -> String {
        let mut out = String::new();
        for (kind, count) in TimeoutKind::ALL.iter().zip(self.timeouts) {
            let _ = writeln!(
                out,
                "# HELP wind_router_timeouts_total Typed router timeout stops by kind.\n\
                 # TYPE wind_router_timeouts_total counter"
            );
            let _ = writeln!(
                out,
                "wind_router_timeouts_total{{kind=\"{}\"}} {}",
                kind.as_str(),
                count
            );
        }

        let _ = writeln!(
            out,
            "# HELP wind_router_requests_total Logical requests by outcome.\n\
             # TYPE wind_router_requests_total counter"
        );
        for (outcome, value) in [
            ("submitted", self.requests_submitted),
            ("succeeded", self.requests_succeeded),
            ("failed", self.requests_failed),
            ("cancelled", self.requests_cancelled),
            ("expired", self.requests_expired),
            ("rejected_queue_full", self.requests_rejected_full),
            ("idempotent_replays", self.idempotent_replays),
        ] {
            let _ = writeln!(
                out,
                "wind_router_requests_total{{outcome=\"{outcome}\"}} {value}"
            );
        }

        let _ = writeln!(
            out,
            "# HELP wind_router_attempts_total Physical provider attempts.\n\
             # TYPE wind_router_attempts_total counter"
        );
        let _ = writeln!(
            out,
            "wind_router_attempts_total{{outcome=\"opened\"}} {}",
            self.attempts_opened
        );
        let _ = writeln!(
            out,
            "wind_router_attempts_total{{outcome=\"unknown\"}} {}",
            self.attempts_unknown
        );
        // P3.1 observed vs persisted. Exported as two independent counters and
        // deliberately never as a ratio: persisted/opened renders 0.0 both when
        // every durable write failed and when no attempt was ever opened, and
        // collapsing those two states is exactly the 0-empty/0-real confusion
        // this row forbids.
        let _ = writeln!(
            out,
            "wind_router_attempts_total{{outcome=\"persisted\"}} {}",
            self.attempts_persisted
        );
        let _ = writeln!(
            out,
            "# HELP wind_router_attempt_persist_failed_total Durable attempt writes that returned an error.\n\
             # TYPE wind_router_attempt_persist_failed_total counter"
        );
        let _ = writeln!(
            out,
            "wind_router_attempt_persist_failed_total {}",
            self.attempt_persist_failed
        );

        let _ = writeln!(
            out,
            "# HELP wind_router_abandoned_workers_total Workers that ignored cancellation past the grace.\n\
             # TYPE wind_router_abandoned_workers_total counter"
        );
        let _ = writeln!(
            out,
            "wind_router_abandoned_workers_total {}",
            self.abandoned_workers_total
        );

        for (name, help, value) in [
            (
                "wind_router_transport_in_flight",
                "Transport slots held by running or abandoned workers.",
                self.gauges.transport_in_flight,
            ),
            (
                "wind_router_transport_waiters",
                "Logical requests queued for a transport turn.",
                self.gauges.transport_waiters,
            ),
            (
                "wind_router_transport_capacity",
                "Configured transport-slot ceiling.",
                self.gauges.transport_capacity,
            ),
            (
                "wind_router_active_requests",
                "Non-terminal logical requests in the durable store.",
                self.gauges.active_requests,
            ),
            (
                "wind_router_abandoned_workers",
                "Abandoned workers that still hold their slot.",
                self.abandoned_workers_active,
            ),
        ] {
            let _ = writeln!(out, "# HELP {name} {help}\n# TYPE {name} gauge");
            let _ = writeln!(out, "{name} {value}");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_counts_outcomes_and_timeouts() {
        let metrics = RouterMetrics::default();
        metrics.request_submitted();
        metrics.request_submitted();
        metrics.request_succeeded();
        metrics.request_failed();
        metrics.timeout(TimeoutKind::StreamIdleTimeout);
        metrics.timeout(TimeoutKind::StreamIdleTimeout);
        metrics.timeout(TimeoutKind::QueueTimeout);
        metrics.attempt_opened();
        metrics.attempt_unknown(3);
        metrics.abandoned_worker_started();

        let snapshot = metrics.snapshot(MetricsGauges {
            transport_in_flight: 1,
            transport_waiters: 2,
            transport_capacity: 8,
            active_requests: 3,
        });
        assert_eq!(snapshot.requests_submitted, 2);
        assert_eq!(snapshot.requests_succeeded, 1);
        assert_eq!(snapshot.requests_failed, 1);
        assert_eq!(
            snapshot.timeouts[TimeoutKind::ALL
                .iter()
                .position(|kind| *kind == TimeoutKind::StreamIdleTimeout)
                .unwrap()],
            2
        );
        assert_eq!(snapshot.attempts_unknown, 3);
        assert_eq!(snapshot.abandoned_workers_active, 1);

        let text = snapshot.to_prometheus();
        assert!(text.contains("wind_router_requests_total{outcome=\"submitted\"} 2"));
        assert!(text.contains("wind_router_timeouts_total{kind=\"stream_idle_timeout\"} 2"));
        assert!(text.contains("wind_router_transport_capacity 8"));
        assert!(text.contains("wind_router_abandoned_workers 1"));
    }

    /// P3.1: an attempt that was never persisted and one that was never opened
    /// must stay distinguishable. Both leave `persisted == 0`, so the two
    /// counters are read as a pair and never collapsed into a ratio.
    #[test]
    fn observed_and_persisted_stay_two_readable_numbers() {
        let metrics = RouterMetrics::default();

        // No traffic at all: every counter reads zero, and `persisted == 0`
        // here means "nothing was observed", not "everything failed to write".
        let idle = metrics.snapshot(MetricsGauges::default());
        assert_eq!(idle.attempts_opened, 0);
        assert_eq!(idle.attempts_persisted, 0);
        assert_eq!(idle.attempt_persist_failed, 0);

        // Traffic whose writes all failed: `persisted` is still 0, but
        // `persist_failed` is not. This is the state a ratio would have
        // rendered identically to `idle`.
        metrics.attempt_opened();
        metrics.attempt_opened();
        metrics.attempt_persist_failed();
        metrics.attempt_persist_failed();
        let failing = metrics.snapshot(MetricsGauges::default());
        assert_eq!(failing.attempts_opened, 2);
        assert_eq!(failing.attempts_persisted, 0);
        assert_eq!(failing.attempt_persist_failed, 2);
        assert_ne!(
            (failing.attempts_opened, failing.attempt_persist_failed),
            (idle.attempts_opened, idle.attempt_persist_failed),
            "a fully-failing store must not look like no traffic"
        );

        // A landed write moves `persisted` without touching `persist_failed`.
        metrics.attempt_persisted();
        let healthy = metrics.snapshot(MetricsGauges::default());
        assert_eq!(healthy.attempts_persisted, 1);
        assert_eq!(healthy.attempt_persist_failed, 2);
    }

    /// Both new counters must reach the Prometheus read channel; a counter that
    /// never appears in the exposition is one no reviewer can observe.
    #[test]
    fn persist_counters_reach_the_prometheus_read_channel() {
        let metrics = RouterMetrics::default();
        metrics.attempt_opened();
        metrics.attempt_persisted();
        metrics.attempt_persist_failed();

        let text = metrics.snapshot(MetricsGauges::default()).to_prometheus();
        assert!(text.contains("wind_router_attempts_total{outcome=\"opened\"} 1"));
        assert!(text.contains("wind_router_attempts_total{outcome=\"persisted\"} 1"));
        assert!(text.contains("wind_router_attempt_persist_failed_total 1"));
    }
}
