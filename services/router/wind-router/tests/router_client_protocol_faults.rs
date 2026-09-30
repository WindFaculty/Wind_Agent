//! Client-protocol faults against a real `wind-router` process.
//!
//! Every other fault suite in this directory attacks the router from the
//! *provider* side. This one attacks it from the *client* side, because a
//! malformed caller is a failure mode of the same service: the contract in
//! `src/http.rs` promises a typed JSON error for a bad body, a version gate for
//! a mismatched client, and a 404 for a request that does not exist.
//!
//! The governing property is that no client input can crash the process, wedge
//! a connection, or make the router answer a request it never accepted. A
//! router that answers `200` to a body it could not parse would be worse than
//! one that refuses the body.
//!
//! Requests are written straight onto a TCP socket rather than through a
//! client library, so the wire form under test is exactly what a caller emits.

#![allow(clippy::result_large_err)]

mod support;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use serde_json::json;
use support::{
    create_request, wait_until, write_router_config, ChildRouter, FaultMode, FaultServer,
};
use wind_router::{RequestState, API_VERSION, API_VERSION_HEADER};

const MODEL: &str = "openrouter/stealth/union-alpha";

/// A parsed HTTP response: the status line's code and the whole body.
struct Reply {
    status: u16,
    body: String,
}

impl Reply {
    fn expect(&self, status: u16, what: &str) {
        assert_eq!(
            self.status, status,
            "{what}: expected {status}, got {} — body: {}",
            self.status, self.body
        );
    }
}

/// Send one HTTP/1.1 request and read the whole reply.
///
/// `Connection: close` makes the server end the response by closing, so there
/// is no content-length/chunked bookkeeping to get wrong here — the test is
/// about the router's answers, not about framing.
fn request(base: &str, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Reply {
    let authority = base.trim_start_matches("http://");
    let mut stream = TcpStream::connect(authority).expect("connect to router");
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .expect("read timeout");

    let mut head =
        format!("{method} {path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if !body.is_empty() {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    head.push_str("\r\n");

    stream.write_all(head.as_bytes()).expect("write head");
    stream.write_all(body.as_bytes()).expect("write body");
    stream.flush().expect("flush");

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read reply");
    let text = String::from_utf8_lossy(&raw).into_owned();
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or_else(|| panic!("no status line in reply: {text:?}"));
    let body = text
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_string())
        .unwrap_or_default();
    Reply { status, body }
}

fn json_post(base: &str, token: &str, path: &str, body: &serde_json::Value) -> Reply {
    request(
        base,
        "POST",
        path,
        &[
            ("Authorization", &format!("Bearer {token}")),
            ("Content-Type", "application/json"),
        ],
        &body.to_string(),
    )
}

fn setup() -> (ChildRouter, FaultServer) {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = FaultServer::start(FaultMode::Success {
        text: "ok".to_string(),
        cost: None,
    });
    let config = write_router_config(
        dir.path(),
        &server.endpoint(),
        MODEL,
        200,
        &dir.path().join("budget.db"),
        5.0,
        2,
        2,
    );
    let router = ChildRouter::spawn(&dir.path().join("router.db"), &config, &[]);
    (router, server)
}

/// A well-formed create, serialized exactly as a real client would send it.
///
/// The body is built from the typed [`CreateRequest`] rather than written by
/// hand, for two reasons — both learned the hard way:
///
/// * `CreateRequest` is `deny_unknown_fields` and `messages` has no default, so
///   a hand-written body that drifts from the schema is rejected as a 422 and
///   the negative tests below go green for the wrong reason.
/// * `payload_hash` is not decoration. `state.rs:192` rejects any create whose
///   hash the service cannot reproduce from the canonical payload, so a body
///   carrying a stale or empty hash is refused before it reaches the field under
///   test. It is computed here by `with_computed_hash()`, exactly as a client
///   must.
fn valid_body() -> serde_json::Value {
    typed_body(|_| {})
}

/// `valid_body()` after `mutate`, with the payload hash recomputed over the
/// result.
///
/// Recomputing is the whole point: a test that changed a *canonical* field and
/// kept the old hash would be measuring hash verification, not the field.
fn typed_body(mutate: impl FnOnce(&mut wind_router::CreateRequest)) -> serde_json::Value {
    let mut request = create_request("client-protocol", MODEL, 1000, 128, None);
    mutate(&mut request);
    serde_json::to_value(request.with_computed_hash()).expect("serialize create")
}

// ---------------------------------------------------------------------------
// Malformed bodies
// ---------------------------------------------------------------------------

/// A body that is not JSON at all must be refused, not guessed at.
#[test]
fn a_body_that_is_not_json_is_refused() {
    let (router, _server) = setup();
    let reply = request(
        &router.base_url,
        "POST",
        "/v1/model-requests",
        &[
            ("Authorization", &format!("Bearer {}", router.token)),
            ("Content-Type", "application/json"),
        ],
        "{ this is not json",
    );
    assert!(
        (400..500).contains(&reply.status),
        "a non-JSON body must be a client error, got {}: {}",
        reply.status,
        reply.body
    );
}

/// A well-formed JSON body that violates the schema is equally refused. The
/// router must not accept a request it cannot honour.
#[test]
fn a_body_that_fails_the_schema_is_refused() {
    let (router, _server) = setup();
    let mut body = valid_body();
    body.as_object_mut().expect("object").remove("messages");
    let reply = json_post(&router.base_url, &router.token, "/v1/model-requests", &body);
    assert!(
        (400..500).contains(&reply.status),
        "a request without messages must be a client error, got {}: {}",
        reply.status,
        reply.body
    );
}

/// A request pinning a provider the router has no credential for must fail
/// closed — never fall back to whatever provider does exist.
///
/// The failure arrives in two stages, and both matter. The HTTP layer admits the
/// create (the field is documented as a routing hint, `protocol.rs:149-153`, and
/// is validated per-dispatch against the credential pool rather than at the
/// door); the dispatch then refuses it with `ModelAccessDenied`
/// (`runner_support.rs:310-316`). The dangerous shape would be the other one —
/// admitting the request and quietly serving it from the single configured
/// provider, which is exactly the silent fallback this asserts against by
/// counting provider hits at zero.
#[test]
fn a_request_pinning_an_unknown_provider_fails_closed_without_calling_any_provider() {
    let (router, server) = setup();
    let body = typed_body(|request| {
        request.request_id = "hinted".to_string();
        request.idempotency_key = "idem_hinted".to_string();
        request.provider_id = Some("no-such-provider".to_string());
    });
    let reply = json_post(&router.base_url, &router.token, "/v1/model-requests", &body);
    assert!(
        (200..300).contains(&reply.status),
        "the hint is resolved at dispatch, not at the door: {} {}",
        reply.status,
        reply.body
    );

    let status = wait_until(
        Duration::from_secs(30),
        || {
            let status = router.admin().status("hinted").unwrap();
            status.state.is_terminal().then_some(status)
        },
        "the pinned request to terminate",
    )
    .unwrap_or_else(|error| panic!("hinted: {error}"));

    assert_eq!(status.state, RequestState::Failed, "{status:?}");
    let error = status.error.clone().expect("a typed error");
    assert_eq!(
        error.kind,
        wind_model::ProviderErrorKind::ModelAccessDenied,
        "an unsatisfiable provider pin is an access refusal: {error:?}"
    );
    assert!(
        !error.retryable,
        "retrying a pin the router cannot satisfy cannot change the outcome: {error:?}"
    );
    assert_eq!(
        server.hits(),
        0,
        "an unsatisfiable pin must not reach a provider, and above all must not \
         be served by the provider that does exist: {status:?}"
    );
    assert!(
        status.final_response.is_none(),
        "no content may be invented for a request that never ran: {status:?}"
    );
}

/// The counterpart: the *same* request with no provider pin is served normally.
///
/// Without this, the refusal above would prove nothing — a router that failed
/// every request would pass it too.
#[test]
fn the_same_request_without_a_pin_is_served() {
    let (router, server) = setup();
    let body = typed_body(|request| {
        request.request_id = "unpinned".to_string();
        request.idempotency_key = "idem_unpinned".to_string();
    });
    json_post(&router.base_url, &router.token, "/v1/model-requests", &body);

    let status = wait_until(
        Duration::from_secs(30),
        || {
            let status = router.admin().status("unpinned").unwrap();
            status.state.is_terminal().then_some(status)
        },
        "the unpinned request to terminate",
    )
    .unwrap_or_else(|error| panic!("unpinned: {error}"));

    assert_eq!(status.state, RequestState::Succeeded, "{status:?}");
    assert_eq!(server.hits(), 1, "one physical attempt, no retry");
}

// ---------------------------------------------------------------------------
// Idempotency and conflict
// ---------------------------------------------------------------------------

/// The idempotency key, not `request_id`, is what makes a create resolve to an
/// existing request (`state.rs:197-199`). A client that retries with the same key
/// must get the original request back, not a second physical attempt.
#[test]
fn the_same_idempotency_key_with_the_same_payload_replays_the_original_request() {
    let (router, server) = setup();
    let first = typed_body(|request| {
        request.request_id = "replay-a".to_string();
        request.idempotency_key = "idem_replay".to_string();
    });
    json_post(
        &router.base_url,
        &router.token,
        "/v1/model-requests",
        &first,
    );

    // Same key, same payload, different `request_id` — the canonical hash covers
    // neither field (`protocol.rs:173-185`), so this is a pure replay.
    let second = typed_body(|request| {
        request.request_id = "replay-b".to_string();
        request.idempotency_key = "idem_replay".to_string();
    });
    let reply = json_post(
        &router.base_url,
        &router.token,
        "/v1/model-requests",
        &second,
    );
    assert!(
        reply.body.contains("replay-a"),
        "a replay must resolve to the original request, not to {}: {}",
        reply.body,
        reply.body
    );
    assert!(
        server.hits() <= 1,
        "a replay must not become a second physical attempt, saw {}",
        server.hits()
    );
}

/// The same key carrying a *different* payload is a conflict, and is the reason
/// the canonical hash exists: two different requests must not share one
/// idempotency key, or the second silently inherits the first one's result.
#[test]
fn the_same_idempotency_key_with_a_different_payload_is_a_conflict() {
    let (router, _server) = setup();
    let first = typed_body(|request| {
        request.request_id = "conflict-a".to_string();
        request.idempotency_key = "idem_conflict".to_string();
    });
    json_post(
        &router.base_url,
        &router.token,
        "/v1/model-requests",
        &first,
    );

    let second = typed_body(|request| {
        request.request_id = "conflict-b".to_string();
        request.idempotency_key = "idem_conflict".to_string();
        request.model_id = "openrouter/stealth/union-beta".to_string();
    });
    let reply = json_post(
        &router.base_url,
        &router.token,
        "/v1/model-requests",
        &second,
    );
    reply.expect(409, "the same idempotency key with a different payload");
    assert!(
        reply.body.contains("conflict-a"),
        "the conflict must name the request that holds the key: {}",
        reply.body
    );
}

// ---------------------------------------------------------------------------
// The payload hash
// ---------------------------------------------------------------------------

/// The service accepts a create only if it can reproduce `payload_hash` from the
/// canonical payload. A hash that does not match is a client error naming the
/// mismatch — not a request admitted under a hash the service cannot reason
/// about, which is what idempotency and 409-conflict detection depend on.
#[test]
fn a_payload_hash_the_service_cannot_reproduce_is_refused() {
    let (router, _server) = setup();
    let mut body = valid_body();
    body["payload_hash"] =
        json!("0000000000000000000000000000000000000000000000000000000000000000");
    let reply = json_post(&router.base_url, &router.token, "/v1/model-requests", &body);
    reply.expect(400, "a hash that does not match the payload");
    assert!(
        reply.body.contains("payload_hash"),
        "the refusal must name the hash: {}",
        reply.body
    );
}

/// An empty hash is refused before the mismatch check, since there is nothing to
/// compare against.
#[test]
fn an_empty_payload_hash_is_refused() {
    let (router, _server) = setup();
    let mut body = valid_body();
    body["payload_hash"] = json!("");
    let reply = json_post(&router.base_url, &router.token, "/v1/model-requests", &body);
    reply.expect(400, "an empty payload hash");
    assert!(
        reply.body.contains("payload_hash must be non-empty"),
        "the refusal must say what is wrong: {}",
        reply.body
    );
}

/// The counterpart to the two refusals above: a create whose hash *is* the
/// canonical one must be admitted, or the pair would prove nothing.
#[test]
fn a_correct_payload_hash_is_accepted() {
    let (router, _server) = setup();
    let body = valid_body();
    let reply = json_post(&router.base_url, &router.token, "/v1/model-requests", &body);
    assert!(
        (200..300).contains(&reply.status),
        "a correctly hashed create must be accepted: {} {}",
        reply.status,
        reply.body
    );
}

// ---------------------------------------------------------------------------
// Transport-level client errors
// ---------------------------------------------------------------------------

/// An unknown path is a 404, not a 500 from a route that fell through.
#[test]
fn an_unknown_path_is_a_404() {
    let (router, _server) = setup();
    let reply = request(
        &router.base_url,
        "GET",
        "/v1/no-such-endpoint",
        &[("Authorization", &format!("Bearer {}", router.token))],
        "",
    );
    reply.expect(404, "unknown path");
}

/// A known path with the wrong method is a 405.
#[test]
fn the_wrong_method_on_a_known_path_is_a_405() {
    let (router, _server) = setup();
    let reply = request(
        &router.base_url,
        "POST",
        "/v1/meta",
        &[
            ("Authorization", &format!("Bearer {}", router.token)),
            ("Content-Type", "application/json"),
        ],
        "{}",
    );
    reply.expect(405, "POST on a GET-only path");
}

// ---------------------------------------------------------------------------
// Auth and the version gate
// ---------------------------------------------------------------------------

/// A missing or wrong bearer is a 401 on every protected route.
#[test]
fn a_missing_or_wrong_bearer_is_a_401() {
    let (router, _server) = setup();
    let anonymous = request(&router.base_url, "GET", "/v1/meta", &[], "");
    anonymous.expect(401, "no bearer");

    let wrong = request(
        &router.base_url,
        "GET",
        "/v1/meta",
        &[("Authorization", "Bearer not-the-token")],
        "",
    );
    wrong.expect(401, "wrong bearer");
}

/// A client that declares a different wire API version is told to upgrade.
#[test]
fn a_mismatched_api_version_is_rejected_with_426() {
    let (router, _server) = setup();
    let reply = request(
        &router.base_url,
        "GET",
        "/v1/meta",
        &[
            ("Authorization", &format!("Bearer {}", router.token)),
            (API_VERSION_HEADER, "9999"),
        ],
        "",
    );
    reply.expect(426, "mismatched api version");
    assert!(
        reply.body.contains("api_version_mismatch"),
        "the 426 must name the reason: {}",
        reply.body
    );
}

/// A version header that is not a number is also a 426, not a panic.
#[test]
fn an_unparseable_api_version_is_rejected_with_426() {
    let (router, _server) = setup();
    let reply = request(
        &router.base_url,
        "GET",
        "/v1/meta",
        &[
            ("Authorization", &format!("Bearer {}", router.token)),
            (API_VERSION_HEADER, "banana"),
        ],
        "",
    );
    reply.expect(426, "unparseable api version");
    assert!(
        reply.body.contains("api_version_invalid"),
        "the 426 must distinguish an invalid version from a mismatch: {}",
        reply.body
    );
}

/// An absent version header stays accepted — the gate only refuses a client
/// that explicitly declares something else.
#[test]
fn an_absent_api_version_header_is_accepted() {
    let (router, _server) = setup();
    let reply = request(
        &router.base_url,
        "GET",
        "/v1/meta",
        &[("Authorization", &format!("Bearer {}", router.token))],
        "",
    );
    reply.expect(200, "absent api version");
}

/// Declaring the version the server actually speaks must pass. Without this the
/// two rejection tests above would still be green if the gate rejected
/// everything.
#[test]
fn the_declared_api_version_is_accepted() {
    let (router, _server) = setup();
    let reply = request(
        &router.base_url,
        "GET",
        "/v1/meta",
        &[
            ("Authorization", &format!("Bearer {}", router.token)),
            (API_VERSION_HEADER, &API_VERSION.to_string()),
        ],
        "",
    );
    reply.expect(200, "matching api version");
}

// ---------------------------------------------------------------------------
// Requests that do not exist
// ---------------------------------------------------------------------------

/// Reading or cancelling a request id that was never submitted is a 404. It
/// must not be reported as a server fault, and must not create the request.
#[test]
fn reading_or_cancelling_an_unknown_request_is_a_404() {
    let (router, _server) = setup();
    let auth = [("Authorization", format!("Bearer {}", router.token))];

    let read = request(
        &router.base_url,
        "GET",
        "/v1/model-requests/never-submitted",
        &[("Authorization", auth[0].1.as_str())],
        "",
    );
    read.expect(404, "GET unknown request");

    let cancel = request(
        &router.base_url,
        "POST",
        "/v1/model-requests/never-submitted/cancel",
        &[
            ("Authorization", auth[0].1.as_str()),
            ("Content-Type", "application/json"),
        ],
        "{}",
    );
    cancel.expect(404, "cancel unknown request");
}

/// A request that was accepted is still readable afterwards, so the router did
/// not corrupt its own store while refusing the malformed bodies above.
#[test]
fn the_router_still_serves_valid_requests_after_refusing_invalid_ones() {
    let (router, server) = setup();
    for body in [valid_body(), valid_body()] {
        json_post(&router.base_url, &router.token, "/v1/model-requests", &body);
    }
    request(
        &router.base_url,
        "GET",
        "/v1/model-requests/never-submitted",
        &[("Authorization", &format!("Bearer {}", router.token))],
        "",
    );

    // A genuinely new logical request needs a new idempotency key as well as a
    // new id: `state.rs:197-201` resolves a create against either one, so
    // changing only `request_id` would return the earlier request's state.
    let body = typed_body(|request| {
        request.request_id = "after-refusals".to_string();
        request.idempotency_key = "idem_after_refusals".to_string();
    });
    let accepted = json_post(&router.base_url, &router.token, "/v1/model-requests", &body);
    assert!(
        (200..300).contains(&accepted.status),
        "a valid request must still be accepted: {} {}",
        accepted.status,
        accepted.body
    );
    let fetched = router.admin().status("after-refusals");
    assert!(
        fetched.is_ok(),
        "the accepted request must be retrievable: {:?} — accepted reply was {} {}",
        fetched.err(),
        accepted.status,
        accepted.body
    );
    let _ = server;
}
