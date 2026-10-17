//! Router telemetry end-to-end evidence (`desktop/05-router-dashboard`).
//!
//! Everything runs over the real wire path (request encode -> server decode ->
//! `RuntimeControl` -> router telemetry handlers -> adapters -> SQLite) with a
//! loopback transport. Rows are seeded directly into a fresh runtime's
//! workspace DB, and the router sidecar DB is a temp file the test owns.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use tempfile::TempDir;
use wind_fixtures::{DeterministicIds, FakeClock};
use wind_kernel::{PrincipalId, Timestamp};
use wind_runtime::control::{
    Backoff, ControlClient, ControlServer, LoopbackTransport, RuntimeControl,
};
use wind_runtime::{Clock, IdSource, LoggingMode, RuntimeOptions, WindRuntime};

type TestClient = ControlClient<LoopbackTransport<RuntimeControl>>;

struct Harness {
    workspace: TempDir,
    router_db: std::path::PathBuf,
    principal: PrincipalId,
}

impl Harness {
    fn new() -> Self {
        let workspace = tempfile::tempdir().unwrap();
        Self {
            router_db: workspace.path().join(".wind").join("router.db"),
            workspace,
            principal: PrincipalId::new("prn_router_dash").unwrap(),
        }
    }

    fn runtime(&self) -> Arc<WindRuntime> {
        let mut options = RuntimeOptions::new(self.workspace.path());
        options.env = Some(BTreeMap::new());
        options.principal_id = Some(self.principal.clone());
        let clock: Arc<dyn Clock> = Arc::new(FakeClock::at_epoch());
        options.clock = Some(clock);
        let ids: Arc<dyn IdSource> = Arc::new(DeterministicIds::new());
        options.id_source = Some(ids);
        options.logging_mode = LoggingMode::External;
        options.router_db = Some(self.router_db.clone());
        Arc::new(WindRuntime::open(options).expect("runtime opens"))
    }

    fn client(&self) -> TestClient {
        let control = RuntimeControl::new(self.runtime(), self.workspace.path().to_path_buf(), 7);
        let server = Arc::new(ControlServer::new(control));
        ControlClient::new(LoopbackTransport::new(server)).with_backoff(Backoff {
            base: Duration::ZERO,
            max: Duration::ZERO,
            max_attempts: 2,
        })
    }

    fn workspace_db(&self) -> std::path::PathBuf {
        self.workspace
            .path()
            .join(".wind")
            .join("state")
            .join("wind.db")
    }

    fn open(&self) -> rusqlite::Connection {
        let connection = rusqlite::Connection::open(self.workspace_db()).expect("workspace db");
        // Seeding writes only the model tables; the session/turn FKs are the
        // production shape, not something a telemetry test needs to build.
        connection
            .execute_batch("PRAGMA foreign_keys = OFF;")
            .expect("disable fk for seeding");
        connection
    }

    /// Seed one logical request with usage and (optionally) one attempt row.
    #[allow(clippy::too_many_arguments)]
    fn seed_request(
        &self,
        request_id: &str,
        session_id: &str,
        provider: &str,
        model: &str,
        state: &str,
        requested_at: &str,
        first_token_at: Option<&str>,
        finished_at: Option<&str>,
        error_code: Option<&str>,
        usage: Option<(u64, u64, u64, f64)>,
        attempt: Option<(Option<&str>, bool)>,
    ) {
        let connection = self.open();
        connection
            .execute(
                "INSERT INTO model_requests(request_id, session_id, turn_id, provider_instance, \
                 provider, model_id, provider_model_id, state, attempt, correlation_id, \
                 requested_at, first_token_at, finished_at, error_code) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7, 1, 'corr', ?8, ?9, ?10, ?11)",
                rusqlite::params![
                    request_id,
                    session_id,
                    format!("turn-{request_id}"),
                    provider,
                    provider,
                    model,
                    state,
                    requested_at,
                    first_token_at,
                    finished_at,
                    error_code,
                ],
            )
            .expect("seed model_requests");
        if let Some((input, output, cache, cost)) = usage {
            connection
                .execute(
                    "INSERT INTO model_usage(request_id, input_tokens, output_tokens, \
                     cache_read_tokens, total_tokens, cost_usd, recorded_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    rusqlite::params![
                        request_id,
                        input as i64,
                        output as i64,
                        cache as i64,
                        (input + output) as i64,
                        cost,
                        requested_at,
                    ],
                )
                .expect("seed model_usage");
        }
        if let Some((error_kind, fallback)) = attempt {
            connection
                .execute(
                    "INSERT INTO model_request_attempts(request_id, request_attempt, route_attempt, \
                     model_id, provider_id, instance_id, outcome, tool_emission, latency_ms, \
                     fallback, error_kind, recorded_at, recorded_at_ms) \
                     VALUES (?1, 1, 1, ?2, ?3, ?3, ?4, 'no_tool_call', 900, ?5, ?6, ?7, ?8)",
                    rusqlite::params![
                        request_id,
                        model,
                        provider,
                        if state == "COMPLETED" { "success" } else { "failure" },
                        fallback as i64,
                        error_kind,
                        requested_at,
                        1_800_000_000_000i64,
                    ],
                )
                .expect("seed model_request_attempts");
        }
    }

    fn seed_provider_health(&self, state: &str) {
        let connection =
            rusqlite::Connection::open(self.router_db.parent().unwrap().join("provider_health.db"))
                .expect("provider health db");
        connection
            .execute_batch(
                "CREATE TABLE provider_health (
                    scope_key TEXT PRIMARY KEY,
                    state TEXT NOT NULL,
                    consecutive_failures INTEGER NOT NULL,
                    window_started_ms INTEGER,
                    last_failure_at_ms INTEGER,
                    cooldown_until_ms INTEGER,
                    probes_in_flight INTEGER NOT NULL,
                    rate_limit_streak INTEGER NOT NULL,
                    updated_at_ms INTEGER NOT NULL
                 );",
            )
            .expect("health schema");
        connection
            .execute(
                "INSERT INTO provider_health(scope_key, state, consecutive_failures, \
                 probes_in_flight, rate_limit_streak, updated_at_ms) VALUES (?1, ?2, 0, 0, 2, 123)",
                rusqlite::params!["openrouter|credential:secret://openrouter", state],
            )
            .expect("seed provider health");
    }
}

fn at_hours_ago(hours: i64) -> String {
    Timestamp::now_utc()
        .plus_seconds(-hours * 3_600)
        .unwrap()
        .to_rfc3339_utc()
}

fn at_seconds_ago(seconds: i64) -> String {
    Timestamp::now_utc()
        .plus_seconds(-seconds)
        .unwrap()
        .to_rfc3339_utc()
}

fn assert_workspace_db_exists(harness: &Harness) {
    assert!(
        harness.workspace_db().is_file(),
        "workspace DB layout changed: expected {}",
        harness.workspace_db().display()
    );
}

#[test]
fn dashboard_reports_durable_metrics_and_series() {
    let harness = Harness::new();
    let client = harness.client();
    assert_workspace_db_exists(&harness);

    harness.seed_request(
        "req-1",
        "sess-a1b2c3",
        "openrouter",
        "anthropic/claude-sonnet-4.5",
        "COMPLETED",
        &at_seconds_ago(3_600),
        None,
        Some(&at_seconds_ago(3_598)),
        None,
        Some((100, 50, 20, 0.25)),
        Some((None, false)),
    );
    harness.seed_request(
        "req-2",
        "sess-a1b2c3",
        "openrouter",
        "anthropic/claude-sonnet-4.5",
        "FAILED",
        &at_seconds_ago(7_200),
        None,
        Some(&at_seconds_ago(7_198)),
        Some("PROVIDER_RATE_LIMITED"),
        None,
        Some((Some("RateLimit"), false)),
    );

    let mut client = client;
    let dashboard = client
        .router_dashboard_get(Some(24))
        .expect("router_dashboard_get");
    assert_eq!(dashboard["metrics"]["requests"], serde_json::json!(2));
    assert_eq!(dashboard["metrics"]["inputTokens"], serde_json::json!(100));
    assert_eq!(dashboard["metrics"]["outputTokens"], serde_json::json!(50));
    assert_eq!(dashboard["metrics"]["cacheTokens"], serde_json::json!(20));
    assert_eq!(dashboard["metrics"]["totalTokens"], serde_json::json!(150));
    assert_eq!(dashboard["metrics"]["costUsd"], serde_json::json!(0.25));
    assert_eq!(dashboard["metrics"]["rateLimited"], serde_json::json!(1));
    assert_eq!(dashboard["metrics"]["errorRate"], serde_json::json!(50.0));
    // Both seeded requests ran for 2s; latency is a real measurement. TTFT was
    // never recorded: it must be null, not 0.
    assert_eq!(
        dashboard["metrics"]["latencyP50Ms"],
        serde_json::json!(2000.0)
    );
    assert_eq!(dashboard["metrics"]["ttftMs"], serde_json::json!(null));

    let series = dashboard["series"].as_array().unwrap();
    let requests = series
        .iter()
        .find(|entry| entry["id"] == "requests")
        .unwrap();
    let points = requests["points"].as_array().unwrap();
    assert_eq!(points.len(), 24);
    let total: f64 = points
        .iter()
        .map(|point| point["v"].as_f64().unwrap())
        .sum();
    assert_eq!(total, 2.0);
    let errors = series.iter().find(|entry| entry["id"] == "errors").unwrap();
    assert_eq!(
        errors["points"]
            .as_array()
            .unwrap()
            .iter()
            .map(|point| point["v"].as_f64().unwrap())
            .sum::<f64>(),
        1.0
    );

    assert_eq!(dashboard["providerTraffic"][0]["providerId"], "openrouter");
    assert_eq!(dashboard["providerTraffic"][0]["requests"], 2);
    assert_eq!(dashboard["providerTraffic"][0]["share"], 100.0);
    assert_eq!(
        dashboard["modelTraffic"][0]["model"],
        "anthropic/claude-sonnet-4.5"
    );
}

#[test]
fn dashboard_without_any_rows_reads_unknown_not_zero() {
    let harness = Harness::new();
    let mut client = harness.client();
    let dashboard = client.router_dashboard_get(None).expect("dashboard");
    assert_eq!(dashboard["metrics"]["requests"], serde_json::json!(null));
    assert_eq!(
        dashboard["metrics"]["activeRequests"],
        serde_json::json!(null)
    );
    assert_eq!(dashboard["metrics"]["totalTokens"], serde_json::json!(null));
    assert_eq!(dashboard["series"], serde_json::json!([]));
    assert_eq!(dashboard["providerTraffic"], serde_json::json!([]));
}

#[test]
fn requests_list_filters_and_reports_workspace_attempts() {
    let harness = Harness::new();
    let mut client = harness.client();
    harness.seed_request(
        "req-1",
        "sess-a1b2c3",
        "openrouter",
        "anthropic/claude-sonnet-4.5",
        "COMPLETED",
        &at_hours_ago(1),
        None,
        Some(&at_hours_ago(1)),
        None,
        Some((100, 50, 0, 0.25)),
        Some((None, true)),
    );
    harness.seed_request(
        "req-2",
        "sess-d4e5f6",
        "openai",
        "gpt-5.1",
        "FAILED",
        &at_hours_ago(2),
        None,
        Some(&at_hours_ago(2)),
        Some("PROVIDER_TIMEOUT"),
        None,
        None,
    );

    let all = client
        .router_requests_list(None, None, None, None, None)
        .expect("list");
    let all_rows = all.as_array().unwrap();
    // Nonterminal rows have no wire result and never appear.
    assert_eq!(all_rows.len(), 2);
    assert_eq!(all_rows[0]["id"], "req-1", "newest first");
    assert_eq!(all_rows[0]["result"], "success");
    assert_eq!(all_rows[0]["retries"], 0);
    assert_eq!(all_rows[0]["fallback"], true);
    assert_eq!(all_rows[0]["costUsd"], 0.25);

    let by_provider = client
        .router_requests_list(Some("openai"), None, None, None, None)
        .expect("filter provider");
    assert_eq!(by_provider.as_array().unwrap().len(), 1);
    assert_eq!(by_provider[0]["id"], "req-2");
    assert_eq!(by_provider[0]["result"], "error");
    assert_eq!(by_provider[0]["errorCode"], "PROVIDER_TIMEOUT");

    let by_model = client
        .router_requests_list(None, Some("GPT-5"), None, None, None)
        .expect("filter model");
    assert_eq!(by_model.as_array().unwrap().len(), 1);

    let by_result = client
        .router_requests_list(None, None, Some("success"), None, None)
        .expect("filter result");
    assert_eq!(by_result.as_array().unwrap().len(), 1);
    assert_eq!(by_result[0]["id"], "req-1");

    let by_session = client
        .router_requests_list(None, None, None, Some("sess-d4e5f6"), None)
        .expect("filter session");
    assert_eq!(by_session.as_array().unwrap().len(), 1);

    let limited = client
        .router_requests_list(None, None, None, None, Some(1))
        .expect("limit");
    assert_eq!(limited.as_array().unwrap().len(), 1);

    let rejected = client
        .router_requests_list(None, None, Some("bogus"), None, None)
        .expect_err("invalid result must be rejected");
    assert!(format!("{rejected}").contains("result"), "{rejected}");
}

#[test]
fn request_detail_carries_the_attempt_chain() {
    let harness = Harness::new();
    let mut client = harness.client();
    harness.seed_request(
        "req-1",
        "sess-a1b2c3",
        "openrouter",
        "anthropic/claude-sonnet-4.5",
        "COMPLETED",
        &at_hours_ago(1),
        None,
        Some(&at_hours_ago(1)),
        None,
        Some((100, 50, 0, 0.25)),
        Some((None, false)),
    );

    let detail = client.router_request_get("req-1").expect("detail");
    assert_eq!(detail["id"], "req-1");
    assert_eq!(detail["result"], "success");
    assert_eq!(detail["retries"], 0);
    assert_eq!(detail["fallback"], false);
    let attempts = detail["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 1);
    assert_eq!(attempts[0]["seq"], 1);
    assert_eq!(attempts[0]["providerId"], "openrouter");
    assert_eq!(attempts[0]["ok"], true);
    // The workspace store keeps no request payload: the preview is honestly
    // absent instead of fabricated.
    assert_eq!(detail["requestPreview"], serde_json::json!(null));

    let missing = client
        .router_request_get("req-does-not-exist")
        .expect_err("missing request");
    assert!(
        format!("{missing}").contains("durable terminal"),
        "{missing}"
    );
}

#[test]
fn sidecar_attempts_fill_in_when_the_workspace_sink_is_empty() {
    let harness = Harness::new();
    let mut client = harness.client();
    harness.seed_request(
        "req-1",
        "sess-a1b2c3",
        "openrouter",
        "anthropic/claude-sonnet-4.5",
        "FAILED",
        &at_hours_ago(1),
        None,
        Some(&at_hours_ago(1)),
        Some("PROVIDER_RATE_LIMITED"),
        None,
        None,
    );
    // Simulate a router-backed workspace: the sidecar DB has the attempts.
    let connection = rusqlite::Connection::open(&harness.router_db).unwrap();
    connection
        .execute_batch(
            "CREATE TABLE router_requests (request_id TEXT PRIMARY KEY, payload_json TEXT, \
             final_response_json TEXT);
             CREATE TABLE router_attempts (attempt_id TEXT PRIMARY KEY, request_id TEXT NOT NULL, \
             attempt_number INTEGER NOT NULL, generation INTEGER NOT NULL, provider_id TEXT NOT NULL, \
             model_id TEXT NOT NULL, credential_ref TEXT NOT NULL, started_at_utc TEXT NOT NULL, \
             finished_at_utc TEXT, outcome TEXT NOT NULL, error_kind TEXT, usage_json TEXT);",
        )
        .unwrap();
    let started = at_hours_ago(1);
    let finished = Timestamp::now_utc()
        .plus_seconds(-3_500)
        .unwrap()
        .to_rfc3339_utc();
    connection
        .execute(
            "INSERT INTO router_requests(request_id, payload_json) VALUES (?1, ?2)",
            rusqlite::params![
                "req-1",
                r#"{"model_id":"anthropic/claude-sonnet-4.5","session_id":"sess-a1b2c3","messages":[{"role":"user","blocks":[{"type":"text","text":"hello there"}]}]}"#
            ],
        )
        .unwrap();
    for (attempt, provider, model, outcome, error_kind) in [
        (
            1,
            "anthropic",
            "claude-sonnet-4.5",
            "Failed",
            Some("RateLimit"),
        ),
        (2, "openai", "gpt-5.1", "Failed", Some("RateLimit")),
        (
            3,
            "openrouter",
            "anthropic/claude-sonnet-4.5",
            "Completed",
            None,
        ),
    ] {
        connection
            .execute(
                "INSERT INTO router_attempts(attempt_id, request_id, attempt_number, generation, \
                 provider_id, model_id, credential_ref, started_at_utc, finished_at_utc, outcome, \
                 error_kind) VALUES (?1, 'req-1', ?2, 1, ?3, ?4, 'secret://openrouter', ?5, ?6, ?7, ?8)",
                rusqlite::params![
                    format!("att-{attempt}"),
                    attempt,
                    provider,
                    model,
                    started,
                    finished,
                    outcome,
                    error_kind,
                ],
            )
            .unwrap();
    }

    let detail = client.router_request_get("req-1").expect("detail");
    let attempts = detail["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 3);
    assert_eq!(attempts[0]["providerId"], "anthropic");
    assert_eq!(attempts[0]["ok"], false);
    assert_eq!(attempts[0]["errorCode"], "RateLimit");
    assert_eq!(attempts[2]["ok"], true);
    assert_eq!(attempts[2]["credentialAlias"], "openrouter");
    assert_eq!(detail["retries"], 2);
    // A fallback chain switched provider, which is the only signal the router
    // rows carry.
    assert_eq!(detail["fallback"], true);
    assert!(detail["requestPreview"]
        .as_str()
        .unwrap()
        .contains("hello there"));

    let list = client
        .router_requests_list(None, None, None, None, None)
        .expect("list");
    assert_eq!(list[0]["retries"], 2);
    assert_eq!(list[0]["fallback"], true);
}

#[test]
fn health_reads_the_shared_provider_health_store() {
    let harness = Harness::new();
    let mut client = harness.client();
    harness.seed_provider_health("rate_limited");

    let health = client.router_health_get().expect("health");
    assert_eq!(health["status"], "degraded");
    let providers = health["providers"].as_array().unwrap();
    assert_eq!(providers.len(), 1);
    assert_eq!(providers[0]["providerId"], "openrouter");
    assert_eq!(providers[0]["health"], "degraded");
    assert_eq!(providers[0]["checkedAt"], serde_json::json!(123));
    assert_eq!(providers[0]["latencyMs"], serde_json::json!(null));
    assert!(providers[0]["message"]
        .as_str()
        .unwrap()
        .contains("rate limited"));
}

#[test]
fn health_without_any_store_reports_an_honest_unknown() {
    let harness = Harness::new();
    let mut client = harness.client();
    let health = client.router_health_get().expect("health");
    assert_eq!(health["status"], "unknown");
    assert_eq!(health["providers"], serde_json::json!([]));
}

#[test]
fn dashboard_window_is_clamped_by_the_host() {
    let harness = Harness::new();
    let mut client = harness.client();
    let rejected = client
        .router_dashboard_get(Some(0))
        .expect_err("zero window");
    assert!(format!("{rejected}").contains("window_hours"), "{rejected}");
    let wide = client.router_dashboard_get(Some(168)).expect("max window");
    // 168 hourly buckets, all zero, with no rows: an empty registry still
    // reads as unknown.
    assert_eq!(wide["metrics"]["requests"], serde_json::json!(null));
}

#[test]
fn empty_workspace_request_list_is_empty_not_an_error() {
    let harness = Harness::new();
    let mut client = harness.client();
    let rows = client
        .router_requests_list(None, None, None, None, None)
        .expect("list");
    assert_eq!(rows, serde_json::json!([]));
}
