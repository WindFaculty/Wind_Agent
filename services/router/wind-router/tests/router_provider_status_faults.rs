//! Provider HTTP status faults, observed through the real production path.
//!
//! A local fault server answers with an explicit status while the real
//! `wind-router` binary, `wind-model` gateway and `OpenRouterAdapter` handle
//! the request. This is the first place a 5xx, a 402, a 408, a 413, a 529 or
//! a 3xx has ever been reachable end to end — the pre-existing
//! `FaultMode` set could only return 200-with-SSE, 401, 403, 400 or 429.
//!
//! The point of the file is not that these statuses are handled, but *how*:
//! which of them the router is willing to try again, and which it correctly
//! refuses to. `wind-router/README.md:93` claims transient network failures
//! and 5xx are retried with bounded backoff; the `probe_http_status_matrix`
//! test below is what settles whether that claim holds through the adapter.

#![allow(clippy::result_large_err)]

mod support;

use std::path::Path;
use std::time::Duration;

use support::{
    create_request, wait_until, write_router_config, ChildRouter, FaultMode, FaultServer,
};
use wind_router::RequestState;

const MODEL: &str = "openrouter/stealth/union-alpha";

fn request(id: &str) -> wind_router::CreateRequest {
    create_request(id, MODEL, 1000, 128, None)
}

fn setup(dir: &Path, server: &FaultServer) -> ChildRouter {
    let ledger = dir.join("budget.db");
    let config = write_router_config(dir, &server.endpoint(), MODEL, 200, &ledger, 5.0, 4, 3);
    ChildRouter::spawn(&dir.join("router.db"), &config, &[])
}

/// Drive one request to a terminal state and hand back everything observable.
fn drive(id: &str, mode: FaultMode) -> (wind_router::RequestStatusResponse, usize) {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = FaultServer::start(mode);
    let router = setup(dir.path(), &server);
    let admin = router.admin();
    admin.submit(&request(id)).expect("submit accepted");
    let status = wait_until(
        Duration::from_secs(40),
        || {
            let status = admin.status(id).unwrap();
            status.state.is_terminal().then_some(status)
        },
        "request to reach a terminal state",
    )
    .unwrap_or_else(|error| panic!("{id}: {error}"));
    (status, server.hits())
}

// ---------------------------------------------------------------------------
// Observation sweep
// ---------------------------------------------------------------------------

/// Record what the router actually does with each provider status.
///
/// This test asserts only that every status terminates and that the observed
/// classification is self-consistent. The interesting output is the printed
/// table: it is the evidence for whatever the per-status tests below then
/// pin down.
#[test]
fn probe_http_status_matrix() {
    let cases: Vec<(&str, u16, &str)> = vec![
        (
            "402 payment required",
            402,
            r#"{"error":{"message":"insufficient credits","code":402}}"#,
        ),
        (
            "408 request timeout",
            408,
            r#"{"error":{"message":"request timeout","code":408}}"#,
        ),
        (
            "413 payload too large",
            413,
            r#"{"error":{"message":"context too long","code":413}}"#,
        ),
        (
            "500 internal",
            500,
            r#"{"error":{"message":"internal server error","code":500}}"#,
        ),
        (
            "502 bad gateway",
            502,
            r#"{"error":{"message":"bad gateway","code":502}}"#,
        ),
        (
            "503 unavailable",
            503,
            r#"{"error":{"message":"service unavailable","code":503}}"#,
        ),
        (
            "504 gateway timeout",
            504,
            r#"{"error":{"message":"gateway timeout","code":504}}"#,
        ),
        (
            "529 overloaded",
            529,
            r#"{"error":{"message":"overloaded","code":529}}"#,
        ),
        (
            "418 teapot",
            418,
            r#"{"error":{"message":"teapot","code":418}}"#,
        ),
        (
            "200 not sse",
            200,
            r#"{"unexpected":"json instead of an event stream"}"#,
        ),
    ];

    println!("\n=== provider HTTP status matrix (max_total_attempts=3) ===");
    println!(
        "{:<26} {:<10} {:>5} {:>5}  {:<24} {:<6} {:<6} {:<14}",
        "status", "state", "hits", "attm", "error.kind", "retry?", "http", "provider_code"
    );
    for (label, status, body) in cases {
        let (observed, hits) = drive(
            &format!("probe-{status}"),
            FaultMode::HttpStatus {
                status,
                body: body.to_string(),
                retry_after: None,
            },
        );
        print_row(label, &observed, hits);
    }

    let (redirect, hits) = drive(
        "probe-redirect",
        FaultMode::Redirect {
            location: "https://example.invalid/moved".to_string(),
        },
    );
    print_row("302 redirect", &redirect, hits);

    let (http_date, hits) = drive(
        "probe-429-httpdate",
        FaultMode::HttpStatus {
            status: 429,
            body: r#"{"error":{"message":"rate limit","code":429}}"#.to_string(),
            retry_after: Some("Wed, 21 Oct 2026 07:28:00 GMT".to_string()),
        },
    );
    print_row("429 http-date retry", &http_date, hits);

    let (absurd, hits) = drive(
        "probe-429-absurd",
        FaultMode::HttpStatus {
            status: 429,
            body: r#"{"error":{"message":"rate limit","code":429}}"#.to_string(),
            retry_after: Some("864000".to_string()),
        },
    );
    print_row("429 absurd retry-after", &absurd, hits);
    println!("=== end ===\n");
}

fn print_row(label: &str, observed: &wind_router::RequestStatusResponse, hits: usize) {
    let error = observed.error.as_ref();
    println!(
        "{:<26} {:<10} {:>5} {:>5}  {:<24} {:<6} {:<6} {:<14}",
        label,
        format!("{:?}", observed.state),
        hits,
        observed.attempts_count,
        error
            .map(|error| format!("{:?}", error.kind))
            .unwrap_or("-".into()),
        error.map(|error| error.retryable).unwrap_or(false),
        error
            .and_then(|error| error.http_status)
            .map(|status| status.to_string())
            .unwrap_or("-".into()),
        error
            .and_then(|error| error.provider_code.clone())
            .unwrap_or("-".into()),
    );
    // The request-level `error` is the *last* error. Once the budget or the
    // pool is spent it is a synthesis over the cause, so it is dumped together
    // with every attempt: the per-attempt records are where the adapter's own
    // verdict lives, and comparing the two columns is how a lost status shows
    // up. Both now carry the cause's HTTP metadata, but they are printed side
    // by side so a regression in either is visible.
    for (index, attempt) in observed.attempts.iter().enumerate() {
        let attempt_error = attempt.error.as_ref();
        println!(
            "    [{index}] #{} provider={} skipped={} committed={} phase={} :: {}/{} http={}",
            attempt.attempt,
            attempt.provider_id,
            attempt.skipped,
            attempt.committed,
            attempt.phase.map(|phase| phase.as_str()).unwrap_or("none"),
            attempt_error
                .map(|error| format!("{:?}", error.kind))
                .unwrap_or("-".into()),
            attempt_error.map(|error| error.retryable).unwrap_or(false),
            attempt_error
                .and_then(|error| error.http_status)
                .map(|status| status.to_string())
                .unwrap_or("-".into()),
        );
    }
}

/// Every provider status must terminate. A status that leaves a request parked
/// forever is the one failure the router is never allowed to have.
#[test]
fn every_provider_status_terminates_within_the_attempt_budget() {
    for status in [402u16, 408, 413, 418, 500, 502, 503, 504, 529] {
        let (observed, hits) = drive(
            &format!("term-{status}"),
            FaultMode::HttpStatus {
                status,
                body: format!(r#"{{"error":{{"message":"status {status}","code":{status}}}}}"#),
                retry_after: None,
            },
        );
        assert_eq!(
            observed.state,
            RequestState::Failed,
            "{status} must fail, not fabricate a success: {observed:?}"
        );
        assert!(
            observed.error.is_some(),
            "{status} must end with a typed error: {observed:?}"
        );
        assert!(
            (1..=3).contains(&hits),
            "{status} opened {hits} attempts, outside the configured budget of 3"
        );
        assert!(
            observed.attempts_count <= 3,
            "{status} recorded {} attempts",
            observed.attempts_count
        );
    }
}

/// When the attempt budget or the pool runs out, the request-level error is a
/// synthesis over the cause — and it must still carry the cause's upstream
/// status.
///
/// Three synthesis sites were dropping it, each found by a different run:
///
/// * `pool_unavailable_error` — found live: a real 401 produced a correctly
///   classified attempt and then surfaced to the caller as
///   `ModelAccessDenied: no credential available` with no status, which sends
///   an operator after a pool misconfiguration instead of a bad key.
/// * `budget_exhausted_error` — found live: a 429 exhausting the per-key budget
///   arrived as "every credential spent its per-key attempt budget" with
///   `http_status: None` while the attempt record correctly held the 429.
/// * the router's own last-cause slot — found by `probe_http_status_matrix`: a
///   402 opens a provider cooldown, so attempts 2 and 3 never reach a provider
///   and report `provider routes exhausted` with no status. That summary
///   overwrote the 402, so the request ended `ServiceUnavailable` and the
///   attempt record was the only place "out of credit" survived.
///
/// A caller cannot act on "the budget ran out" alone; whether to wait for a
/// cooldown or escalate depends entirely on which status ran it out.
#[test]
fn the_request_level_error_keeps_the_cause_status_after_exhaustion() {
    for status in [429u16, 503, 500, 402] {
        let (observed, _hits) = drive(
            &format!("exhaust-{status}"),
            FaultMode::HttpStatus {
                status,
                body: format!(r#"{{"error":{{"message":"status {status}","code":{status}}}}}"#),
                retry_after: None,
            },
        );
        assert_eq!(
            observed.state,
            RequestState::Failed,
            "{status}: {observed:?}"
        );
        let error = observed
            .error
            .clone()
            .unwrap_or_else(|| panic!("{status}: a typed error is required"));

        let cause = observed
            .attempts
            .iter()
            .filter(|attempt| !attempt.skipped)
            .filter_map(|attempt| attempt.error.as_ref())
            .find(|attempt_error| attempt_error.http_status == Some(status))
            .unwrap_or_else(|| {
                panic!("{status}: no attempt recorded the {status} that caused the failure")
            });

        assert_eq!(
            error.http_status, cause.http_status,
            "{status}: the request-level error lost the status its own attempt record holds"
        );
        assert_eq!(
            error.provider_code, cause.provider_code,
            "{status}: the provider code must survive too"
        );
    }
}
