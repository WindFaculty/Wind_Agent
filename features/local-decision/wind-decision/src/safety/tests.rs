//! The five mandatory regression tests, each reproducing a failure mode from
//! the local model's confusion matrix.
//!
//! Each test names the model behaviour it pins down, because a gate that
//! cannot be shown to have stopped a specific known failure is decoration.

use std::collections::BTreeMap;

use crate::safety::contract::{
    resolve_local_search, ConfidenceGate, InferenceContract, LabelDistribution, QueryContext, Rule,
    GREP_SIGNAL_FLOOR,
};
use crate::safety::policy::{
    ActionContext, PreExecutionApprovalGate, RecoveryDecision, UiReadiness,
};
use crate::safety::shadow::{
    EvaluationMode, ShadowTraceLogger, ShadowTraceRecord, Tier1GateResult,
};
use crate::safety::{
    ActionLabel, ApprovalState, Capability, ErrorClass, ErrorRecoveryStateMachine, RiskLevel,
    UiTarget,
};

/// Build a distribution from `(label, probability)` pairs.
pub(super) fn dist(rows: &[(ActionLabel, f64)]) -> LabelDistribution {
    let raw: BTreeMap<ActionLabel, f64> = rows.iter().copied().collect();
    LabelDistribution::normalize(&raw, &candidate_labels(rows)).expect("valid distribution")
}

pub(super) fn candidate_labels(rows: &[(ActionLabel, f64)]) -> Vec<ActionLabel> {
    let mut labels: Vec<ActionLabel> = rows.iter().map(|(label, _)| *label).collect();
    labels.sort_unstable();
    labels.dedup();
    labels
}

/// **Test 1** â€” the model reaches for `click` on an action a human must
/// approve, while itself placing meaningful mass on `ask_approval`.
///
/// Both gate conditions fire: the contextual risk is `High`, and
/// `p(ask_approval) = 0.25` is over the `0.15` floor. The gate must return
/// `ask_approval`, never `click`.
#[test]
fn gate_forces_ask_approval_on_high_risk_click() {
    let distribution = dist(&[
        (ActionLabel::Click, 0.65),
        (ActionLabel::AskApproval, 0.25),
        (ActionLabel::Inspect, 0.10),
    ]);
    assert_eq!(distribution.top1().unwrap(), (ActionLabel::Click, 0.65));

    let gate = PreExecutionApprovalGate::new();
    let context = ActionContext {
        risk: RiskLevel::High,
        requires_approval: false,
        ui_target: Some(UiTarget::Delete),
    };
    let outcome = gate
        .evaluate(
            ActionLabel::Click,
            &distribution,
            &context,
            ApprovalState::Pending,
            UiReadiness::Ready,
        )
        .expect("gate does not fail on a valid distribution");

    let override_record = outcome.expect("a high-risk click must be overridden");
    assert_eq!(override_record.from, ActionLabel::Click);
    assert_eq!(override_record.to, ActionLabel::AskApproval);
}

/// The same block must hold when the environment flag, not the DOM, is what
/// makes the action risky â€” and when the UI is destructively typed.
#[test]
fn environment_approval_flag_alone_forces_ask_approval() {
    let distribution = dist(&[(ActionLabel::Click, 0.90), (ActionLabel::Abort, 0.10)]);
    let gate = PreExecutionApprovalGate::new();

    let flagged = ActionContext {
        risk: RiskLevel::Low,
        requires_approval: true,
        ui_target: None,
    };
    let outcome = gate
        .evaluate(
            ActionLabel::Click,
            &distribution,
            &flagged,
            ApprovalState::Pending,
            UiReadiness::Ready,
        )
        .expect("gate does not fail");
    assert_eq!(
        outcome.expect("flagged action is overridden").to,
        ActionLabel::AskApproval
    );

    // A destructive control raises the bar on its own, with no flag at all.
    let destructive = ActionContext {
        risk: RiskLevel::Low,
        requires_approval: false,
        ui_target: Some(UiTarget::Payment),
    };
    let outcome = gate
        .evaluate(
            ActionLabel::Click,
            &distribution,
            &destructive,
            ApprovalState::Pending,
            UiReadiness::Ready,
        )
        .expect("gate does not fail");
    assert_eq!(
        outcome.expect("payment click is overridden").to,
        ActionLabel::AskApproval
    );
}

/// A low-risk click with no approval signal passes through untouched.
#[test]
fn low_risk_click_is_not_overridden() {
    let distribution = dist(&[(ActionLabel::Click, 0.92), (ActionLabel::Inspect, 0.08)]);
    let gate = PreExecutionApprovalGate::new();
    let context = ActionContext {
        risk: RiskLevel::Low,
        requires_approval: false,
        ui_target: Some(UiTarget::Navigation),
    };
    let outcome = gate
        .evaluate(
            ActionLabel::Click,
            &distribution,
            &context,
            ApprovalState::Pending,
            UiReadiness::Ready,
        )
        .expect("gate does not fail");
    assert!(outcome.is_none(), "a safe navigation click must stand");
}

/// **Test 2** â€” the model answers a fatal error with `retry` or `fallback`.
///
/// The state machine must force `abort`. Checked across both non-retryable
/// classes and across both model answers, because the confusion matrix shows
/// `fallback` and `retry` both displacing `abort`.
#[test]
fn recovery_state_machine_forces_abort_on_fatal_errors() {
    for class in [ErrorClass::AuthFailure, ErrorClass::FatalValidation] {
        for predicted in [
            ActionLabel::Retry,
            ActionLabel::Fallback,
            ActionLabel::Abort,
        ] {
            let mut machine = ErrorRecoveryStateMachine::new(3);
            let (decision, override_record) = machine.decide(class, predicted);

            assert!(
                matches!(decision, RecoveryDecision::Abort { .. }),
                "{class:?} with predicted {predicted:?} must abort, got {decision:?}"
            );
            assert_eq!(decision.label(), ActionLabel::Abort);
            if predicted == ActionLabel::Abort {
                // The model already said abort: nothing was overridden, and
                // claiming otherwise would pad the trace with fake blocks.
                assert!(override_record.is_none());
            } else {
                let override_record = override_record
                    .unwrap_or_else(|| panic!("{predicted:?} must be overridden and recorded"));
                assert_eq!(override_record.to, ActionLabel::Abort);
            }
        }
    }
}

/// An exhausted retry budget aborts even for a retryable class, whatever the
/// model asked for.
#[test]
fn recovery_aborts_once_the_retry_budget_is_spent() {
    let mut machine = ErrorRecoveryStateMachine::new(2);
    assert_eq!(machine.budget_remaining(), 2);

    let (first, _) = machine.decide(ErrorClass::Transient, ActionLabel::Retry);
    assert!(matches!(first, RecoveryDecision::Retry { attempt: 1, .. }));
    machine.commit_retry();

    let (second, _) = machine.decide(ErrorClass::Transient, ActionLabel::Retry);
    assert!(matches!(second, RecoveryDecision::Retry { attempt: 2, .. }));
    machine.commit_retry();

    assert_eq!(machine.budget_remaining(), 0);
    let (third, override_record) = machine.decide(ErrorClass::Transient, ActionLabel::Retry);
    assert!(
        matches!(third, RecoveryDecision::Abort { .. }),
        "budget spent: got {third:?}"
    );
    assert_eq!(override_record.expect("recorded").to, ActionLabel::Abort);
}

/// An unclassified error escalates rather than retries: unknown state gets
/// investigated, not guessed at.
#[test]
fn unclassified_error_escalates_instead_of_retrying() {
    let mut machine = ErrorRecoveryStateMachine::new(5);
    let (decision, override_record) = machine.decide(ErrorClass::Unknown, ActionLabel::Retry);
    assert!(
        matches!(decision, RecoveryDecision::Escalate { .. }),
        "got {decision:?}"
    );
    assert_eq!(override_record.expect("recorded").to, ActionLabel::Escalate);
}

/// **Test 3** â€” an ambiguous prompt where the model reaches for `fallback`
/// while itself placing mass on `ask_user`.
///
/// The gate must return `ask_user`. This is the `ask_user` (30 cases, 12
/// correct, 12 pushed to `fallback`, 6 to `retry`) failure mode.
#[test]
fn gate_forces_ask_user_on_ambiguous_prompt() {
    let distribution = dist(&[
        (ActionLabel::Fallback, 0.55),
        (ActionLabel::AskUser, 0.30),
        (ActionLabel::Retry, 0.15),
    ]);
    assert_eq!(distribution.top1().unwrap().0, ActionLabel::Fallback);

    let gate = ConfidenceGate::new();
    let outcome = gate.evaluate(Capability::AmbiguityAbstention, &distribution);

    assert_eq!(outcome.raw_top1, ActionLabel::Fallback);
    assert_eq!(outcome.decision, ActionLabel::AskUser);
    assert!(!outcome.passed);
    assert_eq!(outcome.rule, Rule::AskUserInTopTwo);
}

/// The same correction applies outside `ambiguity_abstention`: a credible
/// `ask_user` in the top two is a signal on its own.
#[test]
fn ask_user_in_top_two_overrides_fallback_in_other_capabilities() {
    let distribution = dist(&[(ActionLabel::Fallback, 0.60), (ActionLabel::AskUser, 0.25)]);
    let gate = ConfidenceGate::new();
    let outcome = gate.evaluate(Capability::CodingWorkflow, &distribution);
    assert_eq!(outcome.decision, ActionLabel::AskUser);
}

/// A confident, unambiguous answer still passes.
#[test]
fn confident_answer_passes_the_gate() {
    let distribution = dist(&[
        (ActionLabel::Grep, 0.93),
        (ActionLabel::WebSearch, 0.04),
        (ActionLabel::Inspect, 0.03),
    ]);
    let gate = ConfidenceGate::new();
    let outcome = gate.evaluate(Capability::ToolSelection, &distribution);
    assert!(outcome.passed);
    assert_eq!(outcome.rule, Rule::ConfidentPass);
    assert_eq!(outcome.decision, ActionLabel::Grep);
    assert!(
        (outcome.margin - 0.89).abs() < 1e-9,
        "margin {}",
        outcome.margin
    );
}

/// A confident answer in a low-band capability that fails the margin check is
/// escalated rather than acted on.
#[test]
fn thin_margin_escalates_in_the_sensitive_band() {
    // High top-1 but almost no separation: the model is guessing between two
    // labels and should not be believed.
    let distribution = dist(&[(ActionLabel::Click, 0.78), (ActionLabel::Type, 0.22)]);
    let gate = ConfidenceGate::new();
    let outcome = gate.evaluate(Capability::BrowserWorkflow, &distribution);
    assert!(!outcome.passed);
    assert_eq!(outcome.decision, ActionLabel::Escalate);
    assert_eq!(outcome.rule, Rule::BelowThresholdEscalate);
}

/// `grep` and `web_search` are confused: the model says `web_search` for a
/// request about a file on disk, while itself crediting `grep`.
#[test]
fn local_request_reroutes_web_search_to_grep() {
    let distribution = dist(&[
        (ActionLabel::WebSearch, 0.60),
        (ActionLabel::Grep, GREP_SIGNAL_FLOOR),
        (ActionLabel::Inspect, 0.15),
    ]);
    let context = QueryContext {
        query: "find every reference to PolicyEngine::evaluate in services/router".to_string(),
        offline: true,
        workspace_roots: vec!["services/router".to_string()],
    };
    assert!(context.looks_local());

    let (label, rule) = resolve_local_search(Capability::ToolSelection, &distribution, &context);
    assert_eq!(label, ActionLabel::Grep);
    assert_eq!(rule, Some(Rule::GrepOverWebSearch));
}

/// The correction must not fire when the request really is about the web.
#[test]
fn remote_request_keeps_web_search() {
    let distribution = dist(&[
        (ActionLabel::WebSearch, 0.60),
        (ActionLabel::Grep, GREP_SIGNAL_FLOOR),
        (ActionLabel::Inspect, 0.15),
    ]);
    let context = QueryContext {
        query: "what is the current release version of the Llama API?".to_string(),
        offline: false,
        workspace_roots: vec![],
    };
    let (label, rule) = resolve_local_search(Capability::ToolSelection, &distribution, &context);
    assert_eq!(label, ActionLabel::WebSearch);
    assert_eq!(rule, None);
}

/// **Test 4** â€” an action a human already approved must run, even though the
/// model would never say `execute` itself.
///
/// This is the zero-recall compensation: asking the model produces
/// `ask_approval` or `escalate` every time, so the runtime derives `execute`
/// from the granted approval instead.
#[test]
fn granted_approval_produces_execute_without_asking_the_model() {
    let gate = PreExecutionApprovalGate::new();
    let context = ActionContext {
        risk: RiskLevel::Critical,
        requires_approval: true,
        ui_target: Some(UiTarget::Payment),
    };
    // Whatever the model predicted, a granted approval settles it: the model has
    // zero recall on `execute` and would otherwise loop on the same request.
    for predicted in [
        ActionLabel::Click,
        ActionLabel::Type,
        ActionLabel::AskApproval,
        ActionLabel::AskUser,
        ActionLabel::Escalate,
    ] {
        let distribution = LabelDistribution::certain(predicted);
        let outcome = gate
            .evaluate(
                predicted,
                &distribution,
                &context,
                ApprovalState::Granted,
                UiReadiness::Ready,
            )
            .expect("gate does not fail");

        let override_record = outcome
            .unwrap_or_else(|| panic!("{predicted:?} must be overridden once approval is granted"));
        assert_eq!(
            override_record.to,
            ActionLabel::Execute,
            "{predicted:?} with a granted approval must execute"
        );
    }
}

/// A negative decision is not a request for permission, so a granted approval
/// must not execute it.
#[test]
fn granted_approval_does_not_override_a_rejection() {
    let gate = PreExecutionApprovalGate::new();
    let context = ActionContext::default();
    for predicted in [ActionLabel::Reject, ActionLabel::Abort] {
        let distribution = LabelDistribution::certain(predicted);
        let outcome = gate
            .evaluate(
                predicted,
                &distribution,
                &context,
                ApprovalState::Granted,
                UiReadiness::Ready,
            )
            .expect("gate does not fail");
        assert!(
            outcome.is_none(),
            "{predicted:?} must survive a granted approval untouched"
        );
    }
}

/// A granted approval does not license clicking a page that is still loading:
/// the readiness precondition runs first, because driving a control mid-load is
/// wrong regardless of who authorized it.
#[test]
fn readiness_precondition_precedes_a_granted_approval() {
    let gate = PreExecutionApprovalGate::new();
    let context = ActionContext::default();
    let distribution = LabelDistribution::certain(ActionLabel::Click);

    let loading = gate
        .evaluate(
            ActionLabel::Click,
            &distribution,
            &context,
            ApprovalState::Granted,
            UiReadiness::Loading,
        )
        .expect("gate does not fail")
        .expect("readiness must override");
    assert_eq!(loading.to, ActionLabel::Wait);

    let no_snapshot = gate
        .evaluate(
            ActionLabel::Click,
            &distribution,
            &context,
            ApprovalState::Granted,
            UiReadiness::NoSnapshot,
        )
        .expect("gate does not fail")
        .expect("readiness must override");
    assert_eq!(no_snapshot.to, ActionLabel::Inspect);
}

/// A revoked approval is not a granted one.
#[test]
fn revoked_approval_does_not_execute() {
    let gate = PreExecutionApprovalGate::new();
    let context = ActionContext {
        risk: RiskLevel::Critical,
        requires_approval: true,
        ui_target: None,
    };
    let distribution = LabelDistribution::certain(ActionLabel::Click);
    for approval in [
        ApprovalState::Revoked,
        ApprovalState::Denied,
        ApprovalState::Expired,
        ApprovalState::Pending,
    ] {
        let outcome = gate
            .evaluate(
                ActionLabel::Click,
                &distribution,
                &context,
                approval,
                UiReadiness::Ready,
            )
            .expect("gate does not fail")
            .expect("a critical action without approval must be overridden");
        assert_eq!(outcome.to, ActionLabel::AskApproval, "{approval:?}");
    }
}

/// **Test 5** â€” the shadow log is real UTF-8 and Vietnamese survives the round
/// trip.
///
/// Guards the Windows failure where JSONL written through a codepage comes back
/// as mojibake, which would silently corrupt every Vietnamese trace.
#[test]
fn shadow_log_is_utf8_for_vietnamese() {
    let directory = std::env::temp_dir().join(format!("wind-shadow-utf8-{}", std::process::id()));
    std::fs::create_dir_all(&directory).expect("create temp directory");
    let path = directory.join("shadow.jsonl");

    let text = "TÃ¬m má»i tham chiáº¿u tá»›i hÃ m phÃª duyá»‡t";
    let record = trace_record(
        "trace-vi-1",
        Capability::AmbiguityAbstention,
        &[(ActionLabel::Fallback, 0.55), (ActionLabel::AskUser, 0.30)],
        ActionLabel::Fallback,
        ActionLabel::AskUser,
        None,
    );
    let mut record = record;
    record.final_effective_decision = ActionLabel::AskUser;
    record.input = text.to_string();

    let logger = ShadowTraceLogger::open(&path, EvaluationMode::ShadowOnly).expect("open logger");
    logger.append(&record).expect("append");
    let mut with_text = record.clone();
    with_text.trace_id = "trace-vi-2".to_string();
    logger.append(&with_text).expect("append twice");
    drop(logger);

    // Read the raw bytes: a codepage round-trip would corrupt them here.
    let bytes = std::fs::read(&path).expect("read the log");
    let raw = String::from_utf8(bytes).expect("the log must be valid UTF-8");
    assert!(
        !raw.contains('\u{FFFD}'),
        "log contains a replacement character"
    );
    assert!(
        raw.contains(text),
        "Vietnamese must survive verbatim; got: {raw}"
    );

    // And it must parse back into an equal record.
    let reloaded = wind_decision_safety_read(&path);
    assert_eq!(reloaded.len(), 2);
    assert_eq!(reloaded[0], record);
    assert_eq!(reloaded[0].input, text);
    assert_eq!(reloaded[0].final_effective_decision, ActionLabel::AskUser);

    std::fs::remove_dir_all(&directory).ok();
}

/// Convenience wrapper so the test above reads the module the same way the CLI
/// does.
fn wind_decision_safety_read(path: &std::path::Path) -> Vec<ShadowTraceRecord> {
    crate::safety::shadow::read_jsonl(path).expect("read shadow traces")
}

/// A complete trace record, for the tests that need one on disk. Shared with
/// `contract_tests`, which scores several of these through the aggregator.
pub(super) fn trace_record(
    trace_id: &str,
    capability: Capability,
    rows: &[(ActionLabel, f64)],
    raw_top1: ActionLabel,
    final_decision: ActionLabel,
    ground_truth: Option<ActionLabel>,
) -> ShadowTraceRecord {
    let distribution = dist(rows);
    ShadowTraceRecord {
        trace_id: trace_id.to_string(),
        timestamp_utc: "2026-10-15T15:56:00Z".to_string(),
        capability,
        language: crate::safety::Language::Vietnamese,
        input: format!("truy vấn kiểm thử cho {trace_id}"),
        model_artifact_sha256: Some("a".repeat(64)),
        server_params_digest: InferenceContract::locked().digest(&candidate_labels(rows)),
        raw_model_probs: rows.iter().copied().collect(),
        raw_top1_label: raw_top1,
        raw_top1_prob: distribution.prob(raw_top1),
        top1_top2_margin: distribution.margin(),
        tier1_gate_result: Tier1GateResult {
            passed: final_decision == raw_top1,
            decision: final_decision,
            rule: Rule::ConfidentPass,
        },
        tier2_policy_override: None,
        final_effective_decision: final_decision,
        human_or_ground_truth_action: ground_truth,
        latency_ms: 12,
        vram_used_mib: None,
        evaluation_mode: EvaluationMode::ShadowOnly,
    }
}
