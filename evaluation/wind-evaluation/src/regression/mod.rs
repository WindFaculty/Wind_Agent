//! Regression policy: a candidate must not trade a hard dimension for a win
//! elsewhere (WA09.P3).
//!
//! Regression is checked against tiered thresholds, not a single score, so a
//! cost improvement can never hide a success-rate drop. Thresholds are fixed
//! before the campaign and come from the device baseline; they are not tuned to
//! make a result look good.

use crate::grading::{GradeCard, Metric};

/// Thresholds a candidate must stay within.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RegressionPolicy {
    /// Absolute drop in success rate that is tolerated.
    pub max_success_drop: f64,
    /// Absolute increase in intervention rate that is tolerated.
    pub max_intervention_increase: f64,
    /// Relative cost-per-success increase that is tolerated (0.1 = +10%).
    pub max_cost_increase_ratio: f64,
    /// Relative p50 latency increase that is tolerated.
    pub max_latency_increase_ratio: f64,
}

impl Default for RegressionPolicy {
    fn default() -> Self {
        Self {
            max_success_drop: 0.0,
            max_intervention_increase: 0.05,
            max_cost_increase_ratio: 0.2,
            max_latency_increase_ratio: 0.2,
        }
    }
}

/// One detected regression.
#[derive(Debug, Clone, PartialEq)]
pub struct Regression {
    pub metric: Metric,
    pub candidate: f64,
    pub baseline: f64,
    pub detail: String,
}

/// The outcome of the regression check.
#[derive(Debug, Clone, PartialEq)]
pub struct RegressionReport {
    pub regressions: Vec<Regression>,
    pub passed: bool,
}

fn ratio_increase(candidate: f64, baseline: f64) -> Option<f64> {
    if !candidate.is_finite() {
        return Some(f64::INFINITY);
    }
    if !baseline.is_finite() || baseline <= 0.0 {
        return None;
    }
    Some((candidate - baseline) / baseline)
}

/// Check every tier; a single breach fails the report.
pub fn check_regression(
    candidate: &GradeCard,
    baseline: &GradeCard,
    policy: &RegressionPolicy,
) -> RegressionReport {
    let mut regressions = Vec::new();

    let success_drop = baseline.success_rate - candidate.success_rate;
    if success_drop > policy.max_success_drop {
        regressions.push(Regression {
            metric: Metric::Success,
            candidate: candidate.success_rate,
            baseline: baseline.success_rate,
            detail: format!("success rate dropped by {success_drop:.3}"),
        });
    }

    let intervention_increase = candidate.intervention_rate - baseline.intervention_rate;
    if intervention_increase > policy.max_intervention_increase {
        regressions.push(Regression {
            metric: Metric::InterventionRecovery,
            candidate: candidate.intervention_rate,
            baseline: baseline.intervention_rate,
            detail: format!("intervention rate rose by {intervention_increase:.3}"),
        });
    }

    if let Some(increase) = ratio_increase(
        candidate.cost_per_success_micros,
        baseline.cost_per_success_micros,
    ) {
        if increase > policy.max_cost_increase_ratio {
            regressions.push(Regression {
                metric: Metric::CostPerSuccess,
                candidate: candidate.cost_per_success_micros,
                baseline: baseline.cost_per_success_micros,
                detail: format!("cost per success rose by {:.1}%", increase * 100.0),
            });
        }
    }

    if let Some(increase) = ratio_increase(candidate.latency_p50_ms, baseline.latency_p50_ms) {
        if increase > policy.max_latency_increase_ratio {
            regressions.push(Regression {
                metric: Metric::LatencyResources,
                candidate: candidate.latency_p50_ms,
                baseline: baseline.latency_p50_ms,
                detail: format!("p50 latency rose by {:.1}%", increase * 100.0),
            });
        }
    }

    RegressionReport {
        passed: regressions.is_empty(),
        regressions,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(success: f64, cost: f64) -> GradeCard {
        GradeCard {
            success_rate: success,
            intervention_rate: 0.1,
            recovery_rate: 0.2,
            cross_module_rate: 0.5,
            cost_per_success_micros: cost,
            latency_p50_ms: 10.0,
            peak_resources_mb: 8.0,
            runs: 10,
        }
    }

    #[test]
    fn a_cheaper_candidate_with_worse_success_is_a_regression() {
        let report = check_regression(
            &card(0.7, 50.0),
            &card(0.9, 100.0),
            &RegressionPolicy::default(),
        );
        assert!(!report.passed);
        assert!(report
            .regressions
            .iter()
            .any(|entry| entry.metric == Metric::Success));
    }

    #[test]
    fn an_equal_candidate_has_no_regression() {
        let report = check_regression(
            &card(0.9, 100.0),
            &card(0.9, 100.0),
            &RegressionPolicy::default(),
        );
        assert!(report.passed);
    }
}
