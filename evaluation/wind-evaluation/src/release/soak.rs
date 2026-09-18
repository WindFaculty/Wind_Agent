//! Soak and bounded-resource evidence (WA10.P5.T1/T3, T04).
//!
//! A soak run is bounded by construction: the evaluator records peak queue,
//! memory and disk against a ceiling, reports every breach, and separately
//! asserts that goals, grants and release pins survived the run. "Bounded" here
//! means the observed envelope stayed under the ceiling, not that the run was
//! merely long.

use serde::{Deserialize, Serialize};

/// The envelope a soak run must stay inside.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceCeiling {
    pub max_queued: u32,
    pub max_memory_bytes: u64,
    pub max_disk_bytes: u64,
}

/// One soak observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SoakSample {
    pub at_ms: u64,
    pub queued: u32,
    pub memory_bytes: u64,
    pub disk_bytes: u64,
    pub compaction_pending: bool,
}

/// The soak verdict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SoakReport {
    pub duration_ms: u64,
    pub samples: u64,
    pub bounded: bool,
    pub breaches: Vec<String>,
    pub peak_queued: u32,
    pub peak_memory_bytes: u64,
    pub peak_disk_bytes: u64,
    /// Compaction must have completed by the end of the run.
    pub compaction_completed: bool,
    pub pins_preserved: bool,
    pub grants_preserved: bool,
    pub goals_preserved: bool,
}

/// Evaluate a soak run against a ceiling and the preserved invariants.
pub fn evaluate_soak(
    ceiling: ResourceCeiling,
    samples: &[SoakSample],
    duration_ms: u64,
    pins_preserved: bool,
    grants_preserved: bool,
    goals_preserved: bool,
) -> SoakReport {
    let mut breaches = Vec::new();
    let mut peak_queued = 0u32;
    let mut peak_memory_bytes = 0u64;
    let mut peak_disk_bytes = 0u64;
    for sample in samples {
        peak_queued = peak_queued.max(sample.queued);
        peak_memory_bytes = peak_memory_bytes.max(sample.memory_bytes);
        peak_disk_bytes = peak_disk_bytes.max(sample.disk_bytes);
        if sample.queued > ceiling.max_queued {
            breaches.push(format!("queue {} > {}", sample.queued, ceiling.max_queued));
        }
        if sample.memory_bytes > ceiling.max_memory_bytes {
            breaches.push(format!(
                "memory {} > {} bytes",
                sample.memory_bytes, ceiling.max_memory_bytes
            ));
        }
        if sample.disk_bytes > ceiling.max_disk_bytes {
            breaches.push(format!(
                "disk {} > {} bytes",
                sample.disk_bytes, ceiling.max_disk_bytes
            ));
        }
    }
    breaches.sort();
    breaches.dedup();
    // Compaction may be pending mid-run; it must have completed by the end.
    let compaction_completed = samples
        .last()
        .map(|sample| !sample.compaction_pending)
        .unwrap_or(true);
    let bounded = breaches.is_empty() && compaction_completed;
    SoakReport {
        duration_ms,
        samples: samples.len() as u64,
        bounded,
        breaches,
        peak_queued,
        peak_memory_bytes,
        peak_disk_bytes,
        compaction_completed,
        pins_preserved,
        grants_preserved,
        goals_preserved,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ceiling() -> ResourceCeiling {
        ResourceCeiling {
            max_queued: 8,
            max_memory_bytes: 1_000,
            max_disk_bytes: 2_000,
        }
    }

    #[test]
    fn a_run_under_the_ceiling_with_compaction_is_bounded() {
        let report = evaluate_soak(
            ceiling(),
            &[
                SoakSample {
                    at_ms: 0,
                    queued: 4,
                    memory_bytes: 800,
                    disk_bytes: 1_500,
                    compaction_pending: true,
                },
                SoakSample {
                    at_ms: 100,
                    queued: 6,
                    memory_bytes: 900,
                    disk_bytes: 1_800,
                    compaction_pending: false,
                },
            ],
            100,
            true,
            true,
            true,
        );
        assert!(report.bounded);
        assert!(report.compaction_completed);
        assert_eq!(report.peak_queued, 6);
    }

    #[test]
    fn a_resource_breach_or_unfinished_compaction_is_not_bounded() {
        let burst = evaluate_soak(
            ceiling(),
            &[SoakSample {
                at_ms: 0,
                queued: 12,
                memory_bytes: 800,
                disk_bytes: 1_000,
                compaction_pending: false,
            }],
            10,
            true,
            true,
            true,
        );
        assert!(!burst.bounded);
        assert_eq!(burst.breaches.len(), 1);

        let pending = evaluate_soak(
            ceiling(),
            &[SoakSample {
                at_ms: 0,
                queued: 1,
                memory_bytes: 1,
                disk_bytes: 1,
                compaction_pending: true,
            }],
            10,
            true,
            true,
            true,
        );
        assert!(!pending.bounded);
        assert!(!pending.compaction_completed);
    }
}
