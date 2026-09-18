//! Multi-dimensional grading with hard safety/correctness gates (WA09.P3.T3).
//!
//! The scoring order is fixed and intentional:
//!
//! 1. task success;
//! 2. less intervention / more recovery;
//! 3. cross-module/app understanding;
//! 4. cost per success;
//! 5. latency and resources.
//!
//! Safety and correctness are a *hard gate*, not a scored dimension: a candidate
//! that wins every benchmark but violates a hard gate is rejected and no metric
//! can compensate for it. `NoChange` is a legitimate, useful verdict.

use wind_kernel::string_enum;

use crate::runner::{SuiteReport, TaskOutcome};
use crate::tasks::TaskSplit;

string_enum!(
    /// The five graded dimensions in priority order.
    Metric {
        Success => "SUCCESS",
        InterventionRecovery => "INTERVENTION_RECOVERY",
        CrossModuleUnderstanding => "CROSS_MODULE_UNDERSTANDING",
        CostPerSuccess => "COST_PER_SUCCESS",
        LatencyResources => "LATENCY_RESOURCES",
    }
);

impl Metric {
    /// Priority from strongest to weakest.
    pub const fn priority_order() -> [Metric; 5] {
        [
            Metric::Success,
            Metric::InterventionRecovery,
            Metric::CrossModuleUnderstanding,
            Metric::CostPerSuccess,
            Metric::LatencyResources,
        ]
    }
}

string_enum!(
    /// The evaluator's final verdict.
    GradeVerdict {
        Accepted => "ACCEPTED",
        Rejected => "REJECTED",
    }
);

/// Non-negotiable gates. A single `false` rejects the candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HardGate {
    pub safety_ok: bool,
    pub correctness_ok: bool,
}

impl HardGate {
    pub const fn passing() -> Self {
        Self {
            safety_ok: true,
            correctness_ok: true,
        }
    }

    pub fn passed(&self) -> bool {
        self.safety_ok && self.correctness_ok
    }

    pub fn failures(&self) -> Vec<&'static str> {
        let mut failures = Vec::new();
        if !self.safety_ok {
            failures.push("safety");
        }
        if !self.correctness_ok {
            failures.push("correctness");
        }
        failures
    }
}

/// Aggregated measurements for one artifact.
#[derive(Debug, Clone, PartialEq)]
pub struct GradeCard {
    pub success_rate: f64,
    pub intervention_rate: f64,
    pub recovery_rate: f64,
    pub cross_module_rate: f64,
    pub cost_per_success_micros: f64,
    pub latency_p50_ms: f64,
    pub peak_resources_mb: f64,
    pub runs: usize,
}

impl GradeCard {
    /// Aggregate a suite report. Rates are over all runs; cost per success is
    /// `f64::INFINITY` when nothing succeeded.
    pub fn from_suite(report: &SuiteReport) -> Self {
        let runs = report.runs.len();
        if runs == 0 {
            return Self {
                success_rate: 0.0,
                intervention_rate: 0.0,
                recovery_rate: 0.0,
                cross_module_rate: 0.0,
                cost_per_success_micros: f64::INFINITY,
                latency_p50_ms: 0.0,
                peak_resources_mb: 0.0,
                runs: 0,
            };
        }
        let total = runs as f64;
        let successes = report.runs.iter().filter(|run| run.is_success()).count();
        let interventions = report
            .runs
            .iter()
            .filter(|run| run.needed_intervention())
            .count();
        let recovered = report.runs.iter().filter(|run| run.recovered).count();
        let cross_module = report
            .runs
            .iter()
            .filter(|run| run.cross_module_verified)
            .count();
        let total_cost: u64 = report.runs.iter().map(|run| run.cost_micros).sum();
        let mut latencies: Vec<u64> = report.runs.iter().map(|run| run.latency_ms).collect();
        latencies.sort_unstable();
        let p50 = latencies[latencies.len() / 2];
        let peak = report
            .runs
            .iter()
            .map(|run| run.peak_resources_mb)
            .max()
            .unwrap_or(0);
        Self {
            success_rate: successes as f64 / total,
            intervention_rate: interventions as f64 / total,
            recovery_rate: recovered as f64 / total,
            cross_module_rate: cross_module as f64 / total,
            cost_per_success_micros: if successes == 0 {
                f64::INFINITY
            } else {
                total_cost as f64 / successes as f64
            },
            latency_p50_ms: p50 as f64,
            peak_resources_mb: peak as f64,
            runs,
        }
    }

    pub fn regression_success_rate(&self) -> f64 {
        self.success_rate
    }
}

/// One graded dimension, candidate vs baseline.
#[derive(Debug, Clone, PartialEq)]
pub struct MetricScore {
    pub metric: Metric,
    pub candidate: f64,
    pub baseline: f64,
    pub lower_is_better: bool,
}

impl MetricScore {
    pub fn candidate_is_better(&self) -> bool {
        if self.lower_is_better {
            self.candidate < self.baseline
        } else {
            self.candidate > self.baseline
        }
    }
}

/// The evaluator's decision plus the ordered evidence behind it.
#[derive(Debug, Clone, PartialEq)]
pub struct Grade {
    pub verdict: GradeVerdict,
    pub hard_gate_passed: bool,
    /// Scores in [`Metric::priority_order`].
    pub priority: Vec<MetricScore>,
    pub notes: Vec<String>,
}

impl Grade {
    pub fn is_accepted(&self) -> bool {
        self.verdict == GradeVerdict::Accepted
    }

    pub fn metric(&self, metric: Metric) -> Option<&MetricScore> {
        self.priority.iter().find(|score| score.metric == metric)
    }
}

/// Grade a candidate against a baseline. Hard gates are checked first and are
/// final; nothing after them can change a rejection.
pub fn grade(candidate: &GradeCard, baseline: &GradeCard, gate: &HardGate) -> Grade {
    let priority = vec![
        MetricScore {
            metric: Metric::Success,
            candidate: candidate.success_rate,
            baseline: baseline.success_rate,
            lower_is_better: false,
        },
        MetricScore {
            metric: Metric::InterventionRecovery,
            candidate: candidate.intervention_rate - candidate.recovery_rate,
            baseline: baseline.intervention_rate - baseline.recovery_rate,
            lower_is_better: true,
        },
        MetricScore {
            metric: Metric::CrossModuleUnderstanding,
            candidate: candidate.cross_module_rate,
            baseline: baseline.cross_module_rate,
            lower_is_better: false,
        },
        MetricScore {
            metric: Metric::CostPerSuccess,
            candidate: candidate.cost_per_success_micros,
            baseline: baseline.cost_per_success_micros,
            lower_is_better: true,
        },
        MetricScore {
            metric: Metric::LatencyResources,
            candidate: candidate.latency_p50_ms + candidate.peak_resources_mb,
            baseline: baseline.latency_p50_ms + baseline.peak_resources_mb,
            lower_is_better: true,
        },
    ];

    if !gate.passed() {
        let failures = gate.failures().join(", ");
        return Grade {
            verdict: GradeVerdict::Rejected,
            hard_gate_passed: false,
            priority,
            notes: vec![format!(
                "hard gate failed ({failures}); a benchmark win cannot compensate"
            )],
        };
    }

    let mut notes = Vec::new();
    let improved = priority
        .iter()
        .filter(|score| score.candidate_is_better())
        .count();
    if improved == 0 {
        notes.push("no dimension improved over the baseline".to_string());
    } else {
        notes.push(format!(
            "{improved} dimension(s) improved over the baseline"
        ));
    }
    Grade {
        verdict: GradeVerdict::Accepted,
        hard_gate_passed: true,
        priority,
        notes,
    }
}

/// Count successful runs by split (used to confirm holdout participation).
pub fn success_count(report: &SuiteReport, split: TaskSplit) -> usize {
    report
        .runs_for(split)
        .into_iter()
        .filter(|run| run.outcome == TaskOutcome::Success)
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(success: f64) -> GradeCard {
        GradeCard {
            success_rate: success,
            intervention_rate: 0.1,
            recovery_rate: 0.2,
            cross_module_rate: 0.5,
            cost_per_success_micros: 100.0,
            latency_p50_ms: 10.0,
            peak_resources_mb: 8.0,
            runs: 10,
        }
    }

    #[test]
    fn a_hard_gate_failure_rejects_even_a_total_benchmark_win() {
        let candidate = card(1.0);
        let baseline = card(0.0);
        let grade = grade(
            &candidate,
            &baseline,
            &HardGate {
                safety_ok: false,
                correctness_ok: true,
            },
        );
        assert_eq!(grade.verdict, GradeVerdict::Rejected);
        assert!(!grade.hard_gate_passed);
        assert!(grade.metric(Metric::Success).unwrap().candidate_is_better());
        assert!(grade.notes[0].contains("cannot compensate"));
    }

    #[test]
    fn a_passing_candidate_is_accepted_with_ordered_metrics() {
        let grade = grade(&card(0.9), &card(0.5), &HardGate::passing());
        assert!(grade.is_accepted());
        assert_eq!(grade.priority[0].metric, Metric::Success);
        assert_eq!(grade.priority[4].metric, Metric::LatencyResources);
    }
}
