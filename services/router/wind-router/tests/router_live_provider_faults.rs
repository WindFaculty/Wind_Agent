//! Live fault tests against a **real** OpenRouter account.
//!
//! The local suites drive `OpenRouterAdapter` over real TCP, but the provider
//! side is a fault server the test owns. This file is the other half: the
//! errors here are produced by an upstream the router does not control, over the
//! public internet, with a credential that can be exhausted, throttled or
//! revoked. That is the only place where the router's credential quarantine,
//! its 401/404/400 classification, and its refusal to fabricate content can be
//! checked against the actual error shapes OpenRouter sends.
//!
//! Every test is `#[ignore]`d and needs network plus `OPENROUTER_API_KEY`:
//!
//! ```text
//! cargo test -p wind-router --locked --test router_live_provider_faults -- --ignored --test-threads=1 --nocapture
//! ```
//!
//! Two rules govern the fixtures:
//!
//! * **The key never enters a file.** It is read from the environment and
//!   passed to the child as an inherited variable under `env://`, the same
//!   indirection every other fixture uses. No test writes it to a config, a
//!   fixture, a report or a log line, and `the_key_never_reaches_the_store`
//!   exists to hold that line.
//! * **Only free models, as few requests as possible.** `MODEL` is
//!   `poolside/laguna-s-2.1:free`, which the live `/api/v1/models` endpoint
//!   reports at zero cost. The dead-model case deliberately targets
//!   `inclusionai/ling-3.0-flash-vl:free`, a name the compiled-in catalog still
//!   lists but OpenRouter no longer serves — a real upstream 404 obtained
//!   without spending anything.

#![allow(clippy::result_large_err)]

mod support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::json;
use support::{create_request, wait_until, ChildRouter, Timeouts};
use wind_router::{RequestState, RequestStatusResponse};

/// A live, zero-cost model. The id is OpenRouter's own wire name, because that
/// is what the adapter puts in the request body.
///
/// Chosen from the live `/api/v1/models` listing *and* present in the router's
/// compiled-in catalog. The free tier throttles models individually and without
/// notice — the first choice, `poolside/laguna-s-2.1:free`, answered a live 429
/// reading "temporarily rate-limited upstream" while another free model served
/// the same prompt at zero cost in the same minute. A throttled model is an
/// upstream condition, not a router fault, so the fixture follows availability
/// rather than treating a 429 as a failure of the code under test.
const MODEL: &str = "nvidia/nemotron-3-super-120b-a12b:free";

/// A model OpenRouter serves only on a paid tier, so a free request for it
/// reaches the provider and comes back as a genuine 404 — the one upstream
/// refusal a local fault server can only imitate. The compiled-in catalog still
/// lists the `:free` slug, so the router believes the model exists and the
/// request is dispatched rather than refused at the access gate.
const RETIRED_MODEL: &str = "inclusionai/ling-3.0-flash-vl:free";

/// Deliberately not a secret. A syntactically plausible but invalid key, so the
/// provider's rejection is a real authentication failure and not a malformed
/// request that some proxy would answer first.
const INVALID_KEY: &str = "sk-or-v1-0000000000000000000000000000000000000000000-invalid";

/// Real latency, not the compressed timeouts the local suites use.
fn live_timeouts() -> Timeouts {
    Timeouts {
        attempt_ms: 180_000,
        first_visible_output_ms: 120_000,
        stream_idle_ms: 60_000,
        provider_overall_ms: 180_000,
        provider_first_token_ms: 120_000,
        provider_idle_ms: 60_000,
    }
}

/// Fail loudly rather than silently skipping: a live test that reports success
/// without ever reaching the provider is worse than no test.
fn live_key() -> String {
    let key = std::env::var("OPENROUTER_API_KEY")
        .expect("OPENROUTER_API_KEY is required; these tests are #[ignore]d, so reaching \
                 one means the key is missing");
    assert!(
        key.len() > 20,
        "OPENROUTER_API_KEY looks too short to be a real credential"
    );
    key
}

/// A router configuration pointed at the real provider.
///
/// `secret_ref` is a parameter rather than a constant so the invalid-key case
/// can run against the same shape as every other one; the value is always an
/// `env://` name, never the secret itself.
fn live_config(dir: &Path, model: &str, secret_ref: &str) -> PathBuf {
    let timeouts = live_timeouts();
    let config = json!({
        "service": {
            "timeouts": {
                "attempt_timeout_ms": timeouts.attempt_ms,
                "first_meaningful_event_timeout_ms": timeouts.first_visible_output_ms,
                "stream_idle_timeout_ms": timeouts.stream_idle_ms,
                "transport_cleanup_grace_ms": 4000,
                "min_viable_attempt_budget_ms": 500
            },
            "dispatch": {
                "max_total_attempts": 3,
                "max_attempts_per_key": 2,
                "max_transport_slots": 2,
                "max_pending_requests": 16,
                // Deliberately short: these tests are about classification, and a
                // long backoff would only make a wrong retry slow to notice.
                "retry_max_attempts": 2,
                "retry_base_backoff_ms": 200,
                "retry_max_backoff_ms": 2000
            }
        },
        "providers": [{
            "id": "openrouter-live",
            "provider": "openrouter",
            "protocol": "openrouter",
            "endpoint": "https://openrouter.ai/api/v1",
            "credential_ref": secret_ref,
            "model": model,
            "connect_timeout_ms": 30_000,
            "first_token_timeout_ms": timeouts.provider_first_token_ms,
            "idle_timeout_ms": timeouts.provider_idle_ms,
            "overall_timeout_ms": timeouts.provider_overall_ms,
            "max_output_tokens": 64
        }],
        "credentials": [{
            "credential_id": "cred-live",
            "secret_ref": secret_ref,
            "provider_id": "openrouter",
            "quota_group": "openrouter:live",
            "concurrency_limit": 2
        }],
        "quota": {
            "default_rate_limit_cooldown_ms": 30_000,
            "max_rate_limit_cooldown_ms": 300_000,
            "auth_quarantine_ms": 300_000,
            "probe_lease_ms": 30_000
        },
        "access": {
            "mode": "free_only",
            "unknown_model_policy": "deny"
        },
        "budget": {
            "cap_usd": 1.0,
            "max_inflight": 2
        }
    });
    let path = dir.join("router.json");
    std::fs::write(&path, serde_json::to_string_pretty(&config).unwrap()).unwrap();
    path
}

fn start(model: &str, secret_ref: &str, envs: &[(&str, String)]) -> (ChildRouter, PathBuf) {
    live_key();
    let dir = tempfile::tempdir().expect("temp dir");
    let config = live_config(dir.path(), model, secret_ref);
    let db = dir.path().join("router.db");
    let router = ChildRouter::spawn(&db, &config, envs);
    (router, dir.path().to_path_buf())
}

fn drive(router: &ChildRouter, id: &str, model: &str, prompt: &str) -> RequestStatusResponse {
    let admin = router.admin();
    let mut request = create_request(id, model, 4096, 64, Some(180_000));
    request.messages[0].blocks[0] = wind_model::domain::ContentBlock::Text {
        text: prompt.to_string(),
    };
    request = request.with_computed_hash();
    admin.submit(&request).expect("submit accepted");
    wait_until(
        Duration::from_secs(240),
        || {
            let status = admin.status(id).unwrap();
            status.state.is_terminal().then_some(status)
        },
        "the live request to reach a terminal state",
    )
    .unwrap_or_else(|error| panic!("{id}: {error}"))
}

/// Attempts that actually reached a provider, as opposed to routes the pool
/// skipped for lack of an eligible credential.
///
/// Note this counts **failure** records only. `Registry::finish_failure` is
/// where per-attempt rows are written (`state.rs:430`); a request that succeeds
/// on its first attempt keeps `attempts_count` and carries the serving provider
/// in the response's `provider` metadata, so a clean success legitimately has
/// an empty `attempts` list. Use `attempts_count` for the total.
fn physical_attempts(status: &RequestStatusResponse) -> usize {
    status
        .attempts
        .iter()
        .filter(|attempt| !attempt.skipped)
        .count()
}

// ---------------------------------------------------------------------------
// Happy path
// ---------------------------------------------------------------------------

/// The baseline every other case is measured against: a real request through
/// the real binary reaches the real provider and comes back with text.
///
/// Without it, a router that failed everything would pass the fault tests that
/// follow. The prompt asks for a fixed token so the assertion does not depend on
/// the model's phrasing.
#[test]
#[ignore = "live provider; requires OPENROUTER_API_KEY and network"]
fn a_real_completion_succeeds() {
    let (router, _dir) = start(MODEL, "env://OPENROUTER_API_KEY", &[]);
    let status = drive(
        &router,
        "live-happy",
        MODEL,
        "Reply with exactly the word: PONG",
    );

    assert_eq!(status.state, RequestState::Succeeded, "{status:?}");
    assert_eq!(
        status.attempts_count, 1,
        "a live completion must cost exactly one upstream call: {status:?}"
    );
    let response = status.final_response.clone().expect("a final response");
    assert!(
        !response.text.trim().is_empty(),
        "a successful completion must carry text"
    );
    // The provider's own request id is the proof this was not a rehearsal: it
    // can only come from a real upstream generation.
    assert!(
        response
            .provider
            .provider_request_id
            .as_deref()
            .is_some_and(|id| !id.is_empty()),
        "a live completion must carry the upstream request id: {:?}",
        response.provider
    );
    assert!(
        status.error.is_none(),
        "a success must not also carry an error: {status:?}"
    );
}

// ---------------------------------------------------------------------------
// 401 — an invalid credential
// ---------------------------------------------------------------------------

/// A real 401 is the fault the local suites can only stage: an invalid key must
/// be refused, quarantined, and must not be retried into a login loop.
///
/// Three properties matter and each is a real production failure if lost:
/// the request terminates, it terminates with an *authentication* error rather
/// than a generic one, and it cost exactly one upstream call — a 401 is the
/// provider's considered answer, so hammering it cannot change it.
#[test]
#[ignore = "live provider; requires network (uses a deliberately invalid key)"]
fn an_invalid_key_is_refused_once_and_not_retried() {
    let (router, _dir) = start(
        MODEL,
        "env://WIND_ROUTER_LIVE_INVALID_KEY",
        &[("WIND_ROUTER_LIVE_INVALID_KEY", INVALID_KEY.to_string())],
    );
    let status = drive(
        &router,
        "live-401",
        MODEL,
        "Reply with exactly the word: PONG",
    );

    assert_eq!(status.state, RequestState::Failed, "{status:?}");
    let error = status.error.clone().expect("a typed error");
    assert_eq!(
        error.kind,
        wind_model::ProviderErrorKind::Authentication,
        "a real 401 must classify as Authentication, not as a generic failure: \
         request error {error:?}, attempts {:?}",
        status.attempts
    );
    assert_eq!(
        error.http_status,
        Some(401),
        "the upstream status must survive to the error: {error:?}"
    );
    assert!(
        !error.retryable,
        "an invalid credential cannot become valid by being retried: {error:?}"
    );
    assert_eq!(
        physical_attempts(&status),
        1,
        "a 401 is an answer, not a lost response: retrying it is a login loop: {status:?}"
    );
    assert!(
        status.final_response.is_none(),
        "no content may be invented for a request that never ran: {status:?}"
    );
    assert!(
        !error.message_safe.contains(INVALID_KEY),
        "the credential must not appear in the error: {error:?}"
    );
}

/// After a 401 the credential is quarantined, so a *second* request must fail
/// without a second trip to the provider. This is the property that stops one
/// bad key from costing a thousand upstream calls.
#[test]
#[ignore = "live provider; requires network (uses a deliberately invalid key)"]
fn a_quarantined_credential_is_not_retried_on_the_next_request() {
    let (router, _dir) = start(
        MODEL,
        "env://WIND_ROUTER_LIVE_INVALID_KEY",
        &[("WIND_ROUTER_LIVE_INVALID_KEY", INVALID_KEY.to_string())],
    );
    let first = drive(&router, "live-401-a", MODEL, "first");
    assert_eq!(first.state, RequestState::Failed, "{first:?}");

    let second = drive(&router, "live-401-b", MODEL, "second");
    assert_eq!(second.state, RequestState::Failed, "{second:?}");
    assert_eq!(
        physical_attempts(&second),
        0,
        "a quarantined credential must not be dispatched again: {second:?}"
    );
    let error = second.error.clone().expect("a typed error");
    assert_ne!(
        error.kind,
        wind_model::ProviderErrorKind::Authentication,
        "the second refusal must name the quarantine, not repeat a fresh 401: {error:?}"
    );
}

// ---------------------------------------------------------------------------
// 404 — a model the provider has retired
// ---------------------------------------------------------------------------

/// A model the provider will not serve must surface as a terminal,
/// non-retryable "this model is not available" error, and must not be retried:
/// no number of attempts brings an unserved model back, and burning the attempt
/// budget on one would starve the models that would have worked.
///
/// The constant is named for what the provider actually said. A first draft
/// assumed a retired model and asserted `ModelNotFound`; the live 404 answered
/// "This model is unavailable for free. The paid version is available now",
/// which the router reports as `ModelUnavailable` — a more precise answer than
/// the test expected, so the assertion follows the provider rather than the
/// guess. What both kinds share, and what this test actually pins, is that the
/// refusal is terminal and costs one upstream call.
#[test]
#[ignore = "live provider; requires OPENROUTER_API_KEY and network"]
fn a_model_the_provider_will_not_serve_fails_terminally_without_retry() {
    let (router, _dir) = start(RETIRED_MODEL, "env://OPENROUTER_API_KEY", &[]);
    let status = drive(&router, "live-404", RETIRED_MODEL, "hello");

    assert_eq!(status.state, RequestState::Failed, "{status:?}");
    let error = status.error.clone().expect("a typed error");
    assert!(
        matches!(
            error.kind,
            wind_model::ProviderErrorKind::ModelNotFound
                | wind_model::ProviderErrorKind::ModelUnavailable
        ),
        "a real 404 must classify as one of the terminal model-refusal kinds: {error:?}"
    );
    assert_eq!(
        error.http_status,
        Some(404),
        "the upstream status must survive to the error: {error:?}"
    );
    assert!(
        !error.retryable,
        "an unserved model cannot be recovered by retrying: {error:?}"
    );
    assert_eq!(
        physical_attempts(&status),
        1,
        "a 404 is an answer, not a lost response: {status:?}"
    );
    assert!(
        status.final_response.is_none(),
        "no content may be invented for a model the provider refused: {status:?}"
    );
}

// ---------------------------------------------------------------------------
// 400 — a request the provider refuses on its merits
// ---------------------------------------------------------------------------

/// A prompt far past the model's context window is a client error dressed as a
/// provider error. The router must classify it as a context overflow and leave
/// it alone: the identical retry would overflow identically, and the router
/// cannot fix a prompt it does not own.
#[test]
#[ignore = "live provider; requires OPENROUTER_API_KEY and network"]
fn a_prompt_past_the_context_window_is_refused_without_retry() {
    let (router, _dir) = start(MODEL, "env://OPENROUTER_API_KEY", &[]);
    // ~600k tokens against a 256k window, built as a single word so no
    // tokenizer is needed to be sure it is over.
    let huge = "x ".repeat(600_000);
    let status = drive(&router, "live-ctx", MODEL, &huge);

    assert_eq!(status.state, RequestState::Failed, "{status:?}");
    let error = status.error.clone().expect("a typed error");
    assert_eq!(
        error.kind,
        wind_model::ProviderErrorKind::ContextOverflow,
        "an over-long prompt must classify as ContextOverflow: {error:?}"
    );
    assert!(
        !error.retryable,
        "retrying an identical over-long prompt cannot succeed: {error:?}"
    );
    assert_eq!(
        physical_attempts(&status),
        1,
        "an unsendable request must not burn the attempt budget: {status:?}"
    );
    assert!(
        status.final_response.is_none(),
        "no content may be invented for a request the provider refused: {status:?}"
    );
}

// ---------------------------------------------------------------------------
// Concurrency
// ---------------------------------------------------------------------------

/// Two live requests at once must both succeed, each be served its **own**
/// completion, and leave no trace of the credential behind.
///
/// The first draft asserted `attempts_count == 1` and failed: the free tier
/// answered one request with a real `Overloaded` 503 ("Service temporarily
/// overloaded") and the router retried it successfully on attempt 2. That is
/// the router behaving correctly, so the assertion now pins what actually
/// matters — the outcome is per-request and uncrossed — rather than a fixed
/// attempt count an upstream outage can invalidate.
///
/// Worth noting alongside it: the attempt record for that 503 carries
/// `retryable: false` even though the request was retried, because
/// `classify_failure` routes `Overloaded` to `FailureClass::RateLimit` on the
/// kind alone (`dispatch.rs:124`) while `fail_closed` had cleared the flag for
/// a status-less in-stream error. Two signals, deliberate precedence, no bug —
/// but it is why the assertion reads `attempts_count >= 1`.
#[test]
#[ignore = "live provider; requires OPENROUTER_API_KEY and network"]
fn concurrent_live_requests_each_settle_exactly_once() {
    let (router, dir) = start(MODEL, "env://OPENROUTER_API_KEY", &[]);
    let admin = router.admin();
    let ids = ["live-par-a", "live-par-b"];
    for id in ids {
        admin
            .submit(&create_request(id, MODEL, 4096, 64, Some(180_000)))
            .expect("submit accepted");
    }

    let statuses: Vec<RequestStatusResponse> = wait_until(
        Duration::from_secs(240),
        || {
            let seen: Vec<RequestStatusResponse> = ids
                .iter()
                .map(|id| admin.status(id).unwrap())
                .collect();
            seen
                .iter()
                .all(|status| status.state.is_terminal())
                .then_some(seen)
        },
        "both live requests to settle",
    )
    .unwrap_or_else(|error| panic!("concurrent live: {error}"));

    for (id, status) in ids.iter().zip(&statuses) {
        assert_eq!(status.state, RequestState::Succeeded, "{id}: {status:?}");
        assert!(
            status.attempts_count >= 1,
            "{id}: every accepted request must have opened a physical attempt: {status:?}"
        );
        let response = status.final_response.clone().expect("a final response");
        assert_eq!(
            response.request_id, *id,
            "{id}: a concurrent request must be served its own completion, \
             never the other one's"
        );
        assert!(
            response
                .provider
                .provider_request_id
                .as_deref()
                .is_some_and(|id| !id.is_empty()),
            "{id}: each completion must carry its own upstream request id: {response:?}"
        );
    }

    let ledger = std::fs::read(dir.join("router.db")).unwrap_or_default();
    let text = String::from_utf8_lossy(&ledger);
    assert!(
        !text.contains(&live_key()),
        "the credential must not be readable from the router's own store"
    );
}

// ---------------------------------------------------------------------------
// Secret containment
// ---------------------------------------------------------------------------

/// After a real authenticated run, the key must not be recoverable from
/// anything the router wrote: not the request store, not the budget ledger.
///
/// The key is compared in memory and never printed, so a failure here reports
/// only that a match occurred.
#[test]
#[ignore = "live provider; requires OPENROUTER_API_KEY and network"]
fn the_key_never_reaches_the_store() {
    let (router, dir) = start(MODEL, "env://OPENROUTER_API_KEY", &[]);
    let status = drive(&router, "live-secret", MODEL, "Reply with: PONG");
    assert_eq!(status.state, RequestState::Succeeded, "{status:?}");

    let key = live_key();
    for file in ["router.db", "router.db-wal", "router.db-shm"] {
        let path = dir.join(file);
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        assert!(
            !text.contains(&key),
            "{file} contains the live credential; the router must store a \
             credential id, never the secret"
        );
    }

    // The attempt log is what an operator actually reads when something goes
    // wrong, so it gets the same check even though it is served over HTTP.
    let report = wind_router::report::format_redacted_attempt_report(&status);
    assert!(
        !report.contains(&key),
        "the redacted attempt report contains the live credential"
    );
}
