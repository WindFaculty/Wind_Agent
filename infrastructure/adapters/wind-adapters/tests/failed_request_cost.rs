//! G0.3 — a request that died still has to leave a cost trace.
//!
//! The benchmark report this closes could not tell a 362 s timeout from a free
//! failure, because a failed request wrote no `model_usage` row: the provider
//! had already billed the tokens the stream burned before it died, and the
//! repository threw that number away. `StorageTurnRepository::fail_response`
//! is where the two facts are kept apart:
//!
//! * `partial_usage: Some(..)` — the stream carried usage when it died, so a
//!   row is written and the failure costs what it actually cost.
//! * `partial_usage: None` — the failure carried no usage at all (a connect
//!   error, a cancel). No row, because "no cost" and "no measurement" are
//!   different facts and a zero row would make the second look like the first.
//!
//! These tests pin both halves at the storage boundary, which is as far as a
//! test can reach without spending a real provider call. The end-to-end half
//! of the G0 gate — that a live run actually produces these rows — is still
//! unmeasured; see `docs/bench-remediation-plan.md`.

use std::sync::Arc;

use serde_json::{Map, Value};
use tempfile::TempDir;
use wind_adapters::agent::repository::StorageTurnRepository;
use wind_adapters::messaging::EventStore;
use wind_adapters::persistence::{
    ModelRequestRepository, ModelRequestRow, ModelUsageRepository, PrincipalRepository,
    SessionRepository, TurnRepository, WorkspaceRepository,
};
use wind_agent::ports::turn_repository::{FailOutcome, FailResponseRequest};
use wind_agent::{EventSpec, TurnRepository as TurnRepositoryPort, TurnState, UsageRecord};
use wind_fixtures::{DeterministicIds, FakeClock};
use wind_kernel::{
    Clock, CorrelationId, IdSource, PrincipalId, SessionId, Timestamp, TurnId, WorkspaceId,
};
use wind_platform::database::{OwnerInfo, Storage, StorageOptions, StoragePaths};
use wind_session::domain::rows::{SessionRow, TurnRow};
use wind_session::{SessionMode, SessionState};
use wind_workspace::{PrincipalRow, WorkspaceRow};

const REQUEST_ID: &str = "req_dead_1";

struct Fixture {
    _dir: TempDir,
    storage: Arc<Storage>,
    repository: Arc<StorageTurnRepository>,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let paths = StoragePaths::from_workspace(dir.path(), ".wind").unwrap();
    let storage = Arc::new(
        Storage::open(paths, StorageOptions::default(), OwnerInfo::new("g0-cost")).unwrap(),
    );
    let clock = Arc::new(FakeClock::new(
        Timestamp::from_unix_seconds(1_800_000_000).unwrap(),
    ));
    let ids = Arc::new(DeterministicIds::new());
    let events = EventStore::new(
        Arc::clone(&storage),
        Arc::clone(&ids) as Arc<dyn IdSource>,
        Arc::clone(&clock) as Arc<dyn Clock>,
    );
    let repository = Arc::new(StorageTurnRepository::new(
        Arc::clone(&storage),
        events,
        Arc::clone(&clock) as Arc<dyn Clock>,
    ));

    let turn_id = TurnId::new("trn_g0").unwrap();
    let seeded_turn = turn_id.clone();
    let now = Timestamp::from_unix_seconds(1_800_000_000).unwrap();
    storage
        .commit(move |tx| {
            PrincipalRepository.upsert(
                tx,
                &PrincipalRow {
                    principal_id: PrincipalId::new("prn_g0").unwrap(),
                    kind: "local_user".to_string(),
                    display_name: None,
                    created_at: now,
                },
            )?;
            WorkspaceRepository.insert(
                tx,
                &WorkspaceRow {
                    workspace_id: WorkspaceId::new("wsp_g0").unwrap(),
                    principal_id: PrincipalId::new("prn_g0").unwrap(),
                    canonical_root: "C:/g0".to_string(),
                    created_at: now,
                    archived_at: None,
                },
            )?;
            SessionRepository.insert(
                tx,
                &SessionRow {
                    session_id: SessionId::new("ses_g0").unwrap(),
                    principal_id: PrincipalId::new("prn_g0").unwrap(),
                    workspace_id: WorkspaceId::new("wsp_g0").unwrap(),
                    state: SessionState::Active,
                    revision: 0,
                    mode: SessionMode::New,
                    forked_from_session_id: None,
                    archived_at: None,
                    created_at: now,
                    updated_at: now,
                },
            )?;
            TurnRepository.insert(
                tx,
                &TurnRow {
                    turn_id: seeded_turn.clone(),
                    session_id: SessionId::new("ses_g0").unwrap(),
                    ordinal: 1,
                    state: TurnState::Running,
                    execution_phase: None,
                    revision: 0,
                    created_at: now,
                    updated_at: now,
                    cancel_requested_at: None,
                    cancel_reason: None,
                },
            )?;
            // The request is already STREAMING: it opened, was dispatched, and
            // is about to die. This is the state the benchmark's dead requests
            // were in.
            ModelRequestRepository.insert(
                tx,
                &ModelRequestRow {
                    request_id: REQUEST_ID.to_string(),
                    session_id: SessionId::new("ses_g0").unwrap(),
                    turn_id: seeded_turn,
                    provider_instance: "scripted-main".to_string(),
                    provider: "scripted".to_string(),
                    model_id: "scripted/main".to_string(),
                    provider_model_id: "scripted/main".to_string(),
                    strategy: "direct".to_string(),
                    state: "STREAMING".to_string(),
                    attempt: 1,
                    correlation_id: CorrelationId::new("corr_g0").unwrap(),
                    committed: false,
                    committed_at: None,
                    requested_at: now,
                    dispatched_at: Some(now),
                    first_token_at: None,
                    finished_at: None,
                    finish_reason: None,
                    error_kind: None,
                    error_code: None,
                    error_message_safe: None,
                    response_json: None,
                },
            )
        })
        .unwrap();

    Fixture {
        _dir: dir,
        storage,
        repository,
    }
}

fn usage(total: u64) -> UsageRecord {
    UsageRecord {
        request_id: REQUEST_ID.to_string(),
        input_tokens: Some(1_200),
        output_tokens: Some(total),
        cache_read_tokens: None,
        cache_write_tokens: None,
        reasoning_tokens: Some(340),
        total_tokens: Some(1_200 + total),
        cost_usd: Some(0.0004),
        cost_source: Some("provider".to_string()),
        pricing_source: None,
        pricing_version: None,
        recorded_at: Timestamp::from_unix_seconds(1_800_000_060).unwrap(),
    }
}

fn fail_request(
    first_token_at: Option<Timestamp>,
    partial_usage: Option<UsageRecord>,
) -> FailResponseRequest {
    let mut request_payload = Map::new();
    request_payload.insert(
        "request_id".to_string(),
        Value::String(REQUEST_ID.to_string()),
    );
    let mut turn_payload = Map::new();
    turn_payload.insert("turn_id".to_string(), Value::String("trn_g0".to_string()));
    FailResponseRequest {
        turn_id: TurnId::new("trn_g0").unwrap(),
        session_id: SessionId::new("ses_g0").unwrap(),
        correlation_id: CorrelationId::new("corr_g0").unwrap(),
        outcome: FailOutcome::KeepRunning,
        request_id: REQUEST_ID.to_string(),
        committed: false,
        first_token_at,
        partial_usage,
        error_kind: "TIMEOUT".to_string(),
        error_code: "PROVIDER_TIMEOUT".to_string(),
        message_safe: "provider deadline reached".to_string(),
        request_event: EventSpec::new("model.request.failed", request_payload),
        turn_event: Some(EventSpec::new("turn.request_failed", turn_payload)),
    }
}

#[test]
fn a_failed_request_still_lands_a_usage_row_with_the_tokens_it_burned() {
    let fx = fixture();
    let recorded_at = Timestamp::from_unix_seconds(1_800_000_360).unwrap();

    fx.repository
        .fail_response(fail_request(Some(recorded_at), Some(usage(880))))
        .unwrap();

    fx.storage
        .commit(|tx| {
            let row = ModelUsageRepository
                .get(&tx.as_read(), REQUEST_ID)?
                .expect("a request that burned tokens must leave a usage row");

            assert_eq!(row.request_id, REQUEST_ID);
            assert_eq!(row.input_tokens, Some(1_200));
            assert_eq!(row.output_tokens, Some(880));
            assert_eq!(row.reasoning_tokens, Some(340));
            assert_eq!(row.total_tokens, Some(2_080));
            assert_eq!(row.cost_usd, Some(0.0004));
            assert_eq!(row.cost_source.as_deref(), Some("provider"));
            Ok(())
        })
        .unwrap();

    // The first-token stamp travels on the same commit: a request that streamed
    // visible output before dying is distinguishable from one that never
    // produced a token at all, which is the case a first-token deadline exists
    // to catch.
    let stamped = fx
        .storage
        .read(|conn| ModelRequestRepository.get(conn, REQUEST_ID))
        .unwrap()
        .expect("the request row must survive its failure");
    assert_eq!(
        stamped.first_token_at,
        Some(recorded_at),
        "first_token_at must be recorded on the same commit as the usage row"
    );
    assert_eq!(stamped.state, "FAILED");
    assert_eq!(stamped.error_kind.as_deref(), Some("TIMEOUT"));
}

#[test]
fn a_failure_that_carried_no_usage_writes_no_row_rather_than_a_zero_one() {
    let fx = fixture();

    fx.repository
        .fail_response(fail_request(None, None))
        .unwrap();

    fx.storage
        .commit(|tx| {
            assert!(
                ModelUsageRepository
                    .get(&tx.as_read(), REQUEST_ID)?
                    .is_none(),
                "a cancel or connect error has no cost to report; a zero row \
                 would read downstream as 'measured, and free'"
            );
            Ok(())
        })
        .unwrap();
}
