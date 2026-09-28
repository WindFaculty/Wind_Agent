//! Provider stream-protocol faults, observed through the real production path.
//!
//! A local fault server emits a well-formed HTTP 200 and then a *malformed or
//! truncated* event stream. Every case here shares one governing rule: once the
//! stream has begun, the attempt is action-bearing and must never be retried or
//! stitched onto another provider. The interesting question is therefore not
//! "does it fail" but **which of these are failures at all** — a stream can end
//! without its `[DONE]` sentinel, or terminate on `finish_reason: "length"`, and
//! still be a perfectly good completion.

#![allow(clippy::result_large_err)]

mod support;

use std::path::Path;
use std::time::Duration;

use support::{
    create_request, wait_until, write_router_config_with, ChildRouter, FaultMode, FaultServer,
    Timeouts,
};
use wind_router::{RequestState, RequestStatusResponse};

const MODEL: &str = "openrouter/stealth/union-alpha";

fn request(id: &str) -> wind_router::CreateRequest {
    create_request(id, MODEL, 1000, 128, None)
}

fn fast_timeouts() -> Timeouts {
    Timeouts {
        attempt_ms: 6000,
        first_visible_output_ms: 3000,
        stream_idle_ms: 3000,
        provider_overall_ms: 6000,
        provider_first_token_ms: 3000,
        provider_idle_ms: 3000,
    }
}

fn setup(dir: &Path, server: &FaultServer) -> ChildRouter {
    let config = write_router_config_with(
        dir,
        &server.endpoint(),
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

fn drive(id: &str, mode: FaultMode) -> (RequestStatusResponse, usize) {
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
        "the stream fault to terminate",
    )
    .unwrap_or_else(|error| panic!("{id}: {error}"));
    (status, server.hits())
}

// ---------------------------------------------------------------------------
// Malformed frames that must fail
// ---------------------------------------------------------------------------

/// A `data:` line that is not JSON leaves the stream unreadable. It fails, and
/// it fails as `MalformedResponse` — not as a fabricated success.
#[test]
fn a_malformed_data_frame_fails_without_being_retried() {
    let (observed, hits) = drive(
        "malformed-data",
        FaultMode::MalformedData {
            text: "before the bad frame".to_string(),
        },
    );
    assert_eq!(observed.state, RequestState::Failed, "{observed:?}");
    assert_eq!(hits, 1, "a broken frame is not replayed elsewhere");
    let error = observed.error.expect("typed error");
    assert_eq!(error.kind, wind_model::ProviderErrorKind::MalformedResponse, "{error:?}");
}

/// A provider that reports an error *in band*, after content has started, is
/// still an error. The router must not read the partial text as a completion.
#[test]
fn a_provider_error_event_mid_stream_fails_the_request() {
    let (observed, hits) = drive(
        "stream-error",
        FaultMode::StreamErrorEvent {
            text: "before the error".to_string(),
        },
    );
    assert_eq!(observed.state, RequestState::Failed, "{observed:?}");
    assert_eq!(hits, 1, "a failed stream is not replayed elsewhere");
    assert!(
        observed.final_response.is_none(),
        "partial text must not be promoted to a final response: {observed:?}"
    );
}

// ---------------------------------------------------------------------------
// Streams that are unusual but complete
// ---------------------------------------------------------------------------

/// The `[DONE]` sentinel is a transport convention, not the completion marker.
/// A stream that ends on a real `finish_reason` has completed, and requiring
/// the sentinel on top would fail a provider that is otherwise answering
/// correctly.
#[test]
fn a_stream_that_ends_without_a_done_sentinel_still_completes() {
    let (observed, hits) = drive(
        "missing-done",
        FaultMode::MissingDone {
            text: "no sentinel".to_string(),
        },
    );
    assert_eq!(observed.state, RequestState::Succeeded, "{observed:?}");
    assert_eq!(hits, 1, "one physical attempt, no retry");
    let response = observed.final_response.expect("final response");
    assert_eq!(response.text, "no sentinel", "the text still arrives");
}

/// `finish_reason: "length"` means the provider truncated on its output cap.
/// That is a successful, complete response from the router's point of view —
/// the caller asked for a cap and got exactly one.
#[test]
fn a_provider_truncated_on_its_output_cap_still_completes() {
    let (observed, hits) = drive(
        "finish-length",
        FaultMode::FinishLength {
            text: "truncated by the provider".to_string(),
        },
    );
    assert_eq!(observed.state, RequestState::Succeeded, "{observed:?}");
    assert_eq!(hits, 1, "one physical attempt, no retry");
    let response = observed.final_response.expect("final response");
    assert_eq!(response.text, "truncated by the provider");
}

/// A single delta far larger than any sane `max_output_tokens` must not break
/// framing.
#[test]
fn an_oversized_delta_is_streamed_without_breaking_framing() {
    let (observed, hits) = drive("huge-chunk", FaultMode::HugeChunk { bytes: 64 * 1024 });
    assert_eq!(observed.state, RequestState::Succeeded, "{observed:?}");
    assert_eq!(hits, 1, "one physical attempt, no retry");
    let response = observed.final_response.expect("final response");
    assert_eq!(
        response.text.len(),
        64 * 1024,
        "every byte of the oversized delta must survive"
    );
}

/// Bytes the decoder cannot represent become U+FFFD rather than failing the
/// whole response. This is a deliberate leniency: one bad byte in a long
/// completion should not discard the rest of it, and the substitution is
/// visible to the caller instead of silent.
///
/// It is pinned here because the alternative — failing the request — is a
/// defensible policy too, and the choice should not drift unnoticed.
#[test]
fn undecodable_bytes_are_substituted_rather_than_failing_the_response() {
    let (observed, hits) = drive(
        "non-utf8",
        FaultMode::NonUtf8Data {
            text: "before the bad bytes".to_string(),
        },
    );
    assert_eq!(observed.state, RequestState::Succeeded, "{observed:?}");
    assert_eq!(hits, 1, "one physical attempt, no retry");
    let response = observed.final_response.expect("final response");
    assert!(
        response.text.starts_with("before the bad bytes"),
        "the decodable prefix must survive: {:?}",
        response.text
    );
    assert!(
        response.text.contains('\u{fffd}'),
        "the undecodable bytes must surface as a substitution, not vanish: {:?}",
        response.text
    );
}

/// A stream of nothing but SSE comments carries no model output. The router
/// reports it as a completion with empty text rather than an error — the same
/// policy `p02_provider_process::a05` pins for an empty completion, where the
/// rule is that no text is invented.
#[test]
fn a_comment_only_stream_completes_with_no_invented_text() {
    let (observed, hits) = drive("comments-only", FaultMode::CommentsOnly);
    assert_eq!(observed.state, RequestState::Succeeded, "{observed:?}");
    assert_eq!(hits, 1, "one physical attempt, no retry");
    let response = observed.final_response.expect("final response");
    assert_eq!(response.text, "", "no text is invented");
}

// ---------------------------------------------------------------------------
// Invariants
// ---------------------------------------------------------------------------

/// Every malformed stream must terminate. A stream that leaves a request
/// hanging is the one failure the router is never allowed to have.
#[test]
fn every_malformed_stream_terminates() {
    let cases: Vec<(&str, FaultMode)> = vec![
        (
            "missing-done",
            FaultMode::MissingDone {
                text: "no sentinel".to_string(),
            },
        ),
        (
            "malformed-data",
            FaultMode::MalformedData {
                text: "before".to_string(),
            },
        ),
        (
            "stream-error",
            FaultMode::StreamErrorEvent {
                text: "before".to_string(),
            },
        ),
        (
            "non-utf8",
            FaultMode::NonUtf8Data {
                text: "before".to_string(),
            },
        ),
        ("comments-only", FaultMode::CommentsOnly),
        (
            "finish-length",
            FaultMode::FinishLength {
                text: "short".to_string(),
            },
        ),
        ("huge-chunk", FaultMode::HugeChunk { bytes: 64 * 1024 }),
    ];
    for (label, mode) in cases {
        let (observed, hits) = drive(label, mode);
        assert!(
            observed.state.is_terminal(),
            "{label} did not terminate: {observed:?}"
        );
        assert!(
            observed.error.is_some() || observed.final_response.is_some(),
            "{label} ended with neither a response nor a typed error: {observed:?}"
        );
        assert!(
            hits >= 1,
            "{label} never reached the provider at all"
        );
    }
}

/// A stream that produced output is action-bearing: replaying it on another
/// credential is how a duplicate side effect happens.
#[test]
fn a_stream_that_started_is_never_replayed_on_another_credential() {
    for (label, mode) in [
        (
            "dropped-mid",
            FaultMode::DropMidStream {
                text: "half".to_string(),
            },
        ),
        (
            "malformed-after-text",
            FaultMode::MalformedData {
                text: "visible text first".to_string(),
            },
        ),
        (
            "error-after-text",
            FaultMode::StreamErrorEvent {
                text: "visible text first".to_string(),
            },
        ),
    ] {
        let (observed, hits) = drive(label, mode);
        if observed.state == RequestState::Failed {
            assert_eq!(
                hits,
                1,
                "{label} emitted text and then failed; it must not be replayed: {observed:?}"
            );
        }
    }
}
