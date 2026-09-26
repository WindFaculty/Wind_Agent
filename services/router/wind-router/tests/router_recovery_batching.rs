//! Phase 4 H6 — the startup recovery sweep must visit *every* resumable
//! request, not only the first page of it, and must visit it once.
//!
//! `RequestRegistry::recover()` walks `Running | WaitingRetry | Queued`. Once the
//! walk is paged (so peak memory is O(batch) instead of O(all rows, each
//! carrying `payload_json` + `final_response_json`), the risk moves from "too
//! much memory" to "rows silently dropped past a page boundary". These tests
//! pin the other half of the contract, which holds whether or not the walk is
//! batched: no request past the first page is skipped, every state-specific
//! branch still fires for it, and the `Running` pass requeueing a row does not
//! make the `Queued` pass list it a second time.

#![allow(clippy::result_large_err)]

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Duration;

use wind_kernel::{SessionId, TurnId};
use wind_model::domain::{
    ChatMessage, ChatRole, ContentBlock, GenerationOptions, ProviderError, ProviderErrorKind,
    RequestTimeouts, Timestamp,
};
use wind_router::state::RECOVERY_PAGE;
use wind_router::{CreateRequest, RequestBudget, RequestRegistry, RequestState, ATTEMPT_UNKNOWN};

/// Resumable requests seeded per state. Must stay well above any sane recovery
/// batch size so a paged sweep is forced to loop several times.
const PER_STATE: usize = 24;

fn create_request(request_id: &str, time_budget_ms: Option<u64>) -> CreateRequest {
    CreateRequest {
        request_id: request_id.to_string(),
        session_id: SessionId::new("ses_batching").unwrap(),
        turn_id: TurnId::new("trn_batching").unwrap(),
        idempotency_key: format!("idem-{request_id}"),
        payload_hash: String::new(),
        model_id: "scripted/main".to_string(),
        provider_id: Some("scripted".to_string()),
        messages: vec![ChatMessage {
            role: ChatRole::User,
            blocks: vec![ContentBlock::Text {
                text: "hello".to_string(),
            }],
        }],
        tools: Vec::new(),
        settings: GenerationOptions::default(),
        provider_options: None,
        timeouts: RequestTimeouts::default(),
        budget: RequestBudget {
            time_budget_ms,
            ..RequestBudget::default()
        },
        routing_profile: None,
        correlation_id: "corr_batching".to_string(),
    }
    .with_computed_hash()
}

fn quota_error() -> ProviderError {
    ProviderError::new(ProviderErrorKind::RateLimit, "no credential available")
}

fn state_of(registry: &RequestRegistry, request_id: &str) -> RequestState {
    registry
        .status(request_id)
        .unwrap_or_else(|error| panic!("status {request_id}: {error}"))
        .unwrap_or_else(|| panic!("request {request_id} disappeared"))
        .state
}

/// Crash a store holding `PER_STATE` requests in each resumable state, then
/// recover it in a fresh registry (the real restart path).
fn crash_with_seeded_states(db: &PathBuf, time_budget_ms: Option<u64>) {
    let registry = RequestRegistry::open(db).unwrap();
    let generation = registry.generation();
    let cooldown = Timestamp::now_utc().plus_seconds(600).unwrap();
    for index in 0..PER_STATE {
        for state in ["queued", "waiting", "running"] {
            let request_id = format!("mreq_batch_{state}_{index:03}");
            registry
                .submit(&create_request(&request_id, time_budget_ms))
                .unwrap();
            match state {
                "waiting" => assert!(registry
                    .wait_for_quota(&request_id, generation, cooldown, &quota_error())
                    .unwrap()),
                "running" => assert!(registry.begin_run(&request_id).unwrap().is_some()),
                _ => {}
            }
        }
    }
}

#[test]
fn recover_sweeps_every_resumable_request_beyond_the_first_page() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    crash_with_seeded_states(&db, None);

    let fresh = RequestRegistry::open(&db).unwrap();
    fresh.recover().unwrap();

    let entries = fresh.take_resumable();
    let mut resumable_ids = BTreeSet::new();
    for entry in &entries {
        resumable_ids.insert(entry.request_id.clone());
    }
    let mut expected = BTreeSet::new();
    for index in 0..PER_STATE {
        for state in ["queued", "waiting", "running"] {
            let request_id = format!("mreq_batch_{state}_{index:03}");
            // `Running` is requeued; `WaitingRetry` keeps its cooldown; `Queued`
            // stays queued. All three must hold past the first page.
            let expected_state = match state {
                "running" => RequestState::Queued,
                "waiting" => RequestState::WaitingRetry,
                _ => RequestState::Queued,
            };
            assert_eq!(
                state_of(&fresh, &request_id),
                expected_state,
                "recovery left {request_id} ({state}) in the wrong state"
            );
            expected.insert(request_id);
        }
    }
    assert_eq!(
        resumable_ids, expected,
        "recovery must mark every resumable request for resumption, not just \
         the first page of the store"
    );
    assert_eq!(expected.len(), PER_STATE * 3);
    // The raw length, not just the deduped set: the `Running` pass requeues its
    // rows into `Queued`, and the `Queued` pass then reads them again, so a
    // sweep that does not deduplicate lists 72 requests as 96 entries — twice
    // the spawned runners in `RouterService::resume()` (the second loses the
    // atomic `Queued -> Running`) and any count taken over the list.
    assert_eq!(
        entries.len(),
        PER_STATE * 3,
        "one entry per resumable request, got {} entries for {} requests \
         ({} duplicated by the requeued `Running` rows)",
        entries.len(),
        expected.len(),
        entries.len() - expected.len(),
    );
}

#[test]
fn recover_marks_every_running_attempt_unknown_beyond_the_first_page() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    crash_with_seeded_states(&db, None);

    let fresh = RequestRegistry::open(&db).unwrap();
    fresh.recover().unwrap();

    // The `Running` sweep is the only pass that touches attempt rows, and it
    // must reach every one of them.
    let store = fresh.store().clone();
    for index in 0..PER_STATE {
        let request_id = format!("mreq_batch_running_{index:03}");
        let attempts = store.attempts_for(&request_id).unwrap();
        assert_eq!(attempts.len(), 1, "{request_id} lost its attempt row");
        assert_eq!(
            attempts[0].outcome, ATTEMPT_UNKNOWN,
            "an interrupted attempt past the first page must be UnknownOutcome"
        );
    }
}

#[test]
fn recover_expires_past_deadline_requests_beyond_the_first_page() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    // 20ms budget, so every seeded request is past its deadline by recovery.
    crash_with_seeded_states(&db, Some(20));
    std::thread::sleep(Duration::from_millis(80));

    let fresh = RequestRegistry::open(&db).unwrap();
    fresh.recover().unwrap();

    for index in 0..PER_STATE {
        for state in ["queued", "waiting", "running"] {
            let request_id = format!("mreq_batch_{state}_{index:03}");
            assert_eq!(
                state_of(&fresh, &request_id),
                RequestState::Expired,
                "a past-deadline {state} request past the first page must expire"
            );
        }
    }
    assert!(
        fresh.take_resumable().is_empty(),
        "an expired request is never resumable"
    );
}

/// One state holding more requests than [`RECOVERY_PAGE`], so the sweep has to
/// loop. Every row must still be requeued, and still be listed exactly once.
///
/// `Running` is the state worth crossing a boundary on: each row leaves the
/// state *while the pass is paging over it*, and reappears in the `Queued` pass
/// that runs after. So this also pins the keyset property — a cursor on
/// `request_id` cannot re-read a row it already passed, however many rows the
/// pass removes behind it — and the dedup across both passes' page boundaries.
///
/// What it does **not** prove: that the page size is honoured. `with_store`
/// takes a concrete `Arc<RequestStore>`, not a trait, so the store cannot be
/// wrapped to count the queries the sweep issues; proving the limit would mean
/// introducing a store trait (out of scope for H6). The statement that is being
/// paged is pinned instead, in `p04_store_scaling.rs`:
/// `the_paged_state_walk_is_served_by_the_composite_index` asserts the plan the
/// limit comes from, and `the_state_page_walk_visits_every_row_once` drives
/// `list_by_state_page` with a small explicit limit.
#[test]
fn recover_pages_a_state_larger_than_one_page() {
    const EXTRA: usize = 9;
    let total = RECOVERY_PAGE + EXTRA;

    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let crashed = RequestRegistry::open(&db).unwrap();
    for index in 0..total {
        let request_id = format!("mreq_page_{index:04}");
        crashed.submit(&create_request(&request_id, None)).unwrap();
        assert!(
            crashed.begin_run(&request_id).unwrap().is_some(),
            "{request_id} must be Running before the crash"
        );
    }

    let fresh = RequestRegistry::open(&db).unwrap();
    fresh.recover().unwrap();

    let entries = fresh.take_resumable();
    assert_eq!(
        entries.len(),
        total,
        "every request past the first page must be listed once, and a requeued \
         `Running` row must not be listed again by the `Queued` pass"
    );
    let ids: BTreeSet<String> = entries.into_iter().map(|entry| entry.request_id).collect();
    assert_eq!(ids.len(), total, "the raw list is already deduped");
    for index in 0..total {
        let request_id = format!("mreq_page_{index:04}");
        assert!(ids.contains(&request_id), "{request_id} was never swept");
        assert_eq!(
            state_of(&fresh, &request_id),
            RequestState::Queued,
            "{request_id} was not requeued"
        );
    }
}
