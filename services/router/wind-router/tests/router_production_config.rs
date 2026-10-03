//! Production configuration tests (ADR-017 Phase 7).
//!
//! The declarative `WIND_ROUTER_CONFIG` path builds a real service over the
//! `wind-model` gateway: provider instances, credential pool and access policy
//! come from the file, secrets stay `env://` references. These tests stay
//! offline by using the scripted protocol.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use wind_adapters::providers::SqliteProviderHealthStore;
use wind_kernel::{SessionId, TurnId};
use wind_model::domain::{
    ChatMessage, ChatRole, ContentBlock, GenerationOptions, RequestTimeouts, Timestamp,
};
use wind_model::routing::ProviderHealthStore;
use wind_router::production::{
    build_pool, build_service, build_service_with_config_path, summarize, validate_config,
    ProductionError, RouterConfig,
};
use wind_router::{
    BudgetJournal, BudgetPolicy, BudgetReservationEntry, CreateRequest, RequestBudget,
    RequestState, RequestStatusResponse, RouterService, SqliteBudgetJournal,
};

const CONFIG_JSON: &str = r#"
{
  "service": {
    "retention": { "terminal_retention_ms": 60000, "max_terminal_requests": 100 },
    "timeouts": { "attempt_timeout_ms": 5000 },
    "dispatch": { "max_transport_slots": 2 }
  },
  "providers": [
    {
      "id": "scripted-main",
      "provider": "scripted",
      "protocol": "scripted",
      "scenario": "text-basic",
      "credential_ref": "env://SCRIPTED_KEY",
      "model": "scripted/main"
    }
  ],
  "credentials": [
    {
      "credential_id": "cred_scripted_primary",
      "secret_ref": "env://SCRIPTED_KEY",
      "provider_id": "scripted",
      "quota_group": "scripted:one",
      "concurrency_limit": 1
    },
    {
      "credential_id": "cred_scripted_secondary",
      "secret_ref": "env://SCRIPTED_KEY",
      "provider_id": "scripted",
      "quota_group": "scripted:two",
      "priority": 1,
      "concurrency_limit": 1
    }
  ],
  "quota": { "default_rate_limit_cooldown_ms": 1000 },
  "access": { "mode": "free_only", "unknown_model_policy": "deny" }
}
"#;

fn config() -> RouterConfig {
    serde_json::from_str(CONFIG_JSON).expect("config parses")
}

#[test]
fn transport_recovery_is_opt_in_and_requires_openrouter_protocol() {
    let mut config = config();
    assert!(!config.dispatch_policy().alternate_stream_on_transient);
    config.service.dispatch.alternate_stream_on_transient = Some(true);
    assert!(validate_config(&config)
        .unwrap_err()
        .to_string()
        .contains("requires openrouter"));
    config.providers[0].protocol = Some("openrouter".into());
    config.providers[0].scenario = None;
    assert!(config.dispatch_policy().alternate_stream_on_transient);
}

fn env() -> BTreeMap<String, String> {
    BTreeMap::from([("SCRIPTED_KEY".to_string(), "test-key".to_string())])
}

fn create_request(request_id: &str, key: &str) -> CreateRequest {
    CreateRequest {
        request_id: request_id.to_string(),
        session_id: SessionId::new("ses_production").unwrap(),
        turn_id: TurnId::new("trn_production").unwrap(),
        idempotency_key: key.to_string(),
        payload_hash: String::new(),
        model_id: "scripted/main".to_string(),
        provider_id: None,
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
        budget: RequestBudget::default(),
        routing_profile: None,
        correlation_id: "corr_production".to_string(),
    }
    .with_computed_hash()
}

async fn wait_for_terminal(service: &RouterService, request_id: &str) -> RequestState {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let status = service
            .status(request_id)
            .expect("status query")
            .unwrap_or_else(|| panic!("request {request_id} disappeared"));
        if status.state.is_terminal() {
            return status.state;
        }
        assert!(Instant::now() < deadline, "request never terminalized");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_config_file_builds_a_working_production_service() {
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("router.json");
    std::fs::write(&config_path, CONFIG_JSON).unwrap();

    let loaded = RouterConfig::load(&config_path).expect("load config");
    validate_config(&loaded).expect("valid config");
    let summary = summarize(&loaded);
    assert_eq!(summary.providers, 1);
    assert_eq!(summary.credentials, 2);
    assert_eq!(summary.quota_groups, 2);
    assert_eq!(summary.access_mode, "free_only");
    assert!(summary.retention_enabled);

    let service = build_service(
        &loaded,
        &env(),
        &dir.path().join("router.db"),
        Some("local-token".to_string()),
    )
    .expect("build production service");
    service.resume();

    service
        .submit(&create_request("mreq_prod", "idem-prod"))
        .unwrap();
    assert_eq!(
        wait_for_terminal(&service, "mreq_prod").await,
        RequestState::Succeeded
    );

    // The production service carries the configured retention + timeout knobs.
    assert!(service.retention().is_some());
    assert_eq!(service.timeout_profile().attempt_timeout_ms, 5_000);
    assert_eq!(service.dispatch_policy().max_transport_slots, 2);
}

#[test]
fn the_pool_selects_the_declared_credentials_in_priority_order() {
    let pool = build_pool(&config()).expect("pool builds");
    let now = Timestamp::now_utc();
    let first = pool.acquire("scripted/main", Some("scripted"), now);
    let wind_router::AcquireOutcome::Acquired(lease) = first else {
        panic!("expected a credential, got {first:?}");
    };
    assert_eq!(lease.credential_id(), "cred_scripted_primary");

    // Primary is busy; the secondary (lower priority) is selected next.
    let second = pool.acquire("scripted/main", Some("scripted"), now);
    let wind_router::AcquireOutcome::Acquired(lease) = second else {
        panic!("expected the secondary credential, got {second:?}");
    };
    assert_eq!(lease.credential_id(), "cred_scripted_secondary");
}

#[test]
fn validation_rejects_credentials_for_unknown_providers() {
    let mut config = config();
    config.credentials[0].provider_id = "ghost".to_string();
    let error = validate_config(&config).expect_err("unknown provider must fail");
    assert!(
        matches!(&error, ProductionError::Validation(message) if message.contains("ghost")),
        "{error}"
    );
}

#[test]
fn validation_rejects_unknown_access_modes() {
    let mut config = config();
    config.access.mode = Some("yolo_paid".to_string());
    let error = validate_config(&config).expect_err("unknown mode must fail");
    assert!(
        matches!(&error, ProductionError::Validation(message) if message.contains("yolo_paid")),
        "{error}"
    );
}

#[test]
fn validation_rejects_duplicate_credential_ids() {
    let mut config = config();
    let duplicate = config.credentials[0].clone();
    config.credentials.push(duplicate);
    let error = validate_config(&config).expect_err("duplicate credential must fail");
    assert!(
        matches!(&error, ProductionError::Validation(message) if message.contains("duplicate")),
        "{error}"
    );
}

/// WA01 B04: the router service owns retry; gateway-level retry would create a
/// second layer, so the config is rejected instead of silently ignored.
#[test]
fn validation_rejects_gateway_retry_knobs() {
    for json in [
        r#"{ "gateway": { "retry_max_attempts": 5 } }"#,
        r#"{ "gateway": { "retry_base_backoff_ms": 200 } }"#,
        r#"{ "gateway": { "retry_max_backoff_ms": 5000 } }"#,
    ] {
        let layer: serde_json::Value = serde_json::from_str(json).unwrap();
        let mut config = config();
        config.gateway = serde_json::from_value(layer["gateway"].clone()).unwrap();
        let error = validate_config(&config).expect_err("gateway retry must fail");
        assert!(
            matches!(&error, ProductionError::Validation(message) if message.contains("router owns retry")),
            "{error}"
        );
    }
    // Explicitly single-attempt is the enforced behavior, not a conflict.
    let mut config = config();
    config.gateway.retry_max_attempts = Some(1);
    validate_config(&config).expect("single gateway attempt is the enforced value");
}

/// WA01 B04: provider/model fallback under the router belongs to the router's
/// selection policy, not to the embedded gateway.
#[test]
fn validation_rejects_gateway_fallback() {
    let mut config = config();
    config.gateway.fallback_enabled = Some(true);
    let error = validate_config(&config).expect_err("gateway fallback must fail");
    assert!(
        matches!(&error, ProductionError::Validation(message) if message.contains("router owns provider/model selection")),
        "{error}"
    );
}

/// The same-route physical attempts of a router-backed gateway must stay
/// inside the router's own attempt budget: one `Started` event per attempt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn router_backed_gateway_opens_exactly_the_router_attempt_budget() {
    const RETRY_CONFIG_JSON: &str = r#"
    {
      "service": {
        "timeouts": { "attempt_timeout_ms": 5000 },
        "dispatch": {
          "max_total_attempts": 2,
          "max_attempts_per_key": 4,
          "retry_max_attempts": 2,
          "retry_base_backoff_ms": 1,
          "retry_max_backoff_ms": 2
        }
      },
      "providers": [
        {
          "id": "scripted-main",
          "provider": "scripted",
          "protocol": "scripted",
          "scenario": "fail-before-token",
          "credential_ref": "env://SCRIPTED_KEY",
          "model": "scripted/main"
        }
      ],
      "credentials": [
        {
          "credential_id": "cred_scripted_primary",
          "secret_ref": "env://SCRIPTED_KEY",
          "provider_id": "scripted",
          "quota_group": "scripted:one",
          "concurrency_limit": 2
        }
      ],
      "access": { "mode": "free_only", "unknown_model_policy": "deny" }
    }
    "#;
    let dir = tempfile::tempdir().unwrap();
    let config: RouterConfig = serde_json::from_str(RETRY_CONFIG_JSON).expect("config parses");
    validate_config(&config).expect("valid config");
    let service = build_service(&config, &env(), &dir.path().join("router.db"), None)
        .expect("build production service");
    service.resume();

    service
        .submit(&create_request("mreq_retry_budget", "idem-retry-budget"))
        .unwrap();
    let status = wait_for_status(&service, "mreq_retry_budget").await;
    assert_eq!(status.state, RequestState::Failed);
    assert_eq!(
        status.attempts_count, 2,
        "the router must stop at its total attempt budget"
    );
    assert_eq!(
        status.attempts.len(),
        status.attempts_count as usize,
        "a router-backed gateway must open exactly one physical attempt per router attempt; \
         record={:?}",
        status.attempts
    );
}

/// WA01 B05: provider health for routed requests is persisted by the service
/// in its own store (next to the request store), so cooldown/health state is
/// observable and survives a service restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn provider_health_is_durable_in_the_service_store() {
    const FAILING_CONFIG_JSON: &str = r#"
    {
      "service": {
        "timeouts": { "attempt_timeout_ms": 5000 },
        "dispatch": { "max_total_attempts": 1, "max_attempts_per_key": 1 }
      },
      "providers": [
        {
          "id": "scripted-main",
          "provider": "scripted",
          "protocol": "scripted",
          "scenario": "rate-limit-immediate",
          "credential_ref": "env://SCRIPTED_KEY",
          "model": "scripted/main"
        }
      ],
      "credentials": [
        {
          "credential_id": "cred_scripted_primary",
          "secret_ref": "env://SCRIPTED_KEY",
          "provider_id": "scripted",
          "quota_group": "scripted:one",
          "concurrency_limit": 1
        }
      ],
      "access": { "mode": "free_only", "unknown_model_policy": "deny" }
    }
    "#;
    let dir = tempfile::tempdir().unwrap();
    let config: RouterConfig = serde_json::from_str(FAILING_CONFIG_JSON).expect("config parses");
    validate_config(&config).expect("valid config");
    let db_path = dir.path().join("router.db");
    let service = build_service(&config, &env(), &db_path, None).expect("build production service");
    service.resume();
    service
        .submit(&create_request("mreq_health", "idem-health"))
        .unwrap();
    let status = wait_for_status(&service, "mreq_health").await;
    assert_eq!(status.state, RequestState::Failed);

    let store = SqliteProviderHealthStore::open(&dir.path().join("provider_health.db"))
        .expect("service health store opens");
    let keys = store.keys();
    assert!(
        !keys.is_empty(),
        "a provider failure must be durable in the service-owned health store"
    );
    let record = store.load(&keys[0]).expect("health record");
    assert_eq!(
        record.state,
        wind_model::routing::HealthState::RateLimited,
        "the rate limit must be visible through the single health authority: {record:?}"
    );
    assert!(
        record.cooldown_until_ms.is_some(),
        "a rate limit must publish a cooldown through the service store: {record:?}"
    );
}

/// A config that starts cleanly and then refuses every request is worse than a
/// config that will not start, so the `service.*` bounds that are hard zeros at
/// dispatch time are rejected at startup instead of being clamped or ignored.
#[test]
fn validation_rejects_service_knobs_that_break_every_request() {
    for (patch, knob) in [
        (
            r#"{ "service": { "dispatch": { "max_total_attempts": 0 } } }"#,
            "service.dispatch.max_total_attempts",
        ),
        (
            r#"{ "service": { "dispatch": { "max_attempts_per_key": 0 } } }"#,
            "service.dispatch.max_attempts_per_key",
        ),
        (
            r#"{ "service": { "dispatch": { "max_transport_slots": 0 } } }"#,
            "service.dispatch.max_transport_slots",
        ),
        (
            r#"{ "service": { "dispatch": { "max_pending_requests": 0 } } }"#,
            "service.dispatch.max_pending_requests",
        ),
        (
            r#"{ "service": { "timeouts": { "attempt_timeout_ms": 0 } } }"#,
            "service.timeouts.attempt_timeout_ms",
        ),
        (
            r#"{ "service": { "timeouts": { "first_meaningful_event_timeout_ms": 0 } } }"#,
            "service.timeouts.first_meaningful_event_timeout_ms",
        ),
        (
            r#"{ "service": { "timeouts": { "stream_idle_timeout_ms": 0 } } }"#,
            "service.timeouts.stream_idle_timeout_ms",
        ),
        (
            r#"{ "service": { "timeouts": { "transport_cleanup_grace_ms": 0 } } }"#,
            "service.timeouts.transport_cleanup_grace_ms",
        ),
        (
            r#"{ "service": { "retention": { "terminal_retention_ms": 0 } } }"#,
            "service.retention.terminal_retention_ms",
        ),
        (
            r#"{ "service": { "retention": { "max_terminal_requests": 0 } } }"#,
            "service.retention.max_terminal_requests",
        ),
        (
            r#"{ "service": { "retention": { "prune_interval_ms": 0 } } }"#,
            "service.retention.prune_interval_ms",
        ),
    ] {
        let patched = merge_into_config(CONFIG_JSON, patch);
        let error = validate_config(&patched).expect_err(knob);
        assert!(
            matches!(&error, ProductionError::Validation(message) if message.contains(knob)),
            "{knob}: {error}"
        );
    }
}

/// `min_viable_attempt_budget_ms: 0` is the documented "no minimum" value, not a
/// broken one: `viable_attempt_budget` returns true for it on purpose.
#[test]
fn validation_accepts_a_zero_minimum_viable_attempt_budget() {
    validate_config(&merge_into_config(
        CONFIG_JSON,
        r#"{ "service": { "timeouts": { "min_viable_attempt_budget_ms": 0 } } }"#,
    ))
    .expect("zero is the documented no-minimum value");
}

/// The first-token bound is `first_visible_output_timeout_ms` in Rust (it waits
/// for text or tool output, not for thinking) while deployed configs — the
/// live-smoke fixture and the desktop system test — still spell it
/// `first_meaningful_event_timeout_ms`. Both keys configure the same knob; the
/// legacy one has to keep parsing because the layer is `deny_unknown_fields`.
#[test]
fn the_first_token_bound_accepts_both_config_spellings() {
    for key in [
        "first_meaningful_event_timeout_ms",
        "first_visible_output_timeout_ms",
    ] {
        let patched = merge_into_config(
            CONFIG_JSON,
            &format!(r#"{{ "service": {{ "timeouts": {{ "{key}": 1234 }} }} }}"#),
        );
        validate_config(&patched).expect("both spellings are valid config");
        assert_eq!(
            patched.timeout_profile().first_visible_output_timeout_ms,
            1_234,
            "{key} must configure the first-token bound"
        );
    }
    // Left out of the config entirely: the compiled default applies.
    assert_eq!(
        config().timeout_profile().first_visible_output_timeout_ms,
        wind_router::TimeoutProfile::default().first_visible_output_timeout_ms
    );
}

/// `CONFIG_JSON` with `patch` deep-merged into it, parsed as a config.
fn merge_into_config(base: &str, patch: &str) -> RouterConfig {
    let mut value: serde_json::Value = serde_json::from_str(base).unwrap();
    merge(
        &mut value,
        &serde_json::from_str::<serde_json::Value>(patch).unwrap(),
    );
    serde_json::from_value(value).expect("merged config parses")
}

fn merge(target: &mut serde_json::Value, patch: &serde_json::Value) {
    for (key, patch_value) in patch.as_object().unwrap() {
        match target.get_mut(key) {
            Some(existing) if existing.is_object() && patch_value.is_object() => {
                merge(existing, patch_value);
            }
            _ => target[key] = patch_value.clone(),
        }
    }
}

/// Rewrite the config file with `patch` deep-merged into the top-level `section`
/// object, the way an operator edits it between reloads.
fn rewrite(path: &std::path::Path, section: &str, patch: serde_json::Value) {
    let mut value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    if !value[section].is_object() {
        value[section] = serde_json::json!({});
    }
    merge(&mut value[section], &patch);
    std::fs::write(path, serde_json::to_string_pretty(&value).unwrap()).unwrap();
}

fn service_over(config_path: &std::path::Path, db_path: &std::path::Path) -> RouterService {
    let loaded = RouterConfig::load(config_path).expect("load config");
    let built = build_service_with_config_path(
        &loaded,
        &env(),
        db_path,
        Some("local-token".to_string()),
        Some(config_path),
    )
    .expect("build production service");
    Arc::try_unwrap(built).unwrap_or_else(|_| panic!("single service handle"))
}

/// The reload hook applies quota and the budget cap/in-flight. A file whose
/// `service.dispatch` changed cannot be applied by a running service, so the
/// reload is rejected instead of answering `200` and bumping the revision for a
/// configuration that was not taken up.
#[test]
fn reload_rejects_a_service_section_it_cannot_apply() {
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("router.json");
    std::fs::write(&config_path, CONFIG_JSON).unwrap();
    let service = service_over(&config_path, &dir.path().join("router.db"));
    assert_eq!(service.config_revision(), 1);

    rewrite(
        &config_path,
        "service",
        serde_json::json!({ "dispatch": { "max_total_attempts": 7 } }),
    );
    let error = service
        .reload()
        .expect_err("a service.* change must not report success");
    assert!(error.contains("service"), "{error}");
    assert!(
        error.contains("restart"),
        "the message must tell the operator what to do: {error}"
    );
    assert_eq!(
        service.config_revision(),
        1,
        "a rejected reload must not bump the revision"
    );
}

/// The counterpart: a quota/budget-only change is applied and reported.
#[test]
fn reload_applies_the_sections_it_can() {
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("router.json");
    std::fs::write(&config_path, CONFIG_JSON).unwrap();
    let service = service_over(&config_path, &dir.path().join("router.db"));

    rewrite(
        &config_path,
        "quota",
        serde_json::json!({ "default_rate_limit_cooldown_ms": 4321 }),
    );
    rewrite(
        &config_path,
        "budget",
        serde_json::json!({ "cap_usd": 12.5, "max_inflight": 3 }),
    );
    assert_eq!(
        service.reload().expect("a reloadable change is accepted"),
        Some(2)
    );
    assert_eq!(service.config_revision(), 2);
}

async fn wait_for_status(service: &RouterService, request_id: &str) -> RequestStatusResponse {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let status = service
            .status(request_id)
            .expect("status query")
            .unwrap_or_else(|| panic!("request {request_id} disappeared"));
        if status.state.is_terminal() {
            return status;
        }
        assert!(Instant::now() < deadline, "request never terminalized");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

// ---------------------------------------------------------------------------
// H3: the budget journal does not share the request store's file
// ---------------------------------------------------------------------------

/// Rows in the durable reservation table of `path`, or 0 when the file has no
/// such table.
fn reservation_rows(path: &std::path::Path) -> i64 {
    let conn = rusqlite::Connection::open(path).expect("open the file");
    conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' \
         AND name = 'router_budget_reservations'",
        [],
        |row| row.get::<_, i64>(0),
    )
    .map(|exists| {
        if exists == 0 {
            return 0;
        }
        conn.query_row(
            "SELECT COUNT(*) FROM router_budget_reservations",
            [],
            |row| row.get(0),
        )
        .expect("count reservations")
    })
    .expect("the reservation table is readable")
}

fn journal_mode(path: &std::path::Path) -> String {
    rusqlite::Connection::open(path)
        .expect("open the file")
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .expect("read journal_mode")
}

/// `reserve()` runs a `BEGIN IMMEDIATE` from async context, so the journal must
/// not share the request store's file: one long write transaction there (the
/// prune sweep above all) blocked every budget reservation for the journal's 5s
/// busy timeout, on a tokio worker thread. The default is a sibling
/// `<name>.budget.db`, created with the WAL mode the journal sets.
#[test]
fn the_default_budget_journal_lands_in_its_own_file() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("router.db");
    build_service(&config(), &env(), &db_path, None).expect("build production service");

    let journal_path = dir.path().join("router.budget.db");
    assert!(
        journal_path.exists(),
        "the journal must not default to the request store: {}",
        db_path.display()
    );
    assert_eq!(
        reservation_rows(&db_path),
        0,
        "the request store must not carry the durable ledger any more"
    );
    assert_eq!(
        journal_mode(&journal_path),
        "wal",
        "the separate file must be created with the journal's own WAL mode"
    );
}

/// An operator who set a path keeps exactly that path: the config key wins, the
/// environment variable is the second spelling of the same override, and
/// neither is rewritten to a derived name.
#[test]
fn an_explicit_budget_ledger_path_is_honoured_verbatim() {
    let dir = tempfile::tempdir().unwrap();

    let mut from_config = config();
    from_config.budget.shared_ledger_path = Some(
        dir.path()
            .join("shared-ledger.db")
            .to_string_lossy()
            .into_owned(),
    );
    let db_path = dir.path().join("router.db");
    build_service(&from_config, &env(), &db_path, None).expect("build production service");
    assert!(dir.path().join("shared-ledger.db").exists());
    assert_eq!(reservation_rows(&db_path), 0);
    assert!(
        !dir.path().join("router.budget.db").exists(),
        "an explicit path must not also create the derived default"
    );

    let from_env = dir.path().join("env-ledger.db");
    let mut env = env();
    env.insert(
        "WIND_ROUTER_BUDGET_DB".to_string(),
        from_env.to_string_lossy().into_owned(),
    );
    build_service(&config(), &env, &db_path, None).expect("build production service");
    assert!(from_env.exists());
}

/// The upgrade an existing deployment gets: the reservations it kept in the
/// request store are carried over to the new file, so the recovered settled
/// total — the spend ceiling — is not silently reset to zero.
#[test]
fn an_existing_ledger_in_the_request_store_is_carried_over() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("router.db");
    // The pre-H3 layout: the journal opened on the request store's own file.
    let legacy = SqliteBudgetJournal::open(&db_path).expect("legacy journal");
    legacy
        .reserve(
            &BudgetReservationEntry {
                reservation_id: "mreq_legacy",
                request_id: "mreq_legacy",
                reserved_usd: 5.0,
                retry_usd: 0.0,
            },
            BudgetPolicy::default(),
        )
        .expect("legacy reservation");
    legacy
        .settle("mreq_legacy", 5.0, Timestamp::now_utc())
        .expect("legacy settlement");
    assert_eq!(reservation_rows(&db_path), 1);

    let service =
        build_service(&config(), &env(), &db_path, None).expect("build production service");
    let ledger = service.budget().expect("production attaches the ledger");
    assert_eq!(
        ledger.snapshot().settled_usd,
        5.0,
        "the recovered spend must survive the journal moving to its own file"
    );
    assert_eq!(
        reservation_rows(&dir.path().join("router.budget.db")),
        1,
        "the reservation moves to the new file; the copy in the store is left readable"
    );

    // A second boot over the same directory must not double-count the copy.
    drop(service);
    let reopened = build_service(&config(), &env(), &db_path, None).expect("rebuild");
    assert_eq!(
        reopened.budget().expect("ledger").snapshot().settled_usd,
        5.0,
        "the carry-over runs once, not on every boot"
    );
}
