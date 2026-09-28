//! Experiments: a hypothesis measured against a baseline under identical
//! conditions (WA09.P3).
//!
//! An experiment reserves a learning budget before it runs and settles the
//! actual cost afterwards; a retry never reserves twice. Candidate and baseline
//! share one task set, model, config, budget and environment, so a difference is
//! attributable to the candidate rather than to changed conditions. A candidate
//! that improves one metric while regressing another is reported as regressed;
//! `NoChange` is a valid, useful result.
//!
//! **Nothing in this module has a caller outside its own `#[cfg(test)]` block.**
//! It is a specified decision rule with no runner behind it: no harness feeds
//! it `MetricMeasurement`s, and no caller settles a `BudgetReservation`. Treat
//! `compare` as the contract a future experiment runner must honour, not as
//! measurement that has happened.

use serde::{Deserialize, Serialize};
use wind_kernel::string_enum;

use crate::EvolutionError;

/// What the change is expected to do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hypothesis {
    pub id: String,
    pub statement: String,
    pub expected_effect: String,
}

/// The task set an experiment is scored on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskSetRef {
    pub id: String,
    pub digest: String,
    /// `development`, `regression` or `holdout` (see the evaluator).
    pub split: String,
}

/// A budget held for one experiment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BudgetReservation {
    pub reserved_micros: u64,
    pub settled_micros: Option<u64>,
}

impl BudgetReservation {
    /// Reserve learning + experiment budget up front.
    pub fn reserve(reserved_micros: u64) -> Self {
        Self {
            reserved_micros,
            settled_micros: None,
        }
    }

    /// Settle the actual cost once. Settling again is a repeated reservation
    /// attempt and is refused; exceeding the reservation is refused.
    pub fn settle(&mut self, actual_micros: u64, experiment: &str) -> Result<(), EvolutionError> {
        if self.settled_micros.is_some() {
            return Err(EvolutionError::AlreadySettled {
                experiment: experiment.to_string(),
            });
        }
        if actual_micros > self.reserved_micros {
            return Err(EvolutionError::BudgetExceeded {
                reserved: self.reserved_micros,
                actual: actual_micros,
            });
        }
        self.settled_micros = Some(actual_micros);
        Ok(())
    }
}

/// The immutable plan for one candidate-vs-baseline experiment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExperimentPlan {
    pub experiment_id: String,
    pub hypothesis: Hypothesis,
    pub candidate_digest: String,
    pub baseline_digest: String,
    pub task_set: TaskSetRef,
    pub model: String,
    pub config_digest: String,
    pub environment_digest: String,
    pub repeats: u32,
    pub budget: BudgetReservation,
}

impl ExperimentPlan {
    pub fn validate(&self) -> Result<(), EvolutionError> {
        if self.experiment_id.trim().is_empty() {
            return Err(EvolutionError::InvalidManifest {
                subject: "experiment".to_string(),
                detail: "experiment_id must not be empty".to_string(),
            });
        }
        if self.candidate_digest == self.baseline_digest {
            return Err(EvolutionError::InvalidManifest {
                subject: self.experiment_id.clone(),
                detail: "candidate and baseline digests are identical".to_string(),
            });
        }
        if self.repeats == 0 {
            return Err(EvolutionError::InvalidManifest {
                subject: self.experiment_id.clone(),
                detail: "repeats must be >= 1".to_string(),
            });
        }
        for (name, value) in [
            ("task_set.id", self.task_set.id.as_str()),
            ("task_set.digest", self.task_set.digest.as_str()),
            ("model", self.model.as_str()),
            ("config_digest", self.config_digest.as_str()),
            ("environment_digest", self.environment_digest.as_str()),
        ] {
            if value.trim().is_empty() {
                return Err(EvolutionError::InvalidManifest {
                    subject: self.experiment_id.clone(),
                    detail: format!("{name} must not be empty"),
                });
            }
        }
        Ok(())
    }

    /// Candidate and baseline must run on the same task set, model, config,
    /// environment and repeat count.
    pub fn same_conditions(&self, other: &Self) -> bool {
        self.task_set == other.task_set
            && self.model == other.model
            && self.config_digest == other.config_digest
            && self.environment_digest == other.environment_digest
            && self.repeats == other.repeats
    }
}

/// Repeated observations for one metric; `lower_is_better` decides direction.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetricMeasurement {
    pub metric: String,
    pub candidate: Vec<f64>,
    pub baseline: Vec<f64>,
    pub lower_is_better: bool,
}

string_enum!(
    /// The finite experiment verdict.
    ComparisonVerdict {
        Improved => "IMPROVED",
        NoChange => "NO_CHANGE",
        Regressed => "REGRESSED",
        Inconclusive => "INCONCLUSIVE",
    }
);

/// Candidate-vs-baseline result with explicit confidence and unknowns.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExperimentComparison {
    pub experiment_id: String,
    pub candidate_digest: String,
    pub baseline_digest: String,
    pub per_metric: Vec<MetricDelta>,
    pub confidence: f64,
    pub unknowns: Vec<String>,
    pub total_cost_micros: u64,
    pub verdict: ComparisonVerdict,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetricDelta {
    pub metric: String,
    pub candidate_mean: f64,
    pub baseline_mean: f64,
    /// Positive means the candidate is better in the metric's direction.
    pub improvement: f64,
}

impl MetricDelta {
    pub fn is_improved(&self) -> bool {
        self.improvement > 0.0
    }

    pub fn is_regressed(&self) -> bool {
        self.improvement < 0.0
    }
}

fn mean(samples: &[f64]) -> Option<f64> {
    if samples.is_empty() {
        return None;
    }
    Some(samples.iter().sum::<f64>() / samples.len() as f64)
}

fn std_dev(samples: &[f64], average: f64) -> f64 {
    if samples.len() < 2 {
        return 0.0;
    }
    let variance = samples
        .iter()
        .map(|sample| (sample - average).powi(2))
        .sum::<f64>()
        / (samples.len() - 1) as f64;
    variance.sqrt()
}

/// Compare repeated candidate/baseline measurements under one plan.
///
/// A metric with fewer than `plan.repeats` observations makes the whole result
/// `Inconclusive` with an explicit unknown, rather than guessing from a partial
/// sample.
///
/// # Confidence
///
/// `confidence` is the worst per-metric `1 - coefficient of variation`, and an
/// `Inconclusive` verdict always reports `0.0`. The two fields must never
/// contradict each other: a consumer reading `confidence` alone would otherwise
/// read "we cannot tell" as "we are certain".
///
/// # Budget
///
/// `total_cost_micros` is checked against `plan.budget` before any verdict is
/// produced, and against the ledger if the budget was already settled. This is
/// the only function that publishes an experiment's cost, so it is where the
/// reservation binds: a comparison may never report more than was reserved.
pub fn compare(
    plan: &ExperimentPlan,
    measurements: &[MetricMeasurement],
    total_cost_micros: u64,
    mut unknowns: Vec<String>,
) -> Result<ExperimentComparison, EvolutionError> {
    plan.validate()?;
    check_cost_against_budget(plan, total_cost_micros)?;
    let mut per_metric = Vec::new();
    let mut confidence = 1.0_f64;
    let mut insufficient = false;

    for measurement in measurements {
        let (Some(candidate_mean), Some(baseline_mean)) =
            (mean(&measurement.candidate), mean(&measurement.baseline))
        else {
            insufficient = true;
            unknowns.push(format!("metric {} has no samples", measurement.metric));
            continue;
        };
        if measurement.candidate.len() < plan.repeats as usize
            || measurement.baseline.len() < plan.repeats as usize
        {
            insufficient = true;
            unknowns.push(format!(
                "metric {} ran fewer than {} repeats",
                measurement.metric, plan.repeats
            ));
            continue;
        }
        // Direction-aware improvement: a negative delta is an improvement for
        // lower-is-better metrics.
        let raw = candidate_mean - baseline_mean;
        let improvement = if measurement.lower_is_better {
            -raw
        } else {
            raw
        };
        per_metric.push(MetricDelta {
            metric: measurement.metric.clone(),
            candidate_mean,
            baseline_mean,
            improvement,
        });

        let candidate_cv = coefficient_of_variation(&measurement.candidate, candidate_mean);
        let baseline_cv = coefficient_of_variation(&measurement.baseline, baseline_mean);
        confidence = confidence.min((1.0 - candidate_cv.max(baseline_cv)).clamp(0.0, 1.0));
    }

    let verdict = if insufficient || per_metric.is_empty() {
        ComparisonVerdict::Inconclusive
    } else if per_metric.iter().any(MetricDelta::is_regressed) {
        ComparisonVerdict::Regressed
    } else if per_metric.iter().any(MetricDelta::is_improved) {
        ComparisonVerdict::Improved
    } else {
        ComparisonVerdict::NoChange
    };

    // `confidence` starts at 1.0 and is only lowered by metrics that survived
    // the sample check, so a result where nothing survived would otherwise
    // report total certainty for a verdict that says it knows nothing.
    let confidence = match verdict {
        ComparisonVerdict::Inconclusive => 0.0,
        _ => confidence,
    };

    Ok(ExperimentComparison {
        experiment_id: plan.experiment_id.clone(),
        candidate_digest: plan.candidate_digest.clone(),
        baseline_digest: plan.baseline_digest.clone(),
        per_metric,
        confidence,
        unknowns,
        total_cost_micros,
        verdict,
    })
}

/// Refuse a cost the plan's budget cannot account for: above the reservation, or
/// disagreeing with an already-settled ledger.
fn check_cost_against_budget(
    plan: &ExperimentPlan,
    total_cost_micros: u64,
) -> Result<(), EvolutionError> {
    if total_cost_micros > plan.budget.reserved_micros {
        return Err(EvolutionError::BudgetExceeded {
            reserved: plan.budget.reserved_micros,
            actual: total_cost_micros,
        });
    }
    if let Some(settled) = plan.budget.settled_micros {
        if settled != total_cost_micros {
            return Err(EvolutionError::NotEligible {
                subject: plan.experiment_id.clone(),
                reason: format!(
                    "reported cost {total_cost_micros} contradicts the settled experiment budget {settled}"
                ),
            });
        }
    }
    Ok(())
}

fn coefficient_of_variation(samples: &[f64], average: f64) -> f64 {
    let scale = average.abs().max(1e-9);
    (std_dev(samples, average) / scale).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan() -> ExperimentPlan {
        ExperimentPlan {
            experiment_id: "exp1".to_string(),
            hypothesis: Hypothesis {
                id: "h1".to_string(),
                statement: "batching reduces cost".to_string(),
                expected_effect: "lower cost per success".to_string(),
            },
            candidate_digest: "sha256:candidate".to_string(),
            baseline_digest: "sha256:baseline".to_string(),
            task_set: TaskSetRef {
                id: "suite".to_string(),
                digest: "sha256:suite".to_string(),
                split: "regression".to_string(),
            },
            model: "m".to_string(),
            config_digest: "sha256:config".to_string(),
            environment_digest: "sha256:env".to_string(),
            repeats: 3,
            budget: BudgetReservation::reserve(1000),
        }
    }

    #[test]
    fn a_regression_in_one_metric_wins_over_an_improvement() {
        let result = compare(
            &plan(),
            &[
                MetricMeasurement {
                    metric: "success".to_string(),
                    candidate: vec![0.9, 0.9, 0.9],
                    baseline: vec![0.8, 0.8, 0.8],
                    lower_is_better: false,
                },
                MetricMeasurement {
                    metric: "cost".to_string(),
                    candidate: vec![0.7, 0.7, 0.7],
                    baseline: vec![0.5, 0.5, 0.5],
                    lower_is_better: true,
                },
            ],
            900,
            vec![],
        )
        .unwrap();
        assert_eq!(result.verdict, ComparisonVerdict::Regressed);
        assert!(result.confidence > 0.9);
    }

    #[test]
    fn an_inconclusive_verdict_never_claims_full_confidence() {
        // Fewer samples than plan.repeats: the verdict says "we cannot tell",
        // so the confidence must not say "we are certain".
        let result = compare(
            &plan(),
            &[MetricMeasurement {
                metric: "success".to_string(),
                candidate: vec![0.9],
                baseline: vec![0.8],
                lower_is_better: false,
            }],
            900,
            vec![],
        )
        .unwrap();
        assert_eq!(result.verdict, ComparisonVerdict::Inconclusive);
        assert_eq!(
            result.confidence, 0.0,
            "an Inconclusive verdict must carry no confidence"
        );
    }

    #[test]
    fn no_measurements_at_all_is_inconclusive_with_zero_confidence() {
        let result = compare(&plan(), &[], 900, vec![]).unwrap();
        assert_eq!(result.verdict, ComparisonVerdict::Inconclusive);
        assert_eq!(result.confidence, 0.0);
        assert!(result.per_metric.is_empty());
    }

    #[test]
    fn one_unusable_metric_discounts_the_whole_verdict() {
        // A good metric next to a starved one still yields Inconclusive, and a
        // partly-known result must not carry the good metric's confidence.
        let result = compare(
            &plan(),
            &[
                MetricMeasurement {
                    metric: "success".to_string(),
                    candidate: vec![0.9, 0.9, 0.9],
                    baseline: vec![0.8, 0.8, 0.8],
                    lower_is_better: false,
                },
                MetricMeasurement {
                    metric: "latency".to_string(),
                    candidate: vec![],
                    baseline: vec![0.1, 0.1, 0.1],
                    lower_is_better: true,
                },
            ],
            900,
            vec![],
        )
        .unwrap();
        assert_eq!(result.verdict, ComparisonVerdict::Inconclusive);
        assert_eq!(result.confidence, 0.0);
    }

    #[test]
    fn a_cost_above_the_reservation_is_refused() {
        // plan() reserves 1000 micros. compare() is the only producer of an
        // ExperimentComparison, so this is where the reservation must bind.
        let result = compare(
            &plan(),
            &[MetricMeasurement {
                metric: "success".to_string(),
                candidate: vec![0.9, 0.9, 0.9],
                baseline: vec![0.8, 0.8, 0.8],
                lower_is_better: false,
            }],
            1_000_000_000_000,
            vec![],
        );
        assert!(
            matches!(
                result,
                Err(EvolutionError::BudgetExceeded {
                    reserved: 1000,
                    actual: 1_000_000_000_000,
                })
            ),
            "a comparison above its reservation must be refused, got {result:?}"
        );
    }

    #[test]
    fn a_cost_at_the_reservation_is_accepted() {
        let result = compare(
            &plan(),
            &[MetricMeasurement {
                metric: "success".to_string(),
                candidate: vec![0.9, 0.9, 0.9],
                baseline: vec![0.8, 0.8, 0.8],
                lower_is_better: false,
            }],
            1000,
            vec![],
        )
        .unwrap();
        assert_eq!(result.total_cost_micros, 1000);
        assert_eq!(result.verdict, ComparisonVerdict::Improved);
    }

    #[test]
    fn budget_settles_once_and_never_exceeds() {
        let mut budget = BudgetReservation::reserve(100);
        budget.settle(80, "exp1").unwrap();
        assert!(matches!(
            budget.settle(80, "exp1"),
            Err(EvolutionError::AlreadySettled { .. })
        ));
        let mut other = BudgetReservation::reserve(100);
        assert!(matches!(
            other.settle(101, "exp2"),
            Err(EvolutionError::BudgetExceeded { .. })
        ));
    }
}
