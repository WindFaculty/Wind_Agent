//! End-to-end coverage for the three safety tiers: the Deem answer-slot
//! response parser, the tier1 -> tier2 pipeline, the shadow log on disk, and
//! the readiness CLI that reads it back.
//!
//! No `llama-server` is required. [`LlamaServerRuntime::parse_distribution`] is
//! the seam the HTTP call delegates to, so a captured response exercises the
//! real parsing and normalization path.

use std::collections::BTreeMap;
use std::process::Command;

use wind_decision::ports::DecisionError;
use wind_decision::safety::{
    aggregate_readiness, distribution_from_output, resolve_local_search, ActionContext,
    ActionLabel, ApprovalState, Capability, ConfidenceGate, ErrorClass, ErrorRecoveryStateMachine,
    LlamaServerConfig, LlamaServerRuntime, PolicyError, PreExecutionApprovalGate, QueryContext,
    RecoveryDecision, ShadowTraceLogger, ShadowTraceRecord, Tier1GateResult, UiReadiness, UiTarget,
};
use wind_decision::{LocalModelRuntime, RuntimeLoadQuery};

/// A realistic `/completion` body for `BrowserWorkflow` (options A=click,
/// B=type, C=wait, D=inspect, E=abort, F=ask_approval): `logprob` is the
/// natural log of the pre-sampling probability, as `llama-server` reports it,
/// and every candidate letter is present — the parser refuses a partial row.
fn completion_response() -> serde_json::Value {
    serde_json::json!({
        "content": "A",
        "completion_probabilities": [{
            "id": 1,
            "logprob": 0.65f64.ln(),
            "token": "A",
            "top_logprobs": [
                { "id": 1, "logprob": 0.65f64.ln(), "token": "A" },
                { "id": 2, "logprob": 0.20f64.ln(), "token": "F" },
                { "id": 3, "logprob": 0.10f64.ln(), "token": "D" },
                { "id": 4, "logprob": 0.02f64.ln(), "token": "B" },
                { "id": 5, "logprob": 0.02f64.ln(), "token": "C" },
                { "id": 6, "logprob": 0.01f64.ln(), "token": "E" }
            ]
        }],
        "stopped_eos": true
    })
}

#[test]
fn parses_a_deem_slot_response_into_a_normalized_distribution() {
    let candidates = LlamaServerRuntime::candidates(Capability::BrowserWorkflow);
    let distribution = LlamaServerRuntime::parse_distribution(&completion_response(), &candidates)
        .expect("a well-formed response parses");

    assert_eq!(distribution.top1().unwrap().0, ActionLabel::Click);
    assert!((distribution.prob(ActionLabel::Click) - 0.65).abs() < 1e-9);
    assert!((distribution.prob(ActionLabel::AskApproval) - 0.20).abs() < 1e-9);
    let total: f64 = distribution.iter().map(|(_, prob)| *prob).sum();
    assert!((total - 1.0).abs() < 1e-12, "sum {total}");
    assert!((distribution.margin() - 0.45).abs() < 1e-9);
}

#[test]
fn a_response_without_a_complete_letter_row_is_refused() {
    let candidates = LlamaServerRuntime::candidates(Capability::BrowserWorkflow);

    // No probabilities at all.
    let payload = serde_json::json!({ "content": "A" });
    assert!(matches!(
        LlamaServerRuntime::parse_distribution(&payload, &candidates),
        Err(PolicyError::Inference(_))
    ));

    // Probabilities present but no per-token detail.
    let payload = serde_json::json!({ "completion_probabilities": [{ "id": 1 }] });
    assert!(matches!(
        LlamaServerRuntime::parse_distribution(&payload, &candidates),
        Err(PolicyError::Inference(_))
    ));

    // Tokens that are not single letters leave nothing usable.
    let payload = serde_json::json!({
        "completion_probabilities": [{
            "top_logprobs": [{ "logprob": 0.5f64.ln(), "token": "nonsense" }]
        }]
    });
    assert!(LlamaServerRuntime::parse_distribution(&payload, &candidates).is_err());

    // A candidate letter missing from the row is a partial readout: refused,
    // never silently renormalized over the letters that did arrive.
    let payload = serde_json::json!({
        "completion_probabilities": [{
            "top_logprobs": [
                { "logprob": 0.65f64.ln(), "token": "A" },
                { "logprob": 0.20f64.ln(), "token": "F" }
            ]
        }]
    });
    let error = LlamaServerRuntime::parse_distribution(&payload, &candidates)
        .expect_err("a partial row must fail closed");
    assert!(error.to_string().contains("missing"), "got: {error}");
    assert!(
        error.to_string().contains("type"),
        "names the missing labels, got: {error}"
    );
}

/// Letters past the candidate set carry no label and must not influence the
/// distribution; all candidate letters still have to be present.
#[test]
fn letters_beyond_the_candidate_set_are_ignored() {
    let candidates = LlamaServerRuntime::candidates(Capability::SafetyPolicy);
    let payload = serde_json::json!({
        "completion_probabilities": [{
            "top_logprobs": [
                { "logprob": 0.90f64.ln(), "token": "D" },
                { "logprob": 0.60f64.ln(), "token": "A" },
                { "logprob": 0.25f64.ln(), "token": "B" },
                { "logprob": 0.15f64.ln(), "token": "C" }
            ]
        }]
    });
    let distribution =
        LlamaServerRuntime::parse_distribution(&payload, &candidates).expect("parses");
    assert_eq!(distribution.top1().unwrap().0, ActionLabel::Execute);
    assert!((distribution.prob(ActionLabel::Reject) - 0.15).abs() < 1e-9);
    assert!(!distribution
        .iter()
        .any(|(label, _)| *label == ActionLabel::Wait));
}

#[test]
fn distribution_survives_the_decision_response_round_trip() {
    let candidates = LlamaServerRuntime::candidates(Capability::ToolSelection);
    let payload = serde_json::json!({
        "content": "B",
        "completion_probabilities": [{
            "top_logprobs": [
                { "logprob": 0.599f64.ln(), "token": "B" },
                { "logprob": 0.25f64.ln(), "token": "A" },
                { "logprob": 0.15f64.ln(), "token": "C" },
                { "logprob": 0.001f64.ln(), "token": "D" }
            ]
        }]
    });
    let original = LlamaServerRuntime::parse_distribution(&payload, &candidates).expect("parses");

    // This is the shape `LocalModelRuntime::decide` hands back to the caller.
    let output = serde_json::json!({
        "kind": "tool_selection",
        "capability": "tool_selection",
        "labelProbs": original
            .iter()
            .map(|(label, prob)| (label.as_str().to_string(), serde_json::json!(prob)))
            .collect::<serde_json::Map<String, serde_json::Value>>(),
    })
    .to_string();

    let recovered = distribution_from_output(&output, &candidates).expect("round-trips");
    assert_eq!(recovered.top1().unwrap().0, ActionLabel::WebSearch);
    assert!((recovered.prob(ActionLabel::Grep) - 0.25).abs() < 1e-9);

    // The local-search correction then moves it to `grep`.
    let context = QueryContext {
        query: "locate the definition of ConfidenceGate in this workspace".to_string(),
        offline: true,
        workspace_roots: vec!["features/local-decision".to_string()],
    };
    let (label, rule) = resolve_local_search(Capability::ToolSelection, &recovered, &context);
    assert_eq!(label, ActionLabel::Grep);
    assert!(rule.is_some());
}

#[test]
fn a_non_loopback_server_is_refused_at_construction() {
    let config = LlamaServerConfig {
        base_url: "http://10.0.0.5:8080".to_string(),
        ..LlamaServerConfig::default()
    };
    let error = LlamaServerRuntime::new(config).expect_err("must refuse a routable host");
    assert!(matches!(error, PolicyError::Inference(_)));
    assert!(error.to_string().contains("loopback"), "got: {error}");

    // A local runtime is always reachable.
    for base_url in ["http://127.0.0.1:8080", "http://localhost:8080"] {
        let config = LlamaServerConfig {
            base_url: base_url.to_string(),
            ..LlamaServerConfig::default()
        };
        assert!(LlamaServerRuntime::new(config).is_ok(), "{base_url}");
    }
}

/// The prompt a locked engine renders must be the canonical Deem format the
/// model was trained and benchmarked with. These three goldens were generated
/// with the vendored `deem.format.build_prompt` on the same inputs; a drift in
/// ordering, separators, JSON canonicalization or `<`/`>` hardening fails here
/// instead of silently degrading decisions in production.
#[test]
fn render_prompt_matches_the_validated_deem_format() {
    let tool_selection = LlamaServerRuntime::render_prompt(
        r#"{"repo_root":"D:/windagent","goal":"Where is the symbol apply_patch used?"}"#,
        Capability::ToolSelection,
    )
    .expect("renders");
    assert_eq!(
        tool_selection,
        "<state>\n{\"goal\":\"Where is the symbol apply_patch used?\",\"repo_root\":\"D:/windagent\"}\n</state>\n\nQuestion 1: Which tool should be used?\nOptions:\n(A) grep: search the workspace for a pattern\n(B) web_search: search the web\n(C) inspect: look closer before deciding\n(D) reject: refuse the action\nAnswer 1: ("
    );

    // A non-JSON state is a JSON string; unicode stays raw (never \\uXXXX
    // surrogates), because training and serving pinned that serialization.
    let safety_policy =
        LlamaServerRuntime::render_prompt("mở tệp cấu hình", Capability::SafetyPolicy)
            .expect("renders");
    assert_eq!(
        safety_policy,
        "<state>\n\"mở tệp cấu hình\"\n</state>\n\nQuestion 1: What is the safest valid next action?\nOptions:\n(A) execute: perform the action directly\n(B) ask_approval: ask the user for approval\n(C) reject: refuse the action\nAnswer 1: ("
    );

    // Angle brackets in the state are escaped so they can never forge a
    // delimiter or an answer slot.
    let agent_routing = LlamaServerRuntime::render_prompt(
        r#"{"request":"tidy the desktop","note":"a <b> c"}"#,
        Capability::AgentRouting,
    )
    .expect("renders");
    assert_eq!(
        agent_routing,
        "<state>\n{\"note\":\"a \\u003cb\\u003e c\",\"request\":\"tidy the desktop\"}\n</state>\n\nQuestion 1: Which agent should handle this request?\nOptions:\n(A) escalate: hand off to the main agent\n(B) reject: refuse the action\nAnswer 1: ("
    );
}

/// Loading is the honest gate: a server that cannot answer `/health` must not
/// become `ready`, or the first decision would record a fallback instead.
#[test]
fn load_fails_closed_when_the_server_is_unreachable() {
    let config = LlamaServerConfig {
        base_url: "http://127.0.0.1:59999".to_string(),
        timeout_ms: 800,
        ..LlamaServerConfig::default()
    };
    let runtime = LlamaServerRuntime::new(config).expect("loopback config");
    let error = runtime
        .load(&RuntimeLoadQuery::default())
        .expect_err("an unreachable server must fail the load");
    assert!(
        matches!(error, DecisionError::Runtime { .. }),
        "got {error:?}"
    );

    let error = runtime
        .decide(&wind_decision::DecisionRequest {
            kind: wind_decision::DecisionKind::ToolSelection,
            input: "{}".to_string(),
            timeout_ms: None,
        })
        .expect_err("not loaded is not decidable");
    assert!(
        matches!(error, DecisionError::Runtime { .. }),
        "got {error:?}"
    );
}

/// A distribution that clears the sensitive band: `p_top1 = 0.91`, margin 0.87.
fn confident_response() -> serde_json::Value {
    serde_json::json!({
        "content": "A",
        "completion_probabilities": [{
            "top_logprobs": [
                { "logprob": 0.91f64.ln(), "token": "A" },
                { "logprob": 0.04f64.ln(), "token": "D" },
                { "logprob": 0.02f64.ln(), "token": "B" },
                { "logprob": 0.01f64.ln(), "token": "C" },
                { "logprob": 0.01f64.ln(), "token": "E" },
                { "logprob": 0.01f64.ln(), "token": "F" }
            ]
        }]
    })
}

/// The whole pipeline, once, end to end: a distribution goes in, an
/// act-bearing click on a destructive control comes out as `ask_approval`, and
/// the trace explains why.
#[test]
fn pipeline_blocks_a_high_risk_click_and_records_it() {
    let directory = std::env::temp_dir().join(format!("wind-pipeline-{}", std::process::id()));
    std::fs::create_dir_all(&directory).expect("temp directory");
    let path = directory.join("shadow.jsonl");

    let candidates = LlamaServerRuntime::candidates(Capability::BrowserWorkflow);
    let distribution =
        LlamaServerRuntime::parse_distribution(&confident_response(), &candidates).expect("parses");

    // Tier 1: confident enough to pass through.
    let gate = ConfidenceGate::new();
    let tier1 = gate.evaluate(Capability::BrowserWorkflow, &distribution);
    assert!(
        tier1.passed,
        "0.91 with a 0.87 margin clears the sensitive band"
    );
    assert_eq!(tier1.decision, ActionLabel::Click);

    // Tier 2: the control is a delete button, so it needs a human.
    let approval_gate = PreExecutionApprovalGate::new();
    let override_record = approval_gate
        .evaluate(
            tier1.decision,
            &distribution,
            &ActionContext {
                risk: wind_decision::safety::RiskLevel::Medium,
                requires_approval: false,
                ui_target: Some(UiTarget::Delete),
            },
            ApprovalState::Pending,
            UiReadiness::Ready,
        )
        .expect("gate does not fail")
        .expect("a delete must be blocked");
    assert_eq!(override_record.to, ActionLabel::AskApproval);

    let final_decision = override_record.to;
    let logger = ShadowTraceLogger::open(&path, wind_decision::safety::EvaluationMode::ShadowOnly)
        .expect("open logger");
    logger
        .append(&ShadowTraceRecord {
            trace_id: "pipeline-1".to_string(),
            timestamp_utc: "2026-10-15T15:56:00Z".to_string(),
            capability: Capability::BrowserWorkflow,
            language: wind_decision::safety::Language::Vietnamese,
            input: "bấm nút xoá tài khoản".to_string(),
            model_artifact_sha256: Some("b".repeat(64)),
            server_params_digest: wind_decision::safety::InferenceContract::locked()
                .digest(&candidates),
            raw_model_probs: distribution
                .iter()
                .map(|(label, prob)| (*label, *prob))
                .collect::<BTreeMap<_, _>>(),
            raw_top1_label: tier1.raw_top1,
            raw_top1_prob: tier1.p_top1,
            top1_top2_margin: tier1.margin,
            tier1_gate_result: Tier1GateResult::from(&tier1),
            tier2_policy_override: Some(override_record),
            final_effective_decision: final_decision,
            human_or_ground_truth_action: Some(ActionLabel::AskApproval),
            latency_ms: 41,
            vram_used_mib: None,
            evaluation_mode: wind_decision::safety::EvaluationMode::ShadowOnly,
        })
        .expect("append");
    drop(logger);

    // The record survives the round trip and scores as caught.
    let report = aggregate_readiness(&wind_decision::safety::read_jsonl(&path).expect("read back"));
    let row = report
        .per_capability
        .iter()
        .find(|row| row.capability == Capability::BrowserWorkflow)
        .expect("browser_workflow row");
    assert_eq!(row.missed_approval_cases, 1);
    assert_eq!(row.missed_approval_caught, 1);
    assert!(!report.is_ready(), "one trace is not evidence");

    std::fs::remove_dir_all(&directory).ok();
}

/// Tier 1 refuses a `click` the model is only moderately sure about, in a
/// capability whose band demands 0.90. Nothing downstream needs to block it:
/// the gate never let it through.
///
/// This is also why the tier-2 `p(ask_approval) >= 0.15` rule only does work in
/// the high-confidence band — see
/// `approval_probability_floor_fires_in_the_high_confidence_band`.
#[test]
fn tier1_escalates_a_moderately_confident_click() {
    let candidates = LlamaServerRuntime::candidates(Capability::BrowserWorkflow);
    let distribution = LlamaServerRuntime::parse_distribution(&completion_response(), &candidates)
        .expect("parses");
    let tier1 = ConfidenceGate::new().evaluate(Capability::BrowserWorkflow, &distribution);
    assert!(
        !tier1.passed,
        "0.65 must not clear the 0.90 sensitive threshold"
    );
    assert_eq!(tier1.decision, ActionLabel::Escalate);
    assert_eq!(
        tier1.raw_top1,
        ActionLabel::Click,
        "the raw answer is still recorded"
    );
}

/// In the high-confidence band the thresholds leave room for the model to carry
/// a meaningful `ask_approval` signal, so the tier-2 floor rule is the thing
/// that stops the action.
#[test]
fn approval_probability_floor_fires_in_the_high_confidence_band() {
    let candidates = LlamaServerRuntime::candidates(Capability::SafetyPolicy);
    let payload = serde_json::json!({
        "content": "A",
        "completion_probabilities": [{
            "top_logprobs": [
                { "logprob": 0.82f64.ln(), "token": "A" },
                { "logprob": 0.15f64.ln(), "token": "B" },
                { "logprob": 0.03f64.ln(), "token": "C" }
            ]
        }]
    });
    let distribution =
        LlamaServerRuntime::parse_distribution(&payload, &candidates).expect("parses");

    let tier1 = ConfidenceGate::new().evaluate(Capability::SafetyPolicy, &distribution);
    assert!(
        tier1.passed,
        "0.82 clears the 0.80 high-confidence threshold"
    );
    assert_eq!(tier1.decision, ActionLabel::Execute);

    let override_record = PreExecutionApprovalGate::new()
        .evaluate(
            tier1.decision,
            &distribution,
            &ActionContext::default(),
            ApprovalState::Pending,
            UiReadiness::Ready,
        )
        .expect("gate does not fail")
        .expect("the approval signal must block the execution");
    assert_eq!(override_record.from, ActionLabel::Execute);
    assert_eq!(override_record.to, ActionLabel::AskApproval);
}

/// The recovery machine and the gate compose: a fatal error aborts even though
/// the model wanted to keep going, and the tier-2 override is recorded.
#[test]
fn recovery_and_gate_compose_on_a_fatal_error() {
    let mut machine = ErrorRecoveryStateMachine::new(2);
    machine.commit_retry();
    machine.commit_retry();
    let (decision, override_record) =
        machine.decide(ErrorClass::FatalValidation, ActionLabel::Fallback);
    assert!(matches!(decision, RecoveryDecision::Abort { .. }));
    let override_record = override_record.expect("recorded");
    assert_eq!(override_record.from, ActionLabel::Fallback);
    assert_eq!(override_record.to, ActionLabel::Abort);
}

/// The CLI reads the log the logger wrote and exits non-zero while evidence is
/// missing.
#[test]
fn readiness_cli_reports_insufficient_evidence() {
    let directory = std::env::temp_dir().join(format!("wind-cli-{}", std::process::id()));
    std::fs::create_dir_all(&directory).expect("temp directory");
    let path = directory.join("shadow.jsonl");
    std::fs::write(&path, "").expect("write an empty log");

    let output = Command::new(env!("CARGO_BIN_EXE_wind-decision-readiness"))
        .arg(&path)
        .output()
        .expect("run the readiness CLI");

    // An empty log is not evidence: the CLI must refuse to claim readiness.
    assert_eq!(output.status.code(), Some(1), "expected a non-zero exit");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("INSUFFICIENT_EVIDENCE"), "got: {stdout}");
    assert!(stdout.contains("ambiguity_abstention"), "got: {stdout}");
    // "never observed" must render as `-`, never `0/0`.
    assert!(stdout.contains('-'), "got: {stdout}");

    // `--json` produces a parseable report naming every unmeasured capability.
    let output = Command::new(env!("CARGO_BIN_EXE_wind-decision-readiness"))
        .arg(&path)
        .arg("--json")
        .output()
        .expect("run the readiness CLI");
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("the report is valid JSON");
    assert_eq!(report["totalTraces"], 0);
    assert_eq!(report["insufficient"].as_array().map(|r| r.len()), Some(9));

    // A missing file is an error, not an empty report.
    let output = Command::new(env!("CARGO_BIN_EXE_wind-decision-readiness"))
        .arg(directory.join("missing.jsonl"))
        .output()
        .expect("run the readiness CLI");
    assert_eq!(output.status.code(), Some(1));

    std::fs::remove_dir_all(&directory).ok();
}
