//! P02 — live-path provider behaviour through a real `wind-router` process.
//!
//! A local fault server speaks the OpenAI-compatible SSE contract while the
//! real `wind-router` binary, `wind-model` gateway and `OpenRouterAdapter`
//! handle the request. No live key is required; the fault server is the only
//! substituted boundary and every other layer is the production path.
//!
//! Coverage:
//! * A03 — replay of a captured (redacted) stream with reasoning and fragmented
//!   tool calls, plus the cancelled-stream terminal behaviour.
//! * A04 — 429 then 200 retry policy; cancel while waiting for quota.
//! * A05 — 401/403/400 and empty completion are classified, never looped.

#![allow(clippy::result_large_err)]

mod support;

use std::path::Path;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::json;
use support::{create_request, wait_until, write_router_config, ChildRouter, FaultMode, FaultServer};
use wind_model::domain::{FinishReason, ProviderErrorKind, ToolCallStatus};
use wind_router::{RequestState, SseControl};

fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .join("fixtures")
        .join("p02")
        .join(name)
}

fn request(id: &str) -> wind_router::CreateRequest {
    create_request(id, "openrouter/stealth/union-alpha", 1000, 128, None)
}

fn setup(dir: &Path, server: &FaultServer, cooldown_ms: u64) -> (ChildRouter, PathBuf) {
    let ledger = dir.join("budget.db");
    let config = write_router_config(
        dir,
        &server.endpoint(),
        "openrouter/stealth/union-alpha",
        cooldown_ms,
        &ledger,
        5.0,
        4,
        3,
    );
    let db = dir.join("router.db");
    let router = ChildRouter::spawn(&db, &config, &[]);
    (router, ledger)
}

// ---------------------------------------------------------------------------
// A04 — 429 then 200
// ---------------------------------------------------------------------------

#[test]
fn p02_a04_rate_limit_then_success_retries_within_policy() {
    let dir = tempfile::tempdir().unwrap();
    let server = FaultServer::start(FaultMode::RateLimitThenSuccess {
        text: "pong".to_string(),
    });
    let (router, _ledger) = setup(dir.path(), &server, 250);
    let admin = router.admin();

    let accepted = admin
        .submit(&request("a04-ratelimit"))
        .expect("submit accepted");
    assert_eq!(accepted.request_id, "a04-ratelimit");
    assert!(
        !accepted.state.is_terminal(),
        "the request is admitted and running: {accepted:?}"
    );

    let saw_done = wait_until(
        Duration::from_secs(30),
        || {
            let status = admin.status("a04-ratelimit").unwrap();
            if status.state.is_terminal() {
                Some(status)
            } else {
                None
            }
        },
        "rate-limit retry to finish",
    )
    .expect("the 429-then-200 request must terminate");

    assert_eq!(saw_done.state, RequestState::Succeeded, "{saw_done:?}");
    let response = saw_done.final_response.expect("final response");
    assert_eq!(response.text, "pong");
    assert_eq!(
        server.hits(),
        2,
        "exactly one retry after the 429, never a storm"
    );
    assert_eq!(
        saw_done.attempts_count, 2,
        "two physical attempts observed"
    );
}

#[test]
fn p02_a04_cancel_while_waiting_for_quota_ends_promptly() {
    let dir = tempfile::tempdir().unwrap();
    let server = FaultServer::start(FaultMode::AlwaysRateLimit {
        retry_after_seconds: 60,
    });
    let (router, _ledger) = setup(dir.path(), &server, 60_000);
    let admin = router.admin();

    admin
        .submit(&request("a04-cancel-wait"))
        .expect("submit accepted");

    // The request must park in the quota wait after exactly one attempt.
    let waiting = wait_until(
        Duration::from_secs(15),
        || {
            let status = admin.status("a04-cancel-wait").unwrap();
            if status.state == RequestState::WaitingRetry && server.hits() >= 1 {
                Some(status)
            } else {
                None
            }
        },
        "quota wait",
    )
    .expect("the request waits for the quota cooldown");
    assert!(
        waiting.next_eligible_at_utc.is_some(),
        "the wait carries its next eligible time: {waiting:?}"
    );

    let started = Instant::now();
    admin.cancel("a04-cancel-wait").expect("cancel accepted");
    let cancelled = wait_until(
        Duration::from_secs(5),
        || {
            let status = admin.status("a04-cancel-wait").unwrap();
            if status.state.is_terminal() {
                Some(status)
            } else {
                None
            }
        },
        "cancel to terminate the wait",
    )
    .expect("cancel must end the quota wait promptly");

    assert_eq!(cancelled.state, RequestState::Cancelled, "{cancelled:?}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "cancel took {:?}",
        started.elapsed()
    );
    assert_eq!(
        server.hits(),
        1,
        "a cancelled wait opens no further physical attempt"
    );
}

// ---------------------------------------------------------------------------
// A05 — auth, invalid payload and empty completion taxonomy
// ---------------------------------------------------------------------------

#[test]
fn p02_a05_auth_failure_quarantines_without_looping() {
    let dir = tempfile::tempdir().unwrap();
    let server = FaultServer::start(FaultMode::Unauthorized);
    let (router, _ledger) = setup(dir.path(), &server, 200);
    let admin = router.admin();

    admin
        .submit(&request("a05-auth"))
        .expect("submit accepted");
    let failed = wait_until(
        Duration::from_secs(20),
        || {
            let status = admin.status("a05-auth").unwrap();
            if status.state.is_terminal() {
                Some(status)
            } else {
                None
            }
        },
        "auth failure to terminate",
    )
    .expect("401 must terminate, not loop");

    assert_eq!(failed.state, RequestState::Failed, "{failed:?}");
    assert!(
        failed
            .attempts
            .iter()
            .any(|attempt| attempt.error.as_ref().map(|error| error.kind)
                == Some(ProviderErrorKind::Authentication)),
        "the 401 is classified as an authentication failure: {:?}",
        failed.attempts
    );
    assert!(
        failed.error.is_some(),
        "the request ends with a typed error, not a fabricated success"
    );
    assert_eq!(server.hits(), 1, "the key is quarantined after one 401");

    // A second request finds the only credential in auth quarantine: it must
    // fail without opening another physical attempt.
    admin
        .submit(&request("a05-auth-second"))
        .expect("submit accepted");
    let second = wait_until(
        Duration::from_secs(20),
        || {
            let status = admin.status("a05-auth-second").unwrap();
            if status.state.is_terminal() {
                Some(status)
            } else {
                None
            }
        },
        "second auth failure to terminate",
    )
    .expect("the quarantined key must not be retried");
    assert_eq!(second.state, RequestState::Failed, "{second:?}");
    assert_eq!(server.hits(), 1, "no attempt against a quarantined key");
}

#[test]
fn p02_a05_permission_failure_is_quarantined_without_looping() {
    let dir = tempfile::tempdir().unwrap();
    let server = FaultServer::start(FaultMode::Forbidden);
    let (router, _ledger) = setup(dir.path(), &server, 200);
    let admin = router.admin();

    admin
        .submit(&request("a05-forbidden"))
        .expect("submit accepted");
    let failed = wait_until(
        Duration::from_secs(20),
        || {
            let status = admin.status("a05-forbidden").unwrap();
            if status.state.is_terminal() {
                Some(status)
            } else {
                None
            }
        },
        "permission failure to terminate",
    )
    .expect("403 must terminate, not loop");

    assert_eq!(failed.state, RequestState::Failed, "{failed:?}");
    assert!(
        failed
            .attempts
            .iter()
            .any(|attempt| attempt.error.as_ref().map(|error| error.kind)
                == Some(ProviderErrorKind::Permission)),
        "the 403 is classified as a permission failure: {:?}",
        failed.attempts
    );
    assert_eq!(server.hits(), 1, "the key is quarantined after one 403");
}

#[test]
fn p02_a05_bad_request_is_terminal_after_one_attempt() {
    let dir = tempfile::tempdir().unwrap();
    let server = FaultServer::start(FaultMode::BadRequest);
    let (router, _ledger) = setup(dir.path(), &server, 200);
    let admin = router.admin();

    admin
        .submit(&request("a05-bad"))
        .expect("submit accepted");
    let failed = wait_until(
        Duration::from_secs(20),
        || {
            let status = admin.status("a05-bad").unwrap();
            if status.state.is_terminal() {
                Some(status)
            } else {
                None
            }
        },
        "invalid payload to terminate",
    )
    .expect("400 must terminate");

    assert_eq!(failed.state, RequestState::Failed, "{failed:?}");
    let error = failed.error.expect("typed error");
    assert_eq!(error.kind, ProviderErrorKind::InvalidRequest, "{error:?}");
    assert_eq!(
        server.hits(),
        1,
        "an invalid payload is terminal after exactly one physical attempt"
    );
}

#[test]
fn p02_a05_empty_completion_is_not_a_fabricated_answer() {
    let dir = tempfile::tempdir().unwrap();
    let server = FaultServer::start(FaultMode::EmptyCompletion);
    let (router, _ledger) = setup(dir.path(), &server, 200);
    let admin = router.admin();

    admin
        .submit(&request("a05-empty"))
        .expect("submit accepted");
    let status = wait_until(
        Duration::from_secs(20),
        || {
            let status = admin.status("a05-empty").unwrap();
            if status.state.is_terminal() {
                Some(status)
            } else {
                None
            }
        },
        "empty completion to terminate",
    )
    .expect("the empty completion must terminate");

    assert_eq!(status.state, RequestState::Succeeded, "{status:?}");
    let response = status.final_response.expect("final response");
    assert_eq!(response.text, "", "no text is invented");
    assert!(
        !response.finish_reason.as_str().is_empty(),
        "the unknown finish reason is preserved verbatim: {:?}",
        response.finish_reason
    );
    assert_eq!(server.hits(), 1, "an empty completion is not retried here");
}

// ---------------------------------------------------------------------------
// A03 — captured stream replay
// ---------------------------------------------------------------------------

/// Independent expectations derived from the captured fixture itself: the
/// concatenation of its reasoning deltas, its fragmented tool arguments and the
/// provider-reported cost. The replay must reproduce exactly these.
fn fixture_expectations(path: &Path) -> (String, String, serde_json::Value, Option<f64>) {
    let raw = std::fs::read_to_string(path).expect("read captured fixture");
    let mut reasoning = String::new();
    let mut tool_name = String::new();
    let mut arguments = String::new();
    let mut cost = None;
    for line in raw.lines() {
        let Some(data) = line.strip_prefix("data: ") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(data) else {
            continue;
        };
        if let Some(reported) = value
            .get("usage")
            .and_then(|usage| usage.get("cost"))
            .and_then(serde_json::Value::as_f64)
        {
            cost = Some(reported);
        }
        let Some(delta) = value.pointer("/choices/0/delta") else {
            continue;
        };
        if let Some(text) = delta
            .get("reasoning")
            .or_else(|| delta.get("reasoning_content"))
            .and_then(serde_json::Value::as_str)
        {
            reasoning.push_str(text);
        }
        if let Some(calls) = delta.get("tool_calls").and_then(serde_json::Value::as_array) {
            for call in calls {
                if let Some(name) = call
                    .pointer("/function/name")
                    .and_then(serde_json::Value::as_str)
                {
                    tool_name = name.to_string();
                }
                if let Some(fragment) = call
                    .pointer("/function/arguments")
                    .and_then(serde_json::Value::as_str)
                {
                    arguments.push_str(fragment);
                }
            }
        }
    }
    let arguments =
        serde_json::from_str(&arguments).expect("the fixture tool arguments are valid JSON");
    (reasoning, tool_name, arguments, cost)
}

#[test]
fn p02_a03_captured_stream_replays_through_the_real_adapter() {
    let fixture = fixture_path("captured-stream.sse");
    assert!(
        fixture.exists(),
        "the captured stream fixture is required: {}",
        fixture.display()
    );
    let (expected_reasoning, expected_tool, expected_arguments, expected_cost) =
        fixture_expectations(&fixture);
    assert!(
        !expected_reasoning.is_empty(),
        "the capture must contain reasoning deltas"
    );
    assert!(
        !expected_tool.is_empty(),
        "the capture must contain a tool call"
    );

    let dir = tempfile::tempdir().unwrap();
    let server = FaultServer::start(FaultMode::ReplayFile { path: fixture });
    let (router, _ledger) = setup(dir.path(), &server, 200);
    let admin = router.admin();

    admin
        .submit(&request("a03-replay"))
        .expect("submit accepted");
    let status = wait_until(
        Duration::from_secs(20),
        || {
            let status = admin.status("a03-replay").unwrap();
            if status.state.is_terminal() {
                Some(status)
            } else {
                None
            }
        },
        "captured stream replay to terminate",
    )
    .expect("the replayed capture must terminate");

    assert_eq!(status.state, RequestState::Succeeded, "{status:?}");
    let response = status.final_response.expect("final response");

    // Reasoning stays out of the answer text and is reassembled in order.
    assert_eq!(response.text, "", "reasoning must not become the answer");
    assert_eq!(
        response.reasoning, expected_reasoning,
        "reasoning deltas reassemble exactly as captured"
    );

    // Fragmented tool arguments reassemble into one validated JSON object.
    assert_eq!(response.tool_calls.len(), 1, "{:?}", response.tool_calls);
    let call = &response.tool_calls[0];
    assert_eq!(call.tool_name, expected_tool);
    assert_eq!(call.arguments, expected_arguments);
    assert_ne!(call.status, ToolCallStatus::Invalid, "{call:?}");
    assert_eq!(response.finish_reason, FinishReason::ToolCalls);
    if let Some(expected_cost) = expected_cost {
        assert_eq!(response.usage.cost_usd, Some(expected_cost));
    }
    assert_eq!(status.attempts_count, 1, "one physical replay attempt");
}

#[test]
fn p02_a03_cancelled_stream_terminates_without_a_fabricated_completion() {
    let dir = tempfile::tempdir().unwrap();
    let server = FaultServer::start(FaultMode::SlowStream {
        text: "partial".to_string(),
    });
    let (router, _ledger) = setup(dir.path(), &server, 200);
    let admin = router.admin();

    admin
        .submit(&request("a03-cancel"))
        .expect("submit accepted");

    // Watch the canonical event stream from the beginning in a background
    // thread; it must end without a Completed event.
    let stream_admin = router.admin();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_flag = std::sync::Arc::clone(&stop);
    let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let events_sink = std::sync::Arc::clone(&events);
    let watcher = std::thread::spawn(move || {
        let outcome = stream_admin.stream_events("a03-cancel", 0, move |_seq, event| {
            events_sink.lock().unwrap().push(format!("{event:?}"));
            if stop_flag.load(std::sync::atomic::Ordering::SeqCst) {
                SseControl::Stop
            } else {
                SseControl::Continue
            }
        });
        outcome.is_ok()
    });

    // Wait for the first visible content delta, then cancel mid-stream.
    wait_until(
        Duration::from_secs(15),
        || {
            let seen = events.lock().unwrap().len();
            if seen >= 2 {
                Some(seen)
            } else {
                None
            }
        },
        "the first streamed events",
    )
    .expect("the slow stream must emit a delta");

    admin.cancel("a03-cancel").expect("cancel accepted");
    let status = wait_until(
        Duration::from_secs(10),
        || {
            let status = admin.status("a03-cancel").unwrap();
            if status.state.is_terminal() {
                Some(status)
            } else {
                None
            }
        },
        "stream cancel to terminate",
    )
    .expect("cancel must terminate the stream");

    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = watcher.join();

    assert_eq!(status.state, RequestState::Cancelled, "{status:?}");
    let events = events.lock().unwrap();
    assert!(
        !events.iter().any(|event| event.contains("Completed")),
        "a cancelled stream never reports Completed: {events:?}"
    );
}
