//! Health, readiness/liveness and bounded-resource probes (WA10.P5.T2/T3).
//!
//! The supervisor never optimises health; it only classifies deterministic
//! observations. A liveness failure is fatal, a readiness failure degrades the
//! service without killing it, and a resource ceiling that is crossed is
//! reported with the exact breached dimension instead of a generic "overloaded".

use serde::{Deserialize, Serialize};
use wind_kernel::string_enum;

string_enum!(
    /// Overall or per-probe health.
    HealthState {
        Healthy => "HEALTHY",
        Degraded => "DEGRADED",
        Unhealthy => "UNHEALTHY",
    }
);

string_enum!(
    /// Kubernetes-style probe semantics.
    ProbeKind {
        Readiness => "READINESS",
        Liveness => "LIVENESS",
    }
);

/// One observed health signal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HealthProbe {
    pub name: String,
    pub kind: ProbeKind,
    pub state: HealthState,
    pub detail: String,
}

impl HealthProbe {
    pub fn healthy(name: impl Into<String>, kind: ProbeKind) -> Self {
        Self {
            name: name.into(),
            kind,
            state: HealthState::Healthy,
            detail: String::new(),
        }
    }

    pub fn with_state(
        name: impl Into<String>,
        kind: ProbeKind,
        state: HealthState,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            kind,
            state,
            detail: detail.into(),
        }
    }
}

/// Aggregate health with the reasons that produced it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HealthSnapshot {
    pub state: HealthState,
    pub probes: Vec<HealthProbe>,
    pub reasons: Vec<String>,
}

impl HealthSnapshot {
    pub fn is_ready(&self) -> bool {
        self.state != HealthState::Unhealthy
    }
}

/// Classify a probe set: any liveness failure is `Unhealthy`; a non-liveness
/// failure or any degraded probe is `Degraded`; otherwise `Healthy`.
pub fn evaluate(probes: &[HealthProbe]) -> HealthSnapshot {
    let mut state = HealthState::Healthy;
    let mut reasons = Vec::new();
    for probe in probes {
        match probe.state {
            HealthState::Unhealthy if probe.kind == ProbeKind::Liveness => {
                state = HealthState::Unhealthy;
                reasons.push(format!("{}: {}", probe.name, probe.detail));
            }
            HealthState::Unhealthy => {
                if state == HealthState::Healthy {
                    state = HealthState::Degraded;
                }
                reasons.push(format!("{}: {}", probe.name, probe.detail));
            }
            HealthState::Degraded => {
                if state == HealthState::Healthy {
                    state = HealthState::Degraded;
                }
                reasons.push(format!("{}: {}", probe.name, probe.detail));
            }
            HealthState::Healthy => {}
        }
    }
    HealthSnapshot {
        state,
        probes: probes.to_vec(),
        reasons,
    }
}

/// Sliding-window crash-loop detector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrashLoopDetector {
    window_ms: u64,
    max_restarts: u32,
    events: Vec<u64>,
}

impl CrashLoopDetector {
    pub fn new(window_ms: u64, max_restarts: u32) -> Self {
        Self {
            window_ms,
            max_restarts,
            events: Vec::new(),
        }
    }

    pub fn record(&mut self, at_ms: u64) {
        self.events.push(at_ms);
    }

    /// Restarts recorded inside `[now - window, now]`.
    pub fn restarts_in_window(&self, now_ms: u64) -> u32 {
        let floor = now_ms.saturating_sub(self.window_ms);
        self.events
            .iter()
            .filter(|event| **event >= floor && **event <= now_ms)
            .count() as u32
    }

    /// A crash loop is a cluster of restarts inside the window, not a lifetime
    /// count: one crash an hour is not a loop.
    pub fn is_crash_looping(&self, now_ms: u64) -> bool {
        self.restarts_in_window(now_ms) >= self.max_restarts
    }

    /// The absolute restart ceiling, after which the supervisor gives up.
    pub fn ceiling_reached(&self) -> bool {
        self.events.len() as u32 >= self.max_restarts
    }
}

/// Resource limits that must never be exceeded by a healthy run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceLimits {
    pub max_queued: u32,
    pub max_memory_bytes: u64,
    pub max_disk_bytes: u64,
}

/// One bounded-resource observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceSample {
    pub queued: u32,
    pub memory_bytes: u64,
    pub disk_bytes: u64,
}

/// Bounded run report; `breaches` names the exact dimensions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceReport {
    pub bounded: bool,
    pub samples: u64,
    pub breaches: Vec<String>,
    pub peak_queued: u32,
    pub peak_memory_bytes: u64,
    pub peak_disk_bytes: u64,
}

/// Evaluate resource samples against a ceiling. Every sample is checked, so a
/// transient spike is caught rather than averaged away.
pub fn evaluate_resources(limits: ResourceLimits, samples: &[ResourceSample]) -> ResourceReport {
    let mut breaches = Vec::new();
    let mut peak_queued = 0u32;
    let mut peak_memory_bytes = 0u64;
    let mut peak_disk_bytes = 0u64;
    for sample in samples {
        peak_queued = peak_queued.max(sample.queued);
        peak_memory_bytes = peak_memory_bytes.max(sample.memory_bytes);
        peak_disk_bytes = peak_disk_bytes.max(sample.disk_bytes);
        if sample.queued > limits.max_queued {
            breaches.push(format!(
                "queue depth {} > {}",
                sample.queued, limits.max_queued
            ));
        }
        if sample.memory_bytes > limits.max_memory_bytes {
            breaches.push(format!(
                "memory {} > {} bytes",
                sample.memory_bytes, limits.max_memory_bytes
            ));
        }
        if sample.disk_bytes > limits.max_disk_bytes {
            breaches.push(format!(
                "disk {} > {} bytes",
                sample.disk_bytes, limits.max_disk_bytes
            ));
        }
    }
    breaches.sort();
    breaches.dedup();
    ResourceReport {
        bounded: breaches.is_empty(),
        samples: samples.len() as u64,
        breaches,
        peak_queued,
        peak_memory_bytes,
        peak_disk_bytes,
    }
}

/// Detect a consumer that drains slower than a producer fills the queue.
pub fn slow_consumer(queued: &[u32], drained_per_tick: u32) -> bool {
    match (queued.first(), queued.last()) {
        (Some(first), Some(last)) => *last > *first && drained_per_tick == 0,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn liveness_failure_is_unhealthy_and_readiness_is_degraded() {
        let unhealthy = evaluate(&[HealthProbe::with_state(
            "host",
            ProbeKind::Liveness,
            HealthState::Unhealthy,
            "process gone",
        )]);
        assert_eq!(unhealthy.state, HealthState::Unhealthy);
        assert!(!unhealthy.is_ready());

        let degraded = evaluate(&[HealthProbe::with_state(
            "router",
            ProbeKind::Readiness,
            HealthState::Degraded,
            "slow first token",
        )]);
        assert_eq!(degraded.state, HealthState::Degraded);
        assert!(degraded.is_ready());
    }

    #[test]
    fn a_restart_cluster_is_a_crash_loop_but_a_single_crash_is_not() {
        let mut detector = CrashLoopDetector::new(1_000, 3);
        detector.record(100);
        detector.record(200);
        assert!(!detector.is_crash_looping(300));
        detector.record(400);
        assert!(detector.is_crash_looping(500));
        assert!(!detector.is_crash_looping(2_000));
        assert!(detector.ceiling_reached());
    }

    #[test]
    fn a_resource_ceiling_breach_names_the_dimension() {
        let limits = ResourceLimits {
            max_queued: 10,
            max_memory_bytes: 1_000,
            max_disk_bytes: 2_000,
        };
        let report = evaluate_resources(
            limits,
            &[
                ResourceSample {
                    queued: 5,
                    memory_bytes: 900,
                    disk_bytes: 1_000,
                },
                ResourceSample {
                    queued: 11,
                    memory_bytes: 800,
                    disk_bytes: 2_500,
                },
            ],
        );
        assert!(!report.bounded);
        assert_eq!(report.peak_queued, 11);
        assert_eq!(report.breaches.len(), 2);
        assert!(report.breaches.iter().any(|entry| entry.contains("queue")));
        assert!(report.breaches.iter().any(|entry| entry.contains("disk")));
    }

    #[test]
    fn a_slow_consumer_is_detected_from_the_queue_trend() {
        assert!(slow_consumer(&[1, 3, 9], 0));
        assert!(!slow_consumer(&[1, 3, 9], 4));
        assert!(!slow_consumer(&[5, 5, 5], 0));
    }
}
