//! Provider transport faults, observed through the real production path.
//!
//! These are the faults where **the provider never answered**. They are the
//! exact cases `docs/architecture/router-contract.md` calls ambiguous:
//!
//! > If the upstream may have processed a request but its response was lost,
//! > the router classifies the result as ambiguous … It does not retry blindly.
//!
//! The status-fault suite proves the complementary half — a 503 or a 504 is an
//! *answer*, so it earns a further attempt. This file pins the other half down,
//! because the two are easy to confuse and the failure mode of getting it
//! wrong is a double bill rather than a failed request.
//!
//! The invariant asserted throughout: an unanswered request is attempted
//! **exactly once**. If a socket dies with the response lost, no credential
//! switch and no backoff may hide the fact that the provider might already
//! have run the model.

#![allow(clippy::result_large_err)]

mod support;

use std::path::Path;
use std::time::{Duration, Instant};

use support::{
    create_request, free_port, wait_until, write_router_config_with, ChildRouter, FaultMode,
    FaultServer, RawFaultServer, RawMode, Timeouts,
};
use wind_router::{RequestState, RequestStatusResponse};

const MODEL: &str = "openrouter/stealth/union-alpha";

/// Short enough that a "provider never answers" test costs a second instead of
/// eight, long enough that a healthy local server is never the thing being
/// measured.
fn fast_timeouts() -> Timeouts {
    Timeouts {
        attempt_ms: 3000,
        first_visible_output_ms: 1200,
        stream_idle_ms: 1500,
        provider_overall_ms: 3000,
        provider_first_token_ms: 1200,
        provider_idle_ms: 1500,
    }
}

fn request(id: &str) -> wind_router::CreateRequest {
    create_request(id, MODEL, 1000, 128, None)
}

fn setup_at(dir: &Path, endpoint: &str) -> ChildRouter {
    let config = write_router_config_with(
        dir,
        endpoint,
        MODEL,
        200,
        &dir.join("budget.db"),
        5.0,
        4,
        3,
        fast_timeouts(),
    );
    ChildRouter::spawn(&dir.join("router.db"), &config, &[])
}

/// Attempts that actually reached a provider, as opposed to routes the pool
/// skipped for lack of an eligible credential.
fn physical_attempts(status: &RequestStatusResponse) -> usize {
    status
        .attempts
        .iter()
        .filter(|attempt| !attempt.skipped)
        .count()
}

fn drive(id: &str, endpoint: &str, limit: Duration) -> RequestStatusResponse {
    let dir = tempfile::tempdir().expect("tempdir");
    let router = setup_at(dir.path(), endpoint);
    let admin = router.admin();
    admin.submit(&request(id)).expect("submit accepted");
    wait_until(
        limit,
        || {
            let status = admin.status(id).unwrap();
            status.state.is_terminal().then_some(status)
        },
        id,
    )
    .unwrap_or_else(|error| panic!("{id}: {error}"))
}

// ---------------------------------------------------------------------------
// The safety invariant
// ---------------------------------------------------------------------------

/// A response that is lost mid-flight must never be retried, however far the
/// attempt had progressed.
fn assert_not_retried(label: &str, status: &RequestStatusResponse) {
    assert_eq!(
        status.state,
        RequestState::Failed,
        "{label} must fail rather than fabricate a success: {status:?}"
    );
    assert_eq!(
        physical_attempts(status),
        1,
        "{label} reached the provider {} times; an unanswered request is \
         ambiguous and must be attempted exactly once: {:?}",
        physical_attempts(status),
        status.attempts
    );
    assert!(
        status.error.is_some(),
        "{label} must end with a typed error: {status:?}"
    );
}

/// The stream broke after a response had already begun flowing. The provider
/// demonstrably started work, so a second attempt is a double bill.
#[test]
fn a_stream_dropped_mid_flight_is_attempted_exactly_once() {
    let dir = tempfile::tempdir().unwrap();
    let server = FaultServer::start(FaultMode::DropMidStream {
        text: "half a sen".to_string(),
    });
    let router = setup_at(dir.path(), &server.endpoint());
    let admin = router.admin();

    admin.submit(&request("drop-mid")).expect("submit accepted");
    let status = wait_until(
        Duration::from_secs(30),
        || {
            let status = admin.status("drop-mid").unwrap();
            status.state.is_terminal().then_some(status)
        },
        "the dropped stream to terminate",
    )
    .expect("a torn stream must terminate, not hang");

    assert_not_retried("dropped mid-stream", &status);
    assert_eq!(server.hits(), 1, "one physical HTTP request, no retry");
}

/// The provider accepted the TCP connection, read the request, and closed
/// without ever writing a response.
#[test]
fn a_provider_that_closes_before_responding_is_attempted_exactly_once() {
    let raw = RawFaultServer::start(RawMode::CloseAfterRequest);
    let status = drive(
        "close-before-response",
        &raw.endpoint(),
        Duration::from_secs(30),
    );
    assert_not_retried("closed before responding", &status);
}

/// The provider writes bytes that are not an HTTP response at all.
#[test]
fn a_provider_that_answers_garbage_is_attempted_exactly_once() {
    let raw = RawFaultServer::start(RawMode::GarbageResponse);
    let status = drive("garbage-response", &raw.endpoint(), Duration::from_secs(30));
    assert_not_retried("garbage response", &status);
}

/// Nothing is listening on the endpoint: the connect is refused outright.
#[test]
fn a_refused_connection_is_attempted_exactly_once() {
    // `free_port` binds and releases, so nothing is holding the port.
    let endpoint = format!("http://127.0.0.1:{}/v1", free_port());
    let status = drive("refused", &endpoint, Duration::from_secs(30));
    assert_not_retried("refused connection", &status);
}

/// A provider that accepts the request and then says nothing at all must be
/// bounded by the router's own timeout, not by the test's patience.
#[test]
fn a_provider_that_never_answers_is_bounded_by_the_first_visible_output_timeout() {
    let dir = tempfile::tempdir().unwrap();
    let server = FaultServer::start(FaultMode::NeverRespond);
    let router = setup_at(dir.path(), &server.endpoint());
    let admin = router.admin();

    let started = Instant::now();
    admin
        .submit(&request("never-answers"))
        .expect("submit accepted");
    let status = wait_until(
        Duration::from_secs(30),
        || {
            let status = admin.status("never-answers").unwrap();
            status.state.is_terminal().then_some(status)
        },
        "a silent provider to be timed out",
    )
    .expect("the router must give up on a silent provider on its own");

    let elapsed = started.elapsed();
    assert_eq!(status.state, RequestState::Failed, "{status:?}");
    assert_not_retried("silent provider", &status);
    assert_eq!(
        server.hits(),
        1,
        "the silent provider is asked exactly once"
    );
    assert!(
        elapsed < Duration::from_secs(25),
        "a silent provider must be bounded by the configured timeout, took {elapsed:?}"
    );

    // The attempt must be on the record, not merely implied by the failure: a
    // provider that hangs used to leave an empty attempt list, indistinguishable
    // from a request that never left the building.
    let abandoned = &status.attempts[0];
    assert!(!abandoned.skipped, "the attempt was really dispatched");
    assert!(
        !abandoned.provider_id.is_empty(),
        "the record must carry a provider field rather than an empty one"
    );
    assert!(
        abandoned.elapsed_ms > 0,
        "the record must carry how long the attempt ran"
    );
    assert!(
        abandoned.error.is_some(),
        "the record must carry the typed timeout, not just a marker"
    );
}

/// When the request does not pin a provider, the runner cannot say which
/// provider the stuck worker reached — the instance is chosen inside the
/// gateway, by the very call that is hung. The record must then say so rather
/// than guess, because a plausible-looking id in a persisted audit record is
/// worse than an honest gap.
#[test]
fn an_abandoned_attempt_does_not_guess_the_provider_it_could_not_observe() {
    let dir = tempfile::tempdir().unwrap();
    let server = FaultServer::start(FaultMode::NeverRespond);
    let router = setup_at(dir.path(), &server.endpoint());
    let admin = router.admin();

    // `create_request` leaves `provider_id` unset, so routing is the
    // gateway's choice and the runner has nothing to report.
    admin
        .submit(&request("unpinned-provider"))
        .expect("submit accepted");
    let status = wait_until(
        Duration::from_secs(30),
        || {
            let status = admin.status("unpinned-provider").unwrap();
            status.state.is_terminal().then_some(status)
        },
        "the silent provider to be timed out",
    )
    .expect("the router must give up on a silent provider on its own");

    let abandoned = &status.attempts[0];
    assert_eq!(
        abandoned.provider_id, "unknown",
        "an unpinned request must not acquire a provider id by guesswork"
    );
    assert_eq!(
        abandoned.instance_id, "unknown",
        "the instance is chosen inside the gateway; the runner must not invent one"
    );
}

/// A 200 whose body is not an event stream never produces a completion
/// marker, and the failure is not retryable — the stream had already begun.
#[test]
fn a_body_that_is_not_an_event_stream_is_attempted_exactly_once() {
    let dir = tempfile::tempdir().unwrap();
    let server = FaultServer::start(FaultMode::GarbageBody { bytes: vec![] });
    let router = setup_at(dir.path(), &server.endpoint());
    let admin = router.admin();

    admin
        .submit(&request("garbage-body"))
        .expect("submit accepted");
    let status = wait_until(
        Duration::from_secs(30),
        || {
            let status = admin.status("garbage-body").unwrap();
            status.state.is_terminal().then_some(status)
        },
        "a non-SSE body to terminate",
    )
    .expect("a body that is not an event stream must terminate");

    assert_not_retried("non-SSE body", &status);
    assert_eq!(server.hits(), 1, "one physical HTTP request, no retry");
}
