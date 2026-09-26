//! Report verification: citation support, freshness, arithmetic, uncertainty,
//! scope and action permission (WA07.P4.T4).
//!
//! The verifier is independent of the report author. It re-checks citations
//! against the source corpus the adapter actually captured — never against the
//! source list a report carries — re-evaluates every calculation, requires
//! confidence for estimates, flags stale or publication-unknown sources, keeps
//! contradictory claims for review, and refuses any trading action — market
//! research never carries trading permission.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::calculation::Calculation;
use crate::claim::{find_contradictions, Claim, ClaimKind};
use crate::error::ResearchError;
use crate::source::{SourceLedger, SourceRecord};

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

    /// Verify a report against the corpus the adapter actually captured.
    ///
    /// `captured` is the authoritative ledger. A citation resolves only
    /// against a record that went through `SourceRecord::capture`, and every
    /// source a report carries must reproduce its own snapshot hash and agree
    /// with the captured one — a self-consistent forgery is still a forgery.
    pub fn verify(&self, report: &Report, captured: &SourceLedger) -> VerificationReport {
        let mut result = VerificationReport {
            verdict: Verdict::Passed,
            issues: Vec::new(),
            actions: Vec::new(),
        };

        // Every source the report carries must reproduce its own hash, and
        // must be the snapshot the adapter captured rather than one written
        // by the caller.
        for source in &report.sources {
            if let Some(reason) = snapshot_problem(source, captured.get(&source.source_id)) {
                result.push(
                    "snapshot_mismatch",
                    Severity::Error,
                    source.source_id.clone(),
                    reason,
                );
            }
        }

        let sources: BTreeMap<&str, &SourceRecord> = captured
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
                        format!(
                            "source {:?} was never captured, so it is not evidence",
                            reference.source_id
                        ),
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

/// Why a report's own copy of a source may not stand as evidence, if it may
/// not. `captured` is the ledger record for the same id, when one was ever
/// captured. A record nobody captured is not a snapshot problem: the citation
/// check reports it as a fabricated citation.
fn snapshot_problem(source: &SourceRecord, captured: Option<&SourceRecord>) -> Option<String> {
    if !source.matches_snapshot(&source.extraction) {
        return Some(format!(
            "snapshot_sha256 {} does not reproduce the extraction it carries",
            source.snapshot_sha256
        ));
    }
    match captured {
        Some(record) if record.snapshot_sha256 != source.snapshot_sha256 => Some(format!(
            "snapshot {} diverges from the captured snapshot {}",
            source.snapshot_sha256, record.snapshot_sha256
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claim::{Claim, ClaimKind, SourceRef};
    use crate::normalize::{Quantity, Unit};
    use crate::source::{sha256_hex, SourceRecord};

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

    fn ledger(sources: Vec<SourceRecord>) -> SourceLedger {
        sources.into_iter().collect()
    }

    fn report_over(sources: Vec<SourceRecord>, claim: Claim) -> Report {
        Report {
            report_id: "r1".to_string(),
            scope: "market_research".to_string(),
            produced_at_ms: 1_000,
            sources,
            claims: vec![claim],
            calculations: vec![],
            requested_actions: vec![],
        }
    }

    fn fact_citing(source_id: &str) -> Claim {
        Claim::new("c1", ClaimKind::Fact, "topic", "value is 10")
            .with_source(SourceRef::new(source_id, "row 1", 1))
            .with_observed_at_ms(2_000)
    }

    #[test]
    fn a_sound_report_passes() {
        let sources = vec![source("src_a")];
        let report = report_over(sources.clone(), fact_citing("src_a"));
        let verification = ReportVerifier::default().verify(&report, &ledger(sources));
        assert_eq!(verification.verdict, Verdict::Passed);
        assert!(verification.content_ok());
    }

    #[test]
    fn a_fabricated_citation_fails() {
        let report = report_over(vec![], fact_citing("missing"));
        let verification = ReportVerifier::default().verify(&report, &ledger(vec![]));
        assert_eq!(verification.verdict, Verdict::Failed);
        assert!(verification.has_code("fabricated_citation"));
    }

    #[test]
    fn a_source_the_report_invents_is_not_evidence() {
        // The report carries its own perfectly self-consistent record for a
        // source that never went through `capture`.
        let invented = source("src_ghost");
        let report = report_over(vec![invented], fact_citing("src_ghost"));
        let verification = ReportVerifier::default().verify(&report, &ledger(vec![]));
        assert_eq!(verification.verdict, Verdict::Failed);
        assert!(verification.has_code("fabricated_citation"));
    }

    #[test]
    fn a_snapshot_hash_that_does_not_match_its_content_is_rejected() {
        let mut tampered = source("src_a");
        tampered.extraction = "value: 999".to_string();
        let report = report_over(vec![tampered], fact_citing("src_a"));
        let verification = ReportVerifier::default().verify(&report, &ledger(vec![]));
        assert_eq!(verification.verdict, Verdict::Failed);
        assert!(verification.has_code("snapshot_mismatch"));
    }

    #[test]
    fn a_forged_snapshot_over_a_captured_source_is_rejected() {
        // Self-consistent: the hash matches the extraction it was written
        // with. It still is not the snapshot the adapter captured.
        let mut forged = source("src_a");
        forged.extraction = "value: 999".to_string();
        forged.snapshot_sha256 = sha256_hex(&forged.extraction);
        let report = report_over(vec![forged], fact_citing("src_a"));
        let verification =
            ReportVerifier::default().verify(&report, &ledger(vec![source("src_a")]));
        assert_eq!(verification.verdict, Verdict::Failed);
        assert!(verification.has_code("snapshot_mismatch"));
    }

    #[test]
    fn freshness_and_publication_come_from_the_captured_snapshot() {
        // The report relabels the provenance of both sources; only the record
        // the adapter captured may decide.
        let mut relabelled_dated = source("src_dated");
        relabelled_dated.retrieved_at_ms = 999_999;
        relabelled_dated.publication_time_ms = Some(1_000);
        let mut relabelled_undated = source("src_undated");
        relabelled_undated.publication_time_ms = Some(1_000);
        let report = Report {
            report_id: "r1".to_string(),
            scope: "market_research".to_string(),
            produced_at_ms: 1_000_000_000,
            sources: vec![relabelled_dated, relabelled_undated],
            claims: vec![
                Claim::new("c_dated", ClaimKind::Fact, "t", "value is 10")
                    .with_source(SourceRef::new("src_dated", "row 1", 1))
                    .with_observed_at_ms(2_000),
                Claim::new("c_undated", ClaimKind::Fact, "t", "value is 10")
                    .with_source(SourceRef::new("src_undated", "row 1", 1))
                    .with_observed_at_ms(2_000),
            ],
            calculations: vec![],
            requested_actions: vec![],
        };

        // Captured: `src_dated` was published after the claim observed it and
        // both snapshots are far older than the freshness budget.
        let mut captured_dated = source("src_dated");
        captured_dated.retrieved_at_ms = 1;
        captured_dated.publication_time_ms = Some(3_000);
        let mut captured_undated = source("src_undated");
        captured_undated.retrieved_at_ms = 1;
        captured_undated.publication_time_ms = None;

        let verification = ReportVerifier::default()
            .verify(&report, &ledger(vec![captured_dated, captured_undated]));
        assert!(verification.has_code("time_mismatch"));
        assert!(verification.has_code("publication_unknown"));
        assert!(verification.has_code("stale_source"));
    }

    #[test]
    fn a_trading_action_is_refused_without_failing_the_report() {
        let sources = vec![source("src_a")];
        let mut report = report_over(sources.clone(), fact_citing("src_a"));
        report.requested_actions = vec!["execute_trade".to_string()];
        let verification = ReportVerifier::default().verify(&report, &ledger(sources));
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
        let sources = vec![source("src_a")];
        let report = Report {
            report_id: "r1".to_string(),
            scope: "market_research".to_string(),
            produced_at_ms: 1_000,
            sources: sources.clone(),
            claims: vec![claim],
            calculations: vec![calculation],
            requested_actions: vec![],
        };
        let verification = ReportVerifier::default().verify(&report, &ledger(sources));
        assert!(verification.has_code("unit_mismatch"));
    }
}
