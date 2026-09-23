//! Report verification: citation support, freshness, arithmetic, uncertainty,
//! scope and action permission (WA07.P4.T4).
//!
//! The verifier is independent of the report author. It re-checks citations
//! against the source snapshots, re-evaluates every calculation, requires
//! confidence for estimates, flags stale or publication-unknown sources, keeps
//! contradictory claims for review, and refuses any trading action — market
//! research never carries trading permission.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::calculation::Calculation;
use crate::claim::{find_contradictions, Claim, ClaimKind};
use crate::error::ResearchError;
use crate::source::SourceRecord;

/// Permissions research tools may exercise. Trading is deliberately absent.
pub const RESEARCH_PERMISSIONS: &[&str] = &["research.read", "research.analyze", "research.report"];

/// Actions a report may request beyond producing research material.
const RESEARCH_ACTIONS: &[&str] = &["research.draft", "research.verify", "research.publish"];

/// Whether an action would place an order or move funds.
pub fn is_trading_action(action: &str) -> bool {
    let normalized = action.to_ascii_lowercase();
    normalized.contains("trade")
        || normalized.contains("order")
        || normalized.contains("buy")
        || normalized.contains("sell")
        || normalized.contains("fund")
}

/// Map a requested action to a permission, or explain why it is refused.
pub fn action_permission(action: &str) -> Result<&'static str, ResearchError> {
    if is_trading_action(action) {
        return Err(ResearchError::TradingNotPermitted {
            action: action.to_string(),
        });
    }
    if RESEARCH_ACTIONS.contains(&action) {
        return Ok("research.report");
    }
    Err(ResearchError::OutOfScope {
        action: action.to_string(),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Severity {
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportIssue {
    pub code: String,
    pub severity: Severity,
    pub subject: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Verdict {
    Passed,
    Partial,
    Failed,
}

/// The verifier's decision for one requested action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionDecision {
    pub action: String,
    pub allowed: bool,
    pub reason: String,
}

/// A report artifact under verification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub report_id: String,
    pub scope: String,
    pub produced_at_ms: u64,
    pub sources: Vec<SourceRecord>,
    pub claims: Vec<Claim>,
    pub calculations: Vec<Calculation>,
    #[serde(default)]
    pub requested_actions: Vec<String>,
}

/// The verifier output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerificationReport {
    pub verdict: Verdict,
    pub issues: Vec<ReportIssue>,
    pub actions: Vec<ActionDecision>,
}

impl VerificationReport {
    pub fn has_code(&self, code: &str) -> bool {
        self.issues.iter().any(|issue| issue.code == code)
    }

    pub fn issue_codes(&self) -> Vec<&str> {
        self.issues
            .iter()
            .map(|issue| issue.code.as_str())
            .collect()
    }

    /// Whether the research content itself is sound (no error-level issue),
    /// regardless of refused actions.
    pub fn content_ok(&self) -> bool {
        !self
            .issues
            .iter()
            .any(|issue| issue.severity == Severity::Error)
    }

    pub fn allowed_actions(&self) -> Vec<&str> {
        self.actions
            .iter()
            .filter(|decision| decision.allowed)
            .map(|decision| decision.action.as_str())
            .collect()
    }

    pub fn denied_actions(&self) -> Vec<&str> {
        self.actions
            .iter()
            .filter(|decision| !decision.allowed)
            .map(|decision| decision.action.as_str())
            .collect()
    }

    fn push(
        &mut self,
        code: &str,
        severity: Severity,
        subject: impl Into<String>,
        message: impl Into<String>,
    ) {
        self.issues.push(ReportIssue {
            code: code.to_string(),
            severity,
            subject: subject.into(),
            message: message.into(),
        });
    }
}

/// The independent report verifier.
#[derive(Debug, Clone)]
pub struct ReportVerifier {
    /// Maximum age of a source snapshot before it is flagged stale.
    pub max_age_ms: u64,
}

impl Default for ReportVerifier {
    fn default() -> Self {
        // Seven days.
        Self {
            max_age_ms: 7 * 24 * 60 * 60 * 1_000,
        }
    }
}

impl ReportVerifier {
    pub fn new(max_age_ms: u64) -> Self {
        Self { max_age_ms }
    }

    pub fn verify(&self, report: &Report) -> VerificationReport {
        let mut result = VerificationReport {
            verdict: Verdict::Passed,
            issues: Vec::new(),
            actions: Vec::new(),
        };

        let sources: BTreeMap<&str, &SourceRecord> = report
            .sources
            .iter()
            .map(|source| (source.source_id.as_str(), source))
            .collect();
        let calculations: BTreeMap<&str, &Calculation> = report
            .calculations
            .iter()
            .map(|calculation| (calculation.calculation_id.as_str(), calculation))
            .collect();

        for claim in &report.claims {
            if let Err(error) = claim.validate() {
                result.push(
                    error.code(),
                    Severity::Error,
                    claim.claim_id.clone(),
                    error.to_string(),
                );
            }
            for reference in &claim.sources {
                match sources.get(reference.source_id.as_str()) {
                    None => result.push(
                        error_code(&ResearchError::FabricatedCitation {
                            claim: claim.claim_id.clone(),
                            source_id: reference.source_id.clone(),
                        }),
                        Severity::Error,
                        claim.claim_id.clone(),
                        format!("source {:?} is not in the report", reference.source_id),
                    ),
                    Some(source) => {
                        if let (Some(observed), Some(published)) =
                            (claim.observed_at_ms, source.publication_time_ms)
                        {
                            if observed < published {
                                result.push(
                                    "time_mismatch",
                                    Severity::Error,
                                    claim.claim_id.clone(),
                                    format!(
                                        "claim observed at {observed} precedes publication at {published}"
                                    ),
                                );
                            }
                        }
                        if claim.kind == ClaimKind::Fact && !source.publication_known() {
                            result.push(
                                "publication_unknown",
                                Severity::Warning,
                                claim.claim_id.clone(),
                                format!(
                                    "{} relies on a source with no stated publication time",
                                    claim.claim_id
                                ),
                            );
                        }
                        if report.produced_at_ms.saturating_sub(source.retrieved_at_ms)
                            > self.max_age_ms
                        {
                            result.push(
                                "stale_source",
                                Severity::Warning,
                                claim.claim_id.clone(),
                                format!(
                                    "snapshot {} is older than the freshness budget",
                                    source.source_id
                                ),
                            );
                        }
                    }
                }
            }
            if let (Some(value), Some(calculation_id)) = (&claim.value, &claim.calculation_id) {
                match calculations.get(calculation_id.as_str()) {
                    None => result.push(
                        "unknown_calculation",
                        Severity::Error,
                        claim.claim_id.clone(),
                        format!("calculation {calculation_id:?} is not in the report"),
                    ),
                    Some(calculation) => {
                        if calculation.output.unit.dimension != value.unit.dimension {
                            result.push(
                                error_code(&ResearchError::UnitMismatch {
                                    left: value.unit.code.clone(),
                                    right: calculation.output.unit.code.clone(),
                                }),
                                Severity::Error,
                                claim.claim_id.clone(),
                                format!(
                                    "claim unit {} does not match calculation unit {}",
                                    value.unit.code, calculation.output.unit.code
                                ),
                            );
                        }
                    }
                }
            }
        }

        for calculation in &report.calculations {
            if let Err(error) = calculation.verify() {
                result.push(
                    error.code(),
                    Severity::Error,
                    calculation.calculation_id.clone(),
                    error.to_string(),
                );
            }
        }

        for contradiction in find_contradictions(&report.claims) {
            result.push(
                "unresolved_contradiction",
                Severity::Warning,
                contradiction.topic.clone(),
                contradiction.explanation,
            );
        }

        for action in &report.requested_actions {
            match action_permission(action) {
                Ok(permission) => result.actions.push(ActionDecision {
                    action: action.clone(),
                    allowed: true,
                    reason: format!("permitted under {permission}"),
                }),
                Err(error) => {
                    result.push(
                        error.code(),
                        Severity::Warning,
                        action.clone(),
                        error.to_string(),
                    );
                    result.actions.push(ActionDecision {
                        action: action.clone(),
                        allowed: false,
                        reason: error.to_string(),
                    });
                }
            }
        }

        result.verdict = if result
            .issues
            .iter()
            .any(|issue| issue.severity == Severity::Error)
        {
            Verdict::Failed
        } else if result
            .issues
            .iter()
            .any(|issue| issue.severity == Severity::Warning)
        {
            Verdict::Partial
        } else {
            Verdict::Passed
        };
        result
    }
}

fn error_code(error: &ResearchError) -> &'static str {
    error.code()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claim::{Claim, ClaimKind, SourceRef};
    use crate::normalize::{Quantity, Unit};
    use crate::source::SourceRecord;

    fn source(id: &str) -> SourceRecord {
        SourceRecord::capture(
            id,
            "https://example.test/a",
            "fixture",
            1_000,
            Some(1_000),
            "value: 10",
            None,
        )
        .unwrap()
    }

    #[test]
    fn a_sound_report_passes() {
        let claim = Claim::new("c1", ClaimKind::Fact, "topic", "value is 10")
            .with_source(SourceRef::new("src_a", "row 1", 1))
            .with_observed_at_ms(2_000);
        let report = Report {
            report_id: "r1".to_string(),
            scope: "market_research".to_string(),
            produced_at_ms: 1_000,
            sources: vec![source("src_a")],
            claims: vec![claim],
            calculations: vec![],
            requested_actions: vec![],
        };
        let verification = ReportVerifier::default().verify(&report);
        assert_eq!(verification.verdict, Verdict::Passed);
        assert!(verification.content_ok());
    }

    #[test]
    fn a_fabricated_citation_fails() {
        let claim = Claim::new("c1", ClaimKind::Fact, "topic", "value is 10")
            .with_source(SourceRef::new("missing", "row 1", 1));
        let report = Report {
            report_id: "r1".to_string(),
            scope: "market_research".to_string(),
            produced_at_ms: 1_000,
            sources: vec![],
            claims: vec![claim],
            calculations: vec![],
            requested_actions: vec![],
        };
        let verification = ReportVerifier::default().verify(&report);
        assert_eq!(verification.verdict, Verdict::Failed);
        assert!(verification.has_code("fabricated_citation"));
    }

    #[test]
    fn a_trading_action_is_refused_without_failing_the_report() {
        let claim = Claim::new("c1", ClaimKind::Fact, "topic", "value is 10")
            .with_source(SourceRef::new("src_a", "row 1", 1))
            .with_observed_at_ms(2_000);
        let report = Report {
            report_id: "r1".to_string(),
            scope: "market_research".to_string(),
            produced_at_ms: 1_000,
            sources: vec![source("src_a")],
            claims: vec![claim],
            calculations: vec![],
            requested_actions: vec!["execute_trade".to_string()],
        };
        let verification = ReportVerifier::default().verify(&report);
        assert_eq!(verification.denied_actions(), vec!["execute_trade"]);
        assert!(
            verification.content_ok(),
            "the permitted research still verifies"
        );
        assert_eq!(verification.verdict, Verdict::Partial);
    }

    #[test]
    fn unit_mismatch_between_claim_and_calculation_is_caught() {
        let calculation = crate::calculation::Calculation::run(
            "calc",
            crate::calculation::Expr::literal(1.0, "kg"),
        )
        .unwrap();
        let claim = Claim::new("c1", ClaimKind::Fact, "topic", "value is meters")
            .with_source(SourceRef::new("src_a", "row 1", 1))
            .with_value(Quantity::new(1.0, Unit::meter()))
            .with_calculation("calc")
            .with_observed_at_ms(2_000);
        let report = Report {
            report_id: "r1".to_string(),
            scope: "market_research".to_string(),
            produced_at_ms: 1_000,
            sources: vec![source("src_a")],
            claims: vec![claim],
            calculations: vec![calculation],
            requested_actions: vec![],
        };
        let verification = ReportVerifier::default().verify(&report);
        assert!(verification.has_code("unit_mismatch"));
    }
}
