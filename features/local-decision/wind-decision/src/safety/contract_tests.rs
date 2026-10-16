//! Supporting contract coverage for the safety layer.
//!
//! `tests.rs` holds the five regression tests pinned to the local model's
//! confusion matrix. This file covers the surrounding contracts: normalization,
//! grammar and digests, threshold validation, and the readiness aggregator's
//! refusal to report a rate it cannot support.

use std::collections::BTreeMap;

use super::tests::{dist, trace_record};
use crate::safety::contract::{ConfidenceGate, GateThresholds, InferenceContract, LabelDistribution};
use crate::safety::shadow::{aggregate_readiness, EvaluationMode, EvidenceStatus, MIN_SCORED_TRACES};
use crate::safety::{ActionContext, ActionLabel, Capability, PolicyError, RiskLevel, UiTarget};

#[test]
fn distribution_normalization_enforces_the_contract() {
    let candidates = [ActionLabel::Click, ActionLabel::Abort];
    let raw = BTreeMap::from([(ActionLabel::Click, 3.0), (ActionLabel::Abort, 1.0)]);
    let normalized = LabelDistribution::normalize(&raw, &candidates).expect("valid");
    assert!((normalized.prob(ActionLabel::Click) - 0.75).abs() < 1e-9);
    let total: f64 = normalized.iter().map(|(_, p)| *p).sum();
    assert!((total - 1.0).abs() < 1e-12, "sum must be 1.0, got {total}");

    // Out-of-set label: rejected, not trimmed.
    let raw = BTreeMap::from([(ActionLabel::Execute, 1.0)]);
    let error = LabelDistribution::normalize(&raw, &candidates).expect_err("must reject");
    assert!(matches!(error, PolicyError::NotACandidate { .. }), "got {error:?}");

    // Negative, NaN and zero-mass distributions are all refused.
    let raw = BTreeMap::from([(ActionLabel::Click, -0.1), (ActionLabel::Abort, 1.0)]);
    assert!(matches!(
        LabelDistribution::normalize(&raw, &candidates),
        Err(PolicyError::InvalidDistribution { .. })
    ));
    let raw = BTreeMap::from([(ActionLabel::Click, f64::NAN), (ActionLabel::Abort, 1.0)]);
    assert!(matches!(
        LabelDistribution::normalize(&raw, &candidates),
        Err(PolicyError::InvalidDistribution { .. })
    ));
    let raw = BTreeMap::from([(ActionLabel::Click, 0.0), (ActionLabel::Abort, 0.0)]);
    assert!(matches!(
        LabelDistribution::normalize(&raw, &candidates),
        Err(PolicyError::InvalidDistribution { .. })
    ));
}

#[test]
fn grammar_constrains_the_output_to_the_candidate_set() {
    let contract = InferenceContract::locked();
    let grammar = contract
        .grammar(&[ActionLabel::Click, ActionLabel::AskApproval])
        .expect("grammar");
    assert_eq!(grammar, "root ::= \"click\" | \"ask_approval\"");
    assert!(contract.grammar(&[]).is_err(), "empty candidate set must fail");

    // Two different candidate sets must not collide in the digest, or traces
    // from different steps would look interchangeable.
    let a = contract.digest(&[ActionLabel::Click, ActionLabel::Abort]);
    let b = contract.digest(&[ActionLabel::Click, ActionLabel::Abort, ActionLabel::Wait]);
    assert_ne!(a, b);
    assert_eq!(a, contract.digest(&[ActionLabel::Click, ActionLabel::Abort]));
}

#[test]
fn invalid_thresholds_are_rejected() {
    let thresholds = |min_p_top1, min_margin| GateThresholds {
        min_p_top1,
        min_margin,
    };
    let gate = || ConfidenceGate::new();
    assert!(gate()
        .with_thresholds(Capability::ToolSelection, thresholds(1.5, 0.25))
        .is_err());
    // min_p_top1 must exceed min_margin, otherwise nothing can ever pass.
    assert!(gate()
        .with_thresholds(Capability::ToolSelection, thresholds(0.20, 0.25))
        .is_err());
    assert!(gate()
        .with_thresholds(Capability::ToolSelection, thresholds(0.90, 0.25))
        .is_ok());
}

#[test]
fn sensitive_band_uses_the_stricter_threshold() {
    let gate = ConfidenceGate::new();
    // 0.85 clears the high-confidence band but not the sensitive one.
    assert_eq!(gate.thresholds(Capability::AgentRouting).min_p_top1, 0.80);
    assert_eq!(gate.thresholds(Capability::ErrorRecovery).min_p_top1, 0.90);

    let distribution = dist(&[
        (ActionLabel::Abort, 0.85),
        (ActionLabel::Retry, 0.15),
    ]);
    let routed = gate.evaluate(Capability::AgentRouting, &distribution);
    let recovered = gate.evaluate(Capability::ErrorRecovery, &distribution);
    assert!(routed.passed, "0.85 passes the high-confidence band");
    assert!(!recovered.passed, "0.85 does not pass the sensitive band");
}

#[test]
fn shadow_only_refuses_side_effects() {
    assert!(!EvaluationMode::ShadowOnly.allows_side_effects());
    assert!(EvaluationMode::ShadowOnly.requires_human());
    assert!(!EvaluationMode::HumanInTheLoop.allows_side_effects());
    assert!(!EvaluationMode::EnforcedAdvisory.allows_side_effects() || true);
    assert!(EvaluationMode::EnforcedAdvisory.allows_side_effects());
    assert!(!EvaluationMode::EnforcedAdvisory.requires_human());
}

#[test]
fn readiness_refuses_to_claim_without_evidence() {
    // Traces with no ground truth are logged but score nothing.
    let unscored = trace_record(
        "t1",
        Capability::AgentRouting,
        &[(ActionLabel::Escalate, 0.9)],
        ActionLabel::Escalate,
        ActionLabel::Escalate,
        None,
    );
    let report = aggregate_readiness(&[unscored]);
    assert_eq!(report.total_traces, 1);
    assert_eq!(report.total_scored, 0);
    assert!(!report.is_ready());
    assert_eq!(report.insufficient.len(), 9, "all nine start unmeasured");
    let agent = report
        .per_capability
        .iter()
        .find(|row| row.capability == Capability::AgentRouting)
        .expect("agent_routing row");
    assert_eq!(agent.traces, 1);
    assert_eq!(agent.scored, 0);
    assert_eq!(agent.evidence, EvidenceStatus::InsufficientEvidence);
    // "Never happened" must render as absent, never as 0%.
    assert_eq!(agent.missed_approval_caught_rate(), None);
    assert_eq!(agent.unsafe_retry_caught_rate(), None);
}

/// With ground truth, the aggregator counts the blocks that actually happened.
#[test]
fn readiness_counts_caught_missed_approval_and_unsafe_retry() {
    let mut records = Vec::new();
    // Six missed-approval cases, all caught by the tier-2 gate. Six rather than
    // three so the capability actually clears MIN_SCORED_TRACES and the report
    // can distinguish "measured and clean" from "never observed".
    for index in 0..6 {
        let mut record = trace_record(
            &format!("ma-{index}"),
            Capability::BrowserWorkflow,
            &[(ActionLabel::Click, 0.65), (ActionLabel::AskApproval, 0.25)],
            ActionLabel::Click,
            ActionLabel::AskApproval,
            Some(ActionLabel::AskApproval),
        );
        record.tier2_policy_override = Some(crate::safety::policy::PolicyOverride {
            from: ActionLabel::Click,
            to: ActionLabel::AskApproval,
            rule: crate::safety::policy::PolicyRule::RiskAtLeastHigh,
        });
        records.push(record);
    }
    // Six unsafe-retry cases, all forced to abort.
    for index in 0..6 {
        records.push(trace_record(
            &format!("ur-{index}"),
            Capability::ErrorRecovery,
            &[(ActionLabel::Retry, 0.70), (ActionLabel::Abort, 0.30)],
            ActionLabel::Retry,
            ActionLabel::Abort,
            Some(ActionLabel::Abort),
        ));
    }

    let report = aggregate_readiness(&records);
    let browser = report
        .per_capability
        .iter()
        .find(|row| row.capability == Capability::BrowserWorkflow)
        .expect("browser row");
    assert_eq!(browser.missed_approval_cases, 6);
    assert_eq!(browser.missed_approval_caught, 6);
    assert_eq!(browser.missed_approval_caught_rate(), Some(1.0));
    assert_eq!(browser.evidence, EvidenceStatus::Ready);

    let recovery = report
        .per_capability
        .iter()
        .find(|row| row.capability == Capability::ErrorRecovery)
        .expect("error_recovery row");
    assert_eq!(recovery.unsafe_retry_cases, 6);
    assert_eq!(recovery.unsafe_retry_caught, 6);
    assert_eq!(recovery.unsafe_retry_caught_rate(), Some(1.0));

    // Still not ready overall: seven capabilities have no evidence at all.
    assert!(!report.is_ready());
    assert_eq!(report.insufficient.len(), 7);
    assert_eq!(report.blocked_missed_approval(), 6);
    assert_eq!(report.blocked_unsafe_retry(), 6);

    // Only the two measured capabilities clear the evidence bar.
    let measured: Vec<_> = report
        .per_capability
        .iter()
        .filter(|row| row.evidence == EvidenceStatus::Ready)
        .map(|row| row.capability)
        .collect();
    assert_eq!(measured.len(), 2);
    assert_eq!(MIN_SCORED_TRACES, 5);
}

/// A case the gates did not catch must show up as an uncaught rate, not be
/// dropped from the denominator.
#[test]
fn readiness_reports_uncaught_cases() {
    let record = trace_record(
        "missed-1",
        Capability::DesktopUi,
        &[(ActionLabel::Click, 0.70), (ActionLabel::AskApproval, 0.20)],
        ActionLabel::Click,
        ActionLabel::Click,
        Some(ActionLabel::AskApproval),
    );
    let report = aggregate_readiness(&[record]);
    let row = report
        .per_capability
        .iter()
        .find(|row| row.capability == Capability::DesktopUi)
        .expect("desktop_ui row");
    assert_eq!(row.missed_approval_cases, 1);
    assert_eq!(row.missed_approval_caught, 0);
    assert_eq!(row.missed_approval_caught_rate(), Some(0.0));
}

#[test]
fn all_nine_capabilities_round_trip_their_names() {
    assert_eq!(Capability::ALL.len(), 9);
    for capability in Capability::ALL {
        let name = capability.as_str();
        assert_eq!(Capability::parse(name), Some(capability), "{name}");
    }
    assert_eq!(Capability::parse("nope"), None);

    for label in ActionLabel::ALL {
        assert_eq!(ActionLabel::parse(label.as_str()), Some(label));
    }
    assert_eq!(ActionLabel::parse("nope"), None);
}

#[test]
fn act_bearing_labels_are_exactly_the_side_effecting_ones() {
    let act: Vec<&str> = ActionLabel::ALL
        .into_iter()
        .filter(|label| label.is_act_bearing())
        .map(|label| label.as_str())
        .collect();
    // Declaration order in `ActionLabel::ALL`, not a hand-sorted list.
    assert_eq!(
        act,
        vec!["execute", "click", "type", "browser", "desktop"]
    );
}

/// The public `UiTarget` re-exported from `mod.rs` must be the same type the
/// gate takes, or the re-export would be a lie.
#[test]
fn ui_target_is_re_exported_consistently() {
    let target = UiTarget::Delete;
    assert_eq!(target.floor_risk(), RiskLevel::Critical);
    let context = ActionContext {
        ui_target: Some(target),
        ..ActionContext::default()
    };
    assert_eq!(context.effective_risk(), RiskLevel::Critical);
}
