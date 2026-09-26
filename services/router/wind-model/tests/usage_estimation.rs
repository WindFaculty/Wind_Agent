//! Phase 5 §6.3 — usage estimation for providers that report nothing.
//!
//! Three things are pinned here:
//! * the estimate matches its own published formula;
//! * a missing/absent response stays UNKNOWN and is never fabricated as `0`;
//! * the paid-access gate reads the CATALOG cost class only, so no estimate —
//!   however wrong — can ever move an authorisation decision.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use wind_kernel::{IdKind, IdSource, SessionId, Timestamp, TurnId};
use wind_model::catalog::{ModelRecord, ProviderProtocol};
use wind_model::domain::response::ESTIMATED_COST_SOURCE;
use wind_model::domain::{
    AccessDecision, ChatMessage, ChatRole, ContentBlock, FinishReason, ModelAccessSkipReason,
    ModelCostClass, ModelCostEvidence, ModelRequest, ModelStreamEvent, Pricing, Usage,
};
use wind_model::routing::ModelAccessPolicy;
use wind_model::streaming::StreamAssembler;

// ---------------------------------------------------------------- fixtures

struct FixedIds(AtomicU64);

impl IdSource for FixedIds {
    fn next_id(&self, kind: IdKind) -> String {
        let next = self.0.fetch_add(1, Ordering::SeqCst) + 1;
        format!("{}{next}", kind.prefix())
    }
}

fn pricing(input: f64, output: f64) -> Pricing {
    Pricing {
        input_per_million_usd: Some(input),
        output_per_million_usd: Some(output),
        cache_read_per_million_usd: None,
        cache_write_per_million_usd: None,
        source: "usage-estimation-test".to_string(),
        version: None,
        observed_at: Timestamp::from_unix_seconds(0).unwrap(),
    }
}

fn request(text: &str) -> ModelRequest {
    ModelRequest {
        request_id: "mreq_estimate".to_string(),
        session_id: SessionId::new("ses_estimate").expect("session id"),
        turn_id: TurnId::new("trn_estimate").expect("turn id"),
        model: "acme/paid-b".to_string(),
        required_capabilities: Vec::new(),
        messages: vec![ChatMessage {
            role: ChatRole::User,
            blocks: vec![ContentBlock::Text {
                text: text.to_string(),
            }],
        }],
        tools: Vec::new(),
        structured_output: None,
        generation: Default::default(),
        provider_options: None,
        timeouts: Default::default(),
        token_budget: Default::default(),
        correlation_id: "corr_estimate".to_string(),
    }
}

/// An assembler wired the way `application/attempt.rs` wires it: catalog
/// pricing for the routed model plus the request being attempted.
fn assembler(pricing: Option<Pricing>, request: &ModelRequest) -> StreamAssembler {
    let mut assembler = StreamAssembler::new(
        request.request_id.clone(),
        Arc::new(FixedIds(AtomicU64::new(0))),
    )
    .with_pricing(pricing);
    assembler.note_request(request);
    assembler
        .observe(ModelStreamEvent::Started {
            request_id: request.request_id.clone(),
            provider: "acme".to_string(),
            model_id: request.model.clone(),
            attempt: 1,
            at: Timestamp::from_unix_seconds(0).unwrap(),
        })
        .expect("started");
    assembler
}

fn complete(assembler: &mut StreamAssembler, finish_reason: FinishReason) {
    assembler
        .observe(ModelStreamEvent::Completed {
            finish_reason,
            usage: Usage::default(),
            provider_request_id: None,
        })
        .expect("completed");
}

fn text(assembler: &mut StreamAssembler, deltas: &[&str]) {
    for delta in deltas {
        assembler
            .observe(ModelStreamEvent::TextDelta {
                text: (*delta).to_string(),
            })
            .expect("text delta");
    }
}

// ------------------------------------------------------- the formula itself

#[test]
fn the_estimate_matches_the_char_quarter_formula() {
    // ceil(chars / 4), on a known input.
    assert_eq!(wind_model::streaming::estimated_tokens(0), 0);
    assert_eq!(wind_model::streaming::estimated_tokens(1), 1);
    assert_eq!(wind_model::streaming::estimated_tokens(4), 1);
    assert_eq!(wind_model::streaming::estimated_tokens(5), 2);
    assert_eq!(wind_model::streaming::estimated_tokens(400), 100);

    let request = request("hello there, general kenobi");
    let serialized_chars = serde_json::to_string(&request).unwrap().chars().count();
    let mut assembler = assembler(Some(pricing(1.0, 2.0)), &request);
    text(&mut assembler, &["abcdefgh"]);
    complete(&mut assembler, FinishReason::Stop);
    let usage = assembler.build_response().expect("response").usage;

    assert_eq!(
        usage.input_tokens,
        Some(wind_model::streaming::estimated_tokens(serialized_chars)),
    );
    assert_eq!(usage.output_tokens, Some(2), "8 streamed chars = 2 tokens");
    // 1 USD/M input + 2 USD/M output.
    let input = serialized_chars.div_ceil(4) as f64;
    let expected_usd = input * 1.0 / 1_000_000.0 + 2.0 * 2.0 / 1_000_000.0;
    assert!((usage.cost_usd.expect("estimated usd") - expected_usd).abs() < 1e-12);
}

#[test]
fn a_provider_that_reports_nothing_yields_a_plausible_estimate() {
    let request = request("summarise this document for me");
    let mut assembler = assembler(Some(pricing(3.0, 15.0)), &request);
    text(
        &mut assembler,
        &["The quick brown fox ", "jumps over the lazy dog."],
    );
    complete(&mut assembler, FinishReason::Stop);
    let usage = assembler.build_response().expect("response").usage;

    assert!(
        usage.fully_known(),
        "an estimate completes the usage record"
    );
    assert_eq!(usage.cost_source.as_deref(), Some(ESTIMATED_COST_SOURCE));
    assert!(usage.is_estimated());

    let output = usage.output_tokens.expect("output estimate");
    assert!(
        output > 0,
        "44 streamed characters must not estimate to zero"
    );
    assert_eq!(output, 11, "44 streamed chars = ceil(44 / 4)");
    assert!(usage.input_tokens.expect("input estimate") > 0);
    let usd = usage.cost_usd.expect("estimated usd");
    assert!(usd > 0.0, "a non-zero response cannot be free");
    // Not a fabricated number: it is in the right order of magnitude.
    assert!(usd < 1.0, "a 44-character reply is not a dollar: {usd}");
}

#[test]
fn a_tool_only_response_is_estimated_from_its_arguments() {
    let request = request("read the file at /tmp/a.txt");
    let mut assembler = assembler(Some(pricing(3.0, 15.0)), &request);
    assembler
        .observe(ModelStreamEvent::ToolCallStarted {
            index: 0,
            provider_call_id: Some("call_1".to_string()),
            tool_name: Some("read_file".to_string()),
        })
        .expect("tool call started");
    assembler
        .observe(ModelStreamEvent::ToolCallArgumentsDelta {
            index: 0,
            arguments_delta: r#"{"path":"/tmp/a.txt"}"#.to_string(),
        })
        .expect("tool arguments");
    complete(&mut assembler, FinishReason::ToolCalls);
    let usage = assembler.build_response().expect("response").usage;

    assert_eq!(usage.cost_source.as_deref(), Some(ESTIMATED_COST_SOURCE));
    assert_eq!(
        usage.output_tokens,
        Some(wind_model::streaming::estimated_tokens(21)),
        "tool arguments are forwarded output and are counted as such"
    );
}

#[test]
fn a_reported_usage_is_never_overwritten_by_an_estimate() {
    let request = request("hello");
    let mut assembler = assembler(Some(pricing(3.0, 15.0)), &request);
    text(&mut assembler, &["a reported answer"]);
    assembler
        .observe(ModelStreamEvent::Completed {
            finish_reason: FinishReason::Stop,
            usage: Usage {
                input_tokens: Some(11),
                output_tokens: Some(7),
                cost_usd: Some(0.42),
                cost_source: Some("acme-usage".to_string()),
                ..Usage::default()
            },
            provider_request_id: None,
        })
        .expect("completed");
    let usage = assembler.build_response().expect("response").usage;

    assert_eq!(usage.output_tokens, Some(7));
    assert_eq!(usage.cost_usd, Some(0.42));
    assert!(!usage.is_estimated());
    assert_eq!(usage.reported_cost_usd(), Some(0.42));
}

// ------------------------------------------- UNKNOWN, never a fabricated 0

#[test]
fn an_empty_response_is_unknown_and_never_zero() {
    let request = request("hi");
    let mut assembler = assembler(Some(pricing(3.0, 15.0)), &request);
    // No text at all: a completed stream that forwarded nothing.
    complete(&mut assembler, FinishReason::Stop);
    let usage = assembler.build_response().expect("response").usage;

    assert!(
        usage.input_tokens.is_none() && usage.output_tokens.is_none(),
        "an empty response is UNKNOWN, not 0 tokens: {usage:?}"
    );
    assert_eq!(
        usage.cost_usd, None,
        "an empty response is UNKNOWN, not free"
    );
    assert_eq!(usage.total_tokens, None);
    assert!(!usage.fully_known());
    assert_eq!(usage.cost_source, None);
    assert_eq!(usage.reported_cost_usd(), None);
}

#[test]
fn a_response_without_a_known_request_is_unknown_and_never_zero() {
    let request = request("hi");
    // No `note_request`: the input side cannot be measured at all.
    let mut assembler =
        StreamAssembler::new("mreq_estimate", Arc::new(FixedIds(AtomicU64::new(0))))
            .with_pricing(Some(pricing(3.0, 15.0)));
    assembler
        .observe(ModelStreamEvent::Started {
            request_id: request.request_id.clone(),
            provider: "acme".to_string(),
            model_id: request.model.clone(),
            attempt: 1,
            at: Timestamp::from_unix_seconds(0).unwrap(),
        })
        .expect("started");
    text(&mut assembler, &["an answer with an unmeasured request"]);
    complete(&mut assembler, FinishReason::Stop);
    let usage = assembler.build_response().expect("response").usage;

    assert_eq!(usage.input_tokens, None, "no request, no input estimate");
    assert_eq!(
        usage.cost_usd, None,
        "an unmeasurable input is UNKNOWN, never a partial price"
    );
    assert!(!usage.fully_known());
}

#[test]
fn an_unpriceable_model_is_unknown_and_never_zero() {
    let request = request("tell me a story");
    let mut assembler = assembler(None, &request);
    text(&mut assembler, &["once upon a time"]);
    complete(&mut assembler, FinishReason::Stop);
    let usage = assembler.build_response().expect("response").usage;

    assert_eq!(
        usage.cost_usd, None,
        "no verified price means UNKNOWN, never a guessed 0"
    );
    assert!(usage.cost_source.is_none());
    assert!(!usage.fully_known());
}

#[test]
fn a_cancelled_or_errored_completion_is_never_estimated_as_complete() {
    for finish in [FinishReason::Cancelled, FinishReason::Error] {
        let request = request("hello");
        let mut assembler = assembler(Some(pricing(3.0, 15.0)), &request);
        text(&mut assembler, &["a partial answer that never completed"]);
        complete(&mut assembler, finish.clone());
        let usage = assembler.build_response().expect("response").usage;

        assert_eq!(
            usage.cost_usd, None,
            "{finish:?} must not carry an estimate that looks complete"
        );
        assert!(!usage.fully_known(), "{finish:?} must stay UNKNOWN");
    }
}

#[test]
fn a_cancelled_stream_produces_no_response_at_all() {
    let request = request("hello");
    let mut assembler = assembler(Some(pricing(3.0, 15.0)), &request);
    text(&mut assembler, &["half an answer"]);
    assembler
        .observe(ModelStreamEvent::Cancelled)
        .expect("cancelled");
    assert!(
        assembler.build_response().is_err(),
        "an aborted stream is never priced"
    );
}

// --------------------------------------- Task 1: the gate ignores usage

fn model(cost_class: ModelCostClass, pricing: Option<Pricing>) -> ModelRecord {
    ModelRecord {
        model_id: "acme/paid-b".to_string(),
        provider_id: "acme".to_string(),
        provider_model_id: "paid-b".to_string(),
        display_name: "Acme Paid B".to_string(),
        aliases: vec!["paid-b".to_string()],
        capabilities: wind_model::domain::ModelCapabilitySet::new()
            .supported(wind_model::domain::ModelCapability::Text),
        context_limit: Some(8_192),
        max_output_tokens: Some(1_024),
        pricing,
        cost_class,
        cost_evidence: Some(ModelCostEvidence::new(
            "usage-estimation-test",
            Timestamp::from_unix_seconds(0).unwrap(),
        )),
    }
}

/// An estimate is best-effort reporting, never an authorisation input. A paid
/// model whose estimate claims to be free, and a free model whose estimate
/// claims to be expensive, are both gated exactly as the catalog says.
#[test]
fn a_wildly_wrong_estimate_never_moves_the_paid_gate() {
    let observed = Timestamp::from_unix_seconds(0).unwrap();
    let paid = model(ModelCostClass::Paid, Some(pricing(3.0, 15.0)));
    let free = model(ModelCostClass::Free, Some(pricing(0.0, 0.0)));

    let lies = [
        // "this cost nothing" on a paid model.
        Usage {
            cost_usd: Some(0.0),
            cost_source: Some(ESTIMATED_COST_SOURCE.to_string()),
            ..Usage::default()
        },
        // "this cost a million dollars" on a free model.
        Usage {
            cost_usd: Some(1_000_000.0),
            cost_source: Some(ESTIMATED_COST_SOURCE.to_string()),
            ..Usage::default()
        },
        // A provider-reported lie, not just an estimate.
        Usage {
            cost_usd: Some(0.0),
            cost_source: Some("acme-usage".to_string()),
            ..Usage::default()
        },
        // Nothing known at all.
        Usage::default(),
    ];

    for usage in &lies {
        // The gate takes a catalog record and an instant. A usage record is
        // not reachable from it, so the same decision must come out every time.
        assert_eq!(
            ModelAccessPolicy::default().decide_at(&paid, observed),
            AccessDecision::Denied(ModelAccessSkipReason::PaidNotAuthorized),
            "a usage record of {usage:?} cannot authorize a paid model"
        );
        assert_eq!(
            ModelAccessPolicy::default().decide_at(&free, observed),
            AccessDecision::Eligible,
            "a usage record of {usage:?} cannot deny a free model"
        );
    }

    // And the cost class itself comes from catalog pricing, not from usage:
    // a record whose declared class is Unknown stays denied even when its
    // verified price says Paid and the usage says free.
    let mismatched = model(ModelCostClass::Unknown, Some(pricing(3.0, 15.0)));
    assert_eq!(
        ModelAccessPolicy::new(
            wind_model::domain::CostRoutingMode::AuthorizedPaidFallback,
            wind_model::domain::UnknownCostPolicy::Deny,
            vec![wind_model::domain::PaidModelAuthorization::new(
                "acme", "paid-b"
            )],
        )
        .decide_at(&mismatched, observed),
        AccessDecision::Denied(ModelAccessSkipReason::UnknownModelCost),
        "authorization never rescues an unknown catalog class, whatever usage says"
    );
}

/// The paid gate is a property of the catalog record alone, so building the
/// access decision cannot be influenced by anything a response carries.
#[test]
fn the_access_decision_is_not_even_reachable_from_a_usage_record() {
    let observed = Timestamp::from_unix_seconds(0).unwrap();
    let paid = model(ModelCostClass::Paid, Some(pricing(3.0, 15.0)));
    let policy = ModelAccessPolicy::default();

    // A usage record cannot be constructed into a decision input: the only
    // inputs are the catalog record and the evaluation instant. Repeating the
    // decision with wildly different usages in scope is the behavioural pin.
    let first = policy.decide_at(&paid, observed);
    for usd in [0.0, 1.0, 1e9, f64::NAN] {
        let _usage = Usage {
            cost_usd: Some(usd),
            cost_source: Some(ESTIMATED_COST_SOURCE.to_string()),
            ..Usage::default()
        };
        assert_eq!(policy.decide_at(&paid, observed), first);
    }
    assert_eq!(
        first,
        AccessDecision::Denied(ModelAccessSkipReason::PaidNotAuthorized)
    );

    // The catalog's own classification comes from verified prices.
    assert_eq!(
        paid.pricing_cost_class(),
        Some(ModelCostClass::Paid),
        "cost class is derived from catalog pricing, never from usage"
    );
    assert_eq!(
        model(ModelCostClass::Free, Some(pricing(0.0, 0.0))).pricing_cost_class(),
        Some(ModelCostClass::Free)
    );
    let _ = ProviderProtocol::OpenRouter;
}
