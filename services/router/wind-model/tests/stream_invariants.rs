//! P05 stream invariants (G04 #2 and #5).
//!
//! * Reasoning deltas count as stream activity, and the idle timer is the one
//!   that watches them: a reasoning-only stream that is still working must not
//!   be killed while it thinks.
//! * Reasoning is *not* a first token. The first-token timer is armed off
//!   visible output (text or a tool call), so a stream that thinks and then
//!   goes silent is bounded by the first-token budget instead of waiting out
//!   the much larger idle budget.
//! * The three timeout gates (overall deadline / first token / idle) report
//!   distinct messages; all three are `ProviderErrorKind::Timeout`, so the
//!   message is the only thing that distinguishes them.
//! * Exactly one terminal stream outcome is surfaced per logical request,
//!   including a post-commitment failure.
//!
//! This file holds the invariants and nothing else: every scripted provider,
//! the collecting consumer and the two gateway constructors live in
//! `tests/support/mod.rs`. Splitting the harness out is what keeps this file
//! readable as a list of claims — before it, 60 of every 120 lines were
//! gateway plumbing that none of the twelve tests is about.

mod support;

use std::sync::Arc;
use std::time::Duration;
use support::{
    gateway, gateway_of, gateway_with_cap, request, Collector, InvariantPort,
    ReasoningThenSilentPort, SilentPort, Step, ToolThenSilentPort,
};
use wind_model::domain::{
    CancelToken, ModelStreamEvent, ProviderError, ProviderErrorKind, RequestTimeouts,
    ToolCallStatus, Usage,
};

/// Invariant #2: reasoning proves the stream is alive even before any
/// user-visible token arrives, and the idle timer is the one that watches it.
///
/// A model that thinks for a while and then answers must not be killed. The
/// first-token gate is armed off *visible* output, so during reasoning it is
/// technically open — what keeps it shut is that every `ReasoningDelta`
/// refreshes `last_activity`, so no silent gap ever reaches the budget. This
/// test is the guard on exactly that: a first-token gate that treated
/// reasoning as a first token (the old `!saw_activity()` reading, which
/// counted reasoning as progress and therefore never fired at all) would end
/// this request before `Text` ever arrived.
///
/// The shape matters. The reasoning phase (~500ms) is deliberately *longer*
/// than the first-token budget (300ms), so the request only survives because
/// the budget measures silence rather than total elapsed time — but each
/// individual delta is far inside it, so a loaded machine cannot flip the
/// result by delaying one step.
#[test]
fn reasoning_deltas_count_as_stream_activity() {
    const REASONING_STEPS: usize = 20;
    const FIRST_TOKEN_MS: u64 = 300;
    let reasoning: String = (0..REASONING_STEPS)
        .map(|index| format!("thinking {index}"))
        .collect();
    let port = Arc::new(InvariantPort {
        steps: (0..REASONING_STEPS)
            .map(|index| Step::Reasoning(format!("thinking {index}")))
            .chain(std::iter::once(Step::Text("done".to_string())))
            .chain(std::iter::once(Step::Complete))
            .collect(),
    });
    let service = gateway(port);
    let timeouts = RequestTimeouts {
        first_token_timeout_ms: Some(FIRST_TOKEN_MS),
        // The idle budget must cover the whole request: this stream is alive
        // the entire time, and if idle were the tighter of the two it would
        // be the gate that had to stay shut.
        idle_timeout_ms: Some(2_000),
        overall_timeout_ms: Some(4_000),
        ..RequestTimeouts::default()
    };
    let mut collector = Collector::default();
    let started = std::time::Instant::now();
    let outcome = service
        .stream(&request(timeouts), &mut collector, &CancelToken::new())
        .expect("reasoning keeps the stream alive");
    let elapsed = started.elapsed();
    assert!(
        elapsed > Duration::from_millis(FIRST_TOKEN_MS),
        "the reasoning phase must outlast the first-token budget for this test to \
         prove anything (took {elapsed:?})"
    );
    assert_eq!(outcome.response.text, "done");
    assert_eq!(outcome.response.reasoning, reasoning);
    assert_eq!(collector.terminal_count(), 1);
}

/// The flip side of the invariant above, and the reason the two flags exist:
/// reasoning does **not** discharge the first-token wait. A model that thinks
/// and then goes silent forever has produced nothing the user can see, so the
/// first-token budget — not the idle one — is what bounds it.
///
/// This is the case the old code could not express: `ReasoningDelta` set
/// `saw_activity`, so the first-token branch required `!saw_activity()` and
/// was unreachable for any reasoning model. Such a request instead burned the
/// whole (much larger) idle budget, and the only way to stop it was to shrink
/// `overall_timeout_ms`, which also killed every healthy stream.
#[test]
fn reasoning_then_silence_fails_at_the_first_token_timeout() {
    const FIRST_TOKEN_MS: u64 = 60;
    const IDLE_MS: u64 = 1_500;
    let service = gateway_of(Arc::new(ReasoningThenSilentPort { reasoning_steps: 3 }));
    let timeouts = RequestTimeouts {
        first_token_timeout_ms: Some(FIRST_TOKEN_MS),
        idle_timeout_ms: Some(IDLE_MS),
        overall_timeout_ms: Some(5_000),
        ..RequestTimeouts::default()
    };
    let mut collector = Collector::default();
    let error = service
        .stream(&request(timeouts), &mut collector, &CancelToken::new())
        .expect_err("a stream that never produces visible output cannot succeed");

    assert_eq!(error.error.kind, ProviderErrorKind::Timeout);
    let attempt = error.attempts.first().expect("the attempt is recorded");
    assert!(
        attempt.elapsed_ms < IDLE_MS,
        "a reasoning-only stream must be bounded by the {FIRST_TOKEN_MS}ms first-token \
         budget, not the {IDLE_MS}ms idle one (took {}ms): reasoning was counted as a \
         first token",
        attempt.elapsed_ms
    );
    // The message names the gate, so an operator (and the campaign classifier)
    // can tell "never spoke" from "stalled mid-answer".
    assert!(
        error.error.message_safe.contains("first-token"),
        "the timeout message must name the gate that fired: {}",
        error.error.message_safe
    );
}

/// The other half of the split: a stream that *has* produced visible output is
/// governed by the idle budget. A tool call counts — a model that answers by
/// calling a tool has produced something the user acts on, so the first-token
/// wait is already discharged and must not fire.
#[test]
fn visible_output_ends_the_first_token_wait_and_leaves_the_idle_gate() {
    const FIRST_TOKEN_MS: u64 = 60;
    const IDLE_MS: u64 = 400;
    let service = gateway_of(Arc::new(ToolThenSilentPort));
    let timeouts = RequestTimeouts {
        first_token_timeout_ms: Some(FIRST_TOKEN_MS),
        idle_timeout_ms: Some(IDLE_MS),
        overall_timeout_ms: Some(5_000),
        ..RequestTimeouts::default()
    };
    let mut collector = Collector::default();
    let error = service
        .stream(&request(timeouts), &mut collector, &CancelToken::new())
        .expect_err("a silent stream after a tool call cannot succeed");

    assert_eq!(error.error.kind, ProviderErrorKind::Timeout);
    assert!(
        error.error.message_safe.contains("idle"),
        "a tool call discharges the first-token gate, so the idle gate is what \
         must fire: {}",
        error.error.message_safe
    );
    let attempt = error.attempts.first().expect("the attempt is recorded");
    assert!(
        attempt.elapsed_ms >= FIRST_TOKEN_MS,
        "the request must survive past the {FIRST_TOKEN_MS}ms first-token budget \
         because a tool call already produced visible output (took {}ms)",
        attempt.elapsed_ms
    );
}

/// The three timeout gates must not collapse into one message. All three are
/// `ProviderErrorKind::Timeout`, so the message is the only thing that tells
/// an operator which budget was spent.
#[test]
fn the_three_timeout_gates_report_distinct_messages() {
    const FIRST_TOKEN_MS: u64 = 60;
    const IDLE_MS: u64 = 400;

    // (a) overall deadline: healthy reasoning that simply outlasts the cap.
    let capped = gateway_with_cap(
        Arc::new(InvariantPort {
            steps: (0..20)
                .map(|index| Step::Reasoning(format!("thinking {index}")))
                .collect(),
        }),
        150,
    );
    let mut collector = Collector::default();
    let deadline_error = capped
        .stream(
            &request(RequestTimeouts {
                overall_timeout_ms: Some(60_000),
                ..RequestTimeouts::default()
            }),
            &mut collector,
            &CancelToken::new(),
        )
        .expect_err("the gateway cap must end the request");

    // (b) first token: reasoning, then silence.
    let mut collector = Collector::default();
    let first_token_error = gateway_of(Arc::new(ReasoningThenSilentPort { reasoning_steps: 3 }))
        .stream(
            &request(RequestTimeouts {
                first_token_timeout_ms: Some(FIRST_TOKEN_MS),
                idle_timeout_ms: Some(IDLE_MS),
                overall_timeout_ms: Some(5_000),
                ..RequestTimeouts::default()
            }),
            &mut collector,
            &CancelToken::new(),
        )
        .expect_err("a reasoning-only stream never produces a first token");

    // (c) idle: visible output, then silence.
    let mut collector = Collector::default();
    let idle_error = gateway_of(Arc::new(ToolThenSilentPort))
        .stream(
            &request(RequestTimeouts {
                first_token_timeout_ms: Some(FIRST_TOKEN_MS),
                idle_timeout_ms: Some(IDLE_MS),
                overall_timeout_ms: Some(5_000),
                ..RequestTimeouts::default()
            }),
            &mut collector,
            &CancelToken::new(),
        )
        .expect_err("a stream that stops after a tool call is an idle failure");

    for error in [&deadline_error, &first_token_error, &idle_error] {
        assert_eq!(error.error.kind, ProviderErrorKind::Timeout);
        assert!(
            error
                .error
                .message_safe
                .starts_with("model request timeout expired"),
            "every gate keeps the shared prefix so existing classifiers still match: {}",
            error.error.message_safe
        );
    }

    let messages = [
        deadline_error.error.message_safe.as_str(),
        first_token_error.error.message_safe.as_str(),
        idle_error.error.message_safe.as_str(),
    ];
    for (index, message) in messages.iter().enumerate() {
        for other in messages.iter().skip(index + 1) {
            assert_ne!(
                message, other,
                "the three timeout gates must not share a message: both were {message}"
            );
        }
    }
    assert!(messages[0].contains("overall deadline"), "{}", messages[0]);
    assert!(messages[1].contains("first-token"), "{}", messages[1]);
    assert!(messages[2].contains("idle"), "{}", messages[2]);
}

/// Invariant #6 (P40): `gateway.max_request_duration_ms` CLAMPS the requested
/// overall deadline. The qwen3.8-flash campaign configured a 600s per-instance
/// deadline under a 120s gateway cap, so every request was cut at 120s
/// (`elapsed_ms=120005`) and 28 of 49 tasks failed as `FAIL_MODEL_LATENCY` on a
/// healthy stream. The cap is a correct safety limit; what must never happen
/// again is it silently deciding the deadline, so the precedence is pinned here
/// and the gateway logs `gateway.overall_timeout_capped` when it bites.
#[test]
fn gateway_cap_clamps_an_explicit_longer_request_deadline() {
    // 20 reasoning steps x 25ms = ~500ms of healthy streaming that produces no
    // visible token. Under the 150ms cap the request must die at the cap; with
    // the requested 60s deadline honoured it would have completed.
    let steps = (0..20)
        .map(|index| Step::Reasoning(format!("thinking {index}")))
        .chain(std::iter::once(Step::Text("done".to_string())))
        .chain(std::iter::once(Step::Complete))
        .collect();
    let service = gateway_with_cap(Arc::new(InvariantPort { steps }), 150);
    let timeouts = RequestTimeouts {
        overall_timeout_ms: Some(60_000),
        ..RequestTimeouts::default()
    };
    let mut collector = Collector::default();
    let started = std::time::Instant::now();
    let result = service.stream(&request(timeouts), &mut collector, &CancelToken::new());
    let elapsed = started.elapsed();
    assert!(
        result.is_err(),
        "the 150ms gateway cap must fire before the port's ~500ms of work finishes"
    );
    assert!(
        elapsed < std::time::Duration::from_millis(2_000),
        "the cap must end the request promptly, took {elapsed:?}"
    );
}

/// Invariant #5 (success path): exactly one terminal event.
#[test]
fn successful_stream_has_exactly_one_terminal_outcome() {
    let port = Arc::new(InvariantPort {
        steps: vec![Step::Text("hello".to_string()), Step::Complete],
    });
    let service = gateway(port);
    let mut collector = Collector::default();
    let outcome = service
        .stream(
            &request(RequestTimeouts::default()),
            &mut collector,
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(outcome.response.text, "hello");
    assert_eq!(collector.terminal_count(), 1);
    assert_eq!(
        collector
            .events
            .iter()
            .filter(|event| matches!(event, ModelStreamEvent::Completed { .. }))
            .count(),
        1
    );
}

/// Invariant #5 (post-commitment failure): exactly one terminal Error, no
/// Completed, and the failure is not stitched with a fallback.
#[test]
fn post_commitment_failure_has_exactly_one_terminal_outcome() {
    let port = Arc::new(InvariantPort {
        steps: vec![
            Step::Text("Partial".to_string()),
            Step::Fail(ProviderError::new(
                ProviderErrorKind::StreamInterrupted,
                "scripted stream interrupted",
            )),
        ],
    });
    let service = gateway(port);
    let mut collector = Collector::default();
    let error = service
        .stream(
            &request(RequestTimeouts::default()),
            &mut collector,
            &CancelToken::new(),
        )
        .unwrap_err();
    assert!(error.committed);
    assert_eq!(error.error.kind, ProviderErrorKind::StreamInterrupted);
    assert_eq!(collector.terminal_count(), 1);
    assert_eq!(
        collector
            .events
            .iter()
            .filter(|event| matches!(event, ModelStreamEvent::Error { .. }))
            .count(),
        1
    );
}

/// Invariant #2 (commitment): hidden reasoning alone never commits the stream.
#[test]
fn reasoning_only_response_stays_uncommitted() {
    let port = Arc::new(InvariantPort {
        steps: vec![Step::Reasoning("only thinking".to_string()), Step::Complete],
    });
    let service = gateway(port);
    let mut collector = Collector::default();
    let outcome = service
        .stream(
            &request(RequestTimeouts::default()),
            &mut collector,
            &CancelToken::new(),
        )
        .unwrap();
    assert!(!outcome.committed);
    assert!(outcome.response.text.is_empty());
    assert_eq!(outcome.response.reasoning, "only thinking");
    assert_eq!(collector.terminal_count(), 1);
}

/// Multi-tool streaming invariant: fragmented arguments for two distinct tool
/// calls are assembled per index without losing events or fabricating the
/// missing arguments of either call.
#[test]
fn multi_tool_calls_streaming_assembled_and_not_lost() {
    let port = Arc::new(InvariantPort {
        steps: vec![
            Step::ToolStart {
                index: 0,
                provider_call_id: Some("call_read".to_string()),
                name: "read_file".to_string(),
            },
            Step::ToolDelta {
                index: 0,
                delta: "{\"path\":\"src/".to_string(),
            },
            Step::ToolDelta {
                index: 0,
                delta: "main.rs\"}".to_string(),
            },
            Step::ToolStart {
                index: 1,
                provider_call_id: Some("call_write".to_string()),
                name: "write_file".to_string(),
            },
            Step::ToolDelta {
                index: 1,
                delta: "{\"path\":\"out.txt\",".to_string(),
            },
            Step::ToolDelta {
                index: 1,
                delta: "\"contents\":\"hello\"}".to_string(),
            },
            Step::CompleteWithUsage(Usage::default()),
        ],
    });
    let service = gateway(port);
    let mut collector = Collector::default();
    let outcome = service
        .stream(
            &request(RequestTimeouts::default()),
            &mut collector,
            &CancelToken::new(),
        )
        .expect("both tool calls are assembled");

    assert_eq!(
        outcome.response.tool_calls.len(),
        2,
        "both distinct tool calls must survive assembly"
    );
    let read = &outcome.response.tool_calls[0];
    assert_eq!(read.tool_name, "read_file");
    assert_eq!(read.provider_call_id.as_deref(), Some("call_read"));
    assert_eq!(read.status, ToolCallStatus::Validated);
    assert_eq!(read.arguments["path"], "src/main.rs");

    let write = &outcome.response.tool_calls[1];
    assert_eq!(write.tool_name, "write_file");
    assert_eq!(write.provider_call_id.as_deref(), Some("call_write"));
    assert_eq!(write.status, ToolCallStatus::Validated);
    assert_eq!(write.arguments["path"], "out.txt");
    assert_eq!(write.arguments["contents"], "hello");

    let completed = collector
        .events
        .iter()
        .filter(|event| matches!(event, ModelStreamEvent::ToolCallCompleted { .. }))
        .count();
    assert_eq!(
        completed, 2,
        "each tool call surfaces exactly one completion"
    );
    assert_eq!(collector.terminal_count(), 1);
}

/// Usage reconciliation invariant: non-zero token usage (input, output,
/// reasoning, cache read) is preserved verbatim on the response and the
/// terminal event, and an unknown field (cache write) stays UNKNOWN rather
/// than being zero-filled.
#[test]
fn usage_reconciliation_preserves_tokens_without_zero_fill() {
    let usage = Usage {
        input_tokens: Some(150),
        output_tokens: Some(42),
        cache_read_tokens: Some(25),
        cache_write_tokens: None,
        reasoning_tokens: Some(80),
        total_tokens: Some(272),
        cost_usd: None,
        cost_source: None,
    };
    let port = Arc::new(InvariantPort {
        steps: vec![
            Step::Text("answered".to_string()),
            Step::CompleteWithUsage(usage.clone()),
        ],
    });
    let service = gateway(port);
    let mut collector = Collector::default();
    let outcome = service
        .stream(
            &request(RequestTimeouts::default()),
            &mut collector,
            &CancelToken::new(),
        )
        .expect("usage is preserved");

    assert_eq!(outcome.response.usage, usage);
    assert_eq!(outcome.response.usage.cache_write_tokens, None);
    assert_eq!(outcome.response.usage.total_tokens, Some(272));

    let completed = collector
        .events
        .iter()
        .find_map(|event| match event {
            ModelStreamEvent::Completed { usage, .. } => Some(usage.clone()),
            _ => None,
        })
        .expect("exactly one Completed event");
    assert_eq!(completed, usage);
    assert_eq!(completed.cache_write_tokens, None);
    assert_eq!(completed.reasoning_tokens, Some(80));
}

/// Graceful cancel invariant: cancelling the token mid-stream stops the
/// dispatch with a `Cancelled` provider error and surfaces exactly one
/// terminal `ModelStreamEvent::Cancelled` — never a spurious completion.
#[test]
fn graceful_stream_cancel_yields_cancelled_event() {
    let port = Arc::new(InvariantPort {
        steps: (0..20)
            .map(|step| Step::Reasoning(format!("thinking {step}")))
            .collect(),
    });
    let service = gateway(port);
    let cancel = CancelToken::new();
    let trigger = cancel.clone();
    let handle = std::thread::spawn(move || {
        let mut collector = Collector::default();
        let result = service.stream(
            &request(RequestTimeouts::default()),
            &mut collector,
            &cancel,
        );
        (result, collector)
    });
    std::thread::sleep(Duration::from_millis(60));
    trigger.cancel();
    let (result, collector) = handle.join().expect("gateway thread does not panic");

    let error = result.expect_err("cancelled stream returns an error");
    assert_eq!(error.error.kind, ProviderErrorKind::Cancelled);
    assert_eq!(
        collector.terminal_count(),
        1,
        "cancellation is exactly one terminal outcome"
    );
    assert_eq!(
        collector
            .events
            .iter()
            .filter(|event| matches!(event, ModelStreamEvent::Cancelled))
            .count(),
        1,
        "exactly one Cancelled event is emitted"
    );
    assert_eq!(
        collector
            .events
            .iter()
            .filter(|event| matches!(event, ModelStreamEvent::Completed { .. }))
            .count(),
        0,
        "cancellation must not surface a spurious completion"
    );
}

/// Invariant #7 (P03): `Started` is not stream activity. A provider that
/// accepted the request and then went silent must fail at
/// `first_token_timeout_ms`; treating `Started` as activity made it wait out
/// the whole (twice as large) `idle_timeout_ms` budget instead, so the
/// operator-configured first-token timeout never fired.
#[test]
fn first_token_timeout_fires_when_provider_starts_then_goes_silent() {
    const FIRST_TOKEN_MS: u64 = 60;
    const IDLE_MS: u64 = 1_200;
    let service = gateway_of(Arc::new(SilentPort));
    let timeouts = RequestTimeouts {
        first_token_timeout_ms: Some(FIRST_TOKEN_MS),
        idle_timeout_ms: Some(IDLE_MS),
        overall_timeout_ms: Some(5_000),
        ..RequestTimeouts::default()
    };
    let mut collector = Collector::default();
    let error = service
        .stream(&request(timeouts), &mut collector, &CancelToken::new())
        .expect_err("a provider that never produces content cannot succeed");

    assert_eq!(error.error.kind, ProviderErrorKind::Timeout);
    let attempt = error
        .attempts
        .first()
        .expect("the failed attempt is recorded in the error provenance");
    // Dispatch happened and the stream opened, but nothing was ever produced.
    assert_eq!(
        attempt.phase,
        Some(wind_model::application::FailurePhase::RequestSent)
    );
    assert!(
        attempt.elapsed_ms < IDLE_MS,
        "the request burned the {IDLE_MS}ms idle budget ({}) instead of failing at \
         the {FIRST_TOKEN_MS}ms first-token timeout: `Started` was counted as activity",
        attempt.elapsed_ms
    );
    assert_eq!(collector.terminal_count(), 1);
}
