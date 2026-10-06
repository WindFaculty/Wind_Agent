//! P3.1 — the raw model-attempt store is fed by a real runtime turn.
//!
//! `infrastructure/adapters/wind-adapters/tests/model_attempt_store.rs` proves
//! the sink writes rows, but every test there constructs the sink and calls
//! `persist()` itself. That would pass with the production wiring entirely
//! removed — and the wiring is exactly what can rot:
//! `composition/providers.rs:531-545` picks between a sink-bearing and a
//! sink-free instrumentation on `router.is_some()`, so inverting that condition
//! silently stops durable recording while every unit test stays green.
//!
//! So nothing here touches the sink. Each test opens a real [`WindRuntime`] on
//! the offline `scripted` provider, runs a real coding turn through
//! `AgentFacade::coding_task`, drops the runtime, and then opens the SQLite file
//! the runtime left behind.
//!
//! Reading after the drop is deliberate. A row still visible through a live
//! handle proves only that something wrote to an open database; a row readable
//! from a second connection to the file proves it was committed, which is the
//! claim P3.1's gate ("không mất request lặng lẽ") is about. The read-only facade
//! exposes process loss/acknowledgement counters and retained row count; both
//! are reconciled while this fixture is quiescent, before independently reading
//! committed rows after shutdown.
//!
//! Offline by construction, same as the companion P3.2 runtime test: the
//! `scripted` protocol never opens a socket
//! (`wind-adapters/src/providers/scripted.rs`), and `model_route: "in_process"`
//! pins the branch under test explicitly rather than relying on `scripted`
//! being exempt from the standalone-router rule.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use wind_kernel::PrincipalId;
use wind_model::application::ModelAttemptEvent;
use wind_model::domain::{ModelStreamEvent, ProviderError};
use wind_runtime::{
    AgentSettings, CancelToken, CodingOutcome, CommandKind, ConsumeOutcome, CostRoutingSettings,
    GatewayConsumer, GatewaySettings, LoggingMode, ProviderConfig, ProviderInstanceSettings,
    RuntimeOptions, SessionId, WindRuntime,
};

/// `scripted/main` as registered in `config/providers.toml`.
const MODEL: &str = "scripted/main";

/// The `scripted` provider id every durable row must name
/// (`providers.rs` builds the instance with `provider: "scripted"`).
const PROVIDER: &str = "scripted";

/// Rows the runtime writes have to survive this process (`migration 0015`'s
/// PRIMARY KEY is the pair, so a second write of the same attempt is a conflict
/// rather than an update).
const MAX_ATTEMPT: u64 = 512;

#[derive(Default)]
struct Collect;

impl GatewayConsumer for Collect {
    fn on_event(&mut self, _event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError> {
        Ok(ConsumeOutcome::Continue)
    }
}

fn scripted_config(scenario: &str) -> ProviderConfig {
    ProviderConfig {
        config_version: 1,
        default_instance: Some("scripted-main".to_string()),
        instances: vec![ProviderInstanceSettings {
            id: "scripted-main".to_string(),
            provider: PROVIDER.to_string(),
            protocol: "scripted".to_string(),
            endpoint: None,
            credential_ref: None,
            model: MODEL.to_string(),
            scenario: Some(scenario.to_string()),
            fallback_models: Vec::new(),
            connect_timeout_ms: None,
            first_token_timeout_ms: None,
            idle_timeout_ms: None,
            overall_timeout_ms: None,
            max_output_tokens: None,
        }],
        gateway: GatewaySettings::default(),
        agent: AgentSettings {
            model: Some(MODEL.to_string()),
            reserved_output_tokens: 256,
            safety_reserve_tokens: 64,
            context_strategy: "reject".to_string(),
            model_route: "in_process".to_string(),
            product_instruction: None,
            workspace_instruction: None,
        },
        cost: CostRoutingSettings::default(),
        loaded_files: Vec::new(),
    }
}

fn open(workspace: &Path) -> WindRuntime {
    open_with(workspace, "g04-fix-bug")
}

fn open_with(workspace: &Path, scenario: &str) -> WindRuntime {
    let mut options = RuntimeOptions::new(workspace);
    options.logging_mode = LoggingMode::External;
    options.artifact_grace = Some(std::time::Duration::from_millis(0));
    options.provider_config = Some(scripted_config(scenario));
    options.env = Some(BTreeMap::new());
    options.principal_id = Some(PrincipalId::new("prn_p31_persist").unwrap());
    WindRuntime::open(options).expect("runtime opens")
}

fn write_policy(root: &Path) {
    let config = root.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("policy.toml"),
        "version = 1\ndefault_read_only = \"ALLOW\"\ndefault_mutation = \"ALLOW\"\n\
         default_external = \"DENY\"\nhard_deny_outside_workspace = true\n\
         hard_deny_sandbox_unavailable = true\n",
    )
    .unwrap();
}

fn write_fixture(root: &Path) {
    std::fs::write(root.join("bug.txt"), "broken\n").unwrap();
    std::fs::write(
        root.join("check.cmd"),
        "@echo off\r\nfindstr /C:\"fixed\" bug.txt >NUL\r\n\
         if %errorlevel%==0 (exit /b 0) else (exit /b 1)\r\n",
    )
    .unwrap();
}

fn command(
    runtime: &WindRuntime,
    kind: CommandKind,
    payload: BTreeMap<&str, serde_json::Value>,
) -> serde_json::Value {
    let map: serde_json::Map<String, serde_json::Value> = payload
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect();
    let envelope = runtime
        .build_command(kind, map, None)
        .expect("command builds");
    let receipt = runtime.execute(&envelope).expect("command executes");
    receipt.result.unwrap_or(serde_json::Value::Null)
}

fn active_session(runtime: &WindRuntime, workspace: &Path) -> SessionId {
    let resolved = runtime
        .sessions
        .ensure_workspace(workspace)
        .expect("workspace");
    let mut payload = BTreeMap::new();
    payload.insert(
        "workspace_id",
        serde_json::json!(resolved.workspace_id.as_str()),
    );
    payload.insert("mode", serde_json::json!("new"));
    let created = command(runtime, CommandKind::SessionCreate, payload);
    let session_id = SessionId::new(created["session_id"].as_str().unwrap()).unwrap();
    let mut payload = BTreeMap::new();
    payload.insert("session_id", serde_json::json!(session_id.as_str()));
    command(runtime, CommandKind::SessionStart, payload);
    session_id
}

fn verify_ok() -> Option<(String, Vec<String>)> {
    Some((
        "findstr".to_string(),
        vec!["/C:fixed".to_string(), "bug.txt".to_string()],
    ))
}

/// Where the runtime puts its database.
///
/// Three hops, each read rather than recalled: `runtime_root` defaults to
/// `.wind` (`configuration/loader.rs:111`) and a relative root is joined to the
/// workspace (`:222`); `open_storage` hands that to `StoragePaths::resolve`
/// (`composition/repositories.rs:13`); and `database_path()` is
/// `state_dir()/wind.db` (`database/paths.rs:56-62`).
fn database_path(workspace: &Path) -> PathBuf {
    workspace.join(".wind").join("state").join("wind.db")
}

/// `(request_id, request_attempt, model_id, provider_id, latency_ms, outcome)`
type Row = (String, i64, String, String, i64, String);

/// A [`Row`] plus the two columns only the failure arm populates.
type FullRow = (
    String,
    i64,
    String,
    String,
    i64,
    String,
    Option<String>,
    Option<String>,
);

fn read_full_rows(workspace: &Path) -> Vec<FullRow> {
    let connection =
        rusqlite::Connection::open(database_path(workspace)).expect("the file reopens");
    let mut statement = connection
        .prepare(
            "SELECT request_id, request_attempt, model_id, provider_id, latency_ms, outcome, \
             error_kind, failure_phase FROM model_request_attempts \
             ORDER BY recorded_at_ms ASC, request_id ASC, request_attempt ASC",
        )
        .expect("the table is readable");
    statement
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
            ))
        })
        .expect("the query runs")
        .map(|row| row.expect("a whole row"))
        .collect()
}

fn read_rows(workspace: &Path) -> Vec<Row> {
    let path = database_path(workspace);
    assert!(
        path.is_file(),
        "the runtime must leave a database at {path:?}"
    );
    let connection = rusqlite::Connection::open(&path).expect("the file reopens");
    let mut statement = connection
        .prepare(
            "SELECT request_id, request_attempt, model_id, provider_id, latency_ms, outcome \
             FROM model_request_attempts \
             ORDER BY recorded_at_ms ASC, request_id ASC, request_attempt ASC",
        )
        .expect("the table is readable");
    statement
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        })
        .expect("the query runs")
        .map(|row| row.expect("a whole row"))
        .collect()
}

fn count_rows(workspace: &Path) -> u64 {
    let connection =
        rusqlite::Connection::open(database_path(workspace)).expect("the file reopens");
    connection
        .query_row("SELECT COUNT(*) FROM model_request_attempts", [], |row| {
            row.get(0)
        })
        .expect("the table is readable")
}

/// Run one real coding turn; return the raw attempts the runtime reported.
///
/// The turn is asserted to reach a terminal outcome before its attempts are
/// read, because a runtime that made zero model calls would otherwise satisfy
/// every downstream equality with an empty set.
fn run_a_turn(runtime: &WindRuntime, workspace: &Path) -> Vec<ModelAttemptEvent> {
    let session = active_session(runtime, workspace);
    let mut consumer = Collect;
    let cancel = CancelToken::new();
    let outcome = runtime
        .agents
        .coding_task(
            &session,
            "Fix the bug",
            workspace,
            verify_ok(),
            None,
            &mut consumer,
            &cancel,
        )
        .expect("coding task runs");

    assert!(
        matches!(
            outcome.report.outcome,
            CodingOutcome::Completed { .. } | CodingOutcome::Failed { .. }
        ),
        "the turn must reach a terminal outcome for its model calls to count"
    );

    let completeness = runtime.models.model_observability();
    assert!(completeness.durable_sink);
    assert!(completeness.observed_attempts > 0);
    assert_eq!(
        completeness.persisted_attempts,
        completeness.observed_attempts
    );
    assert_eq!(completeness.refused_attempts, 0);
    assert_eq!(completeness.unconfigured_attempts, 0);
    assert_eq!(
        runtime.models.model_attempt_row_count().unwrap(),
        completeness.persisted_attempts
    );

    runtime
        .models
        .model_attempt_events()
        .into_iter()
        .filter(|event| event.model_id == MODEL)
        .collect()
}

/// A real turn leaves durable rows behind, readable after the runtime is gone.
#[test]
fn a_real_turn_leaves_durable_rows_after_the_runtime_closes() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());

    let attempts;
    {
        let runtime = open(dir.path());
        attempts = run_a_turn(&runtime, dir.path());
    }

    assert!(
        !attempts.is_empty(),
        "the turn must have made model calls, or the rows prove nothing"
    );
    assert!(
        (attempts.len() as u64) <= MAX_ATTEMPT,
        "a turn of this size cannot overflow the tail, so a shortfall below is a \
         lost row rather than a dropped event"
    );

    let rows = read_rows(dir.path());
    assert_eq!(
        rows.len(),
        attempts.len(),
        "one durable row per observed attempt: the store must not lose a call the \
         runtime already reported"
    );
}

/// Opening the runtime writes nothing; the rows belong to the turn.
///
/// Without this, `a_real_turn_leaves_durable_rows_after_the_runtime_closes`
/// could in principle pass on rows that construction invented and the turn
/// never persisted. An empty table before the turn is what makes the equality
/// after it about the turn.
#[test]
fn an_unused_runtime_persists_no_attempts() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());

    let events = {
        let runtime = open(dir.path());
        runtime
            .models
            .model_attempt_events()
            .into_iter()
            .filter(|event| event.model_id == MODEL)
            .collect::<Vec<_>>()
    };

    assert!(
        events.is_empty(),
        "a runtime that dispatched nothing must report nothing"
    );
    assert_eq!(
        count_rows(dir.path()),
        0,
        "migrations may create the table, but nothing may put a row in it"
    );
}

/// Every durable row names the request and the provider that served it.
///
/// This is the property that separates "the wiring runs" from "somebody called
/// the sink by hand": a hand-written row would have to invent a request id, and
/// the attempt counter it pairs with is the one the gateway issued.
#[test]
fn a_durable_row_names_the_request_and_the_serving_provider() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());

    let attempts = {
        let runtime = open(dir.path());
        run_a_turn(&runtime, dir.path())
    };
    assert!(!attempts.is_empty());

    let rows = read_rows(dir.path());
    assert_eq!(rows.len(), attempts.len(), "every attempt is on disk");

    let issued: BTreeSet<&str> = attempts
        .iter()
        .map(|event| event.request_id.as_str())
        .collect();
    assert!(
        !issued.is_empty(),
        "the turn must have issued at least one request"
    );

    for (request_id, request_attempt, model_id, provider_id, latency_ms, outcome) in &rows {
        assert!(
            issued.contains(request_id.as_str()),
            "durable request {request_id:?} was never issued by this turn"
        );
        assert_eq!(
            model_id, MODEL,
            "a row must name the model that was asked for"
        );
        assert_eq!(
            provider_id, PROVIDER,
            "the offline scripted provider served every attempt"
        );
        assert!(
            *latency_ms >= 0,
            "latency comes from the dispatch clock and migration 0015 constrains \
             it to >= 0"
        );
        assert!(
            outcome == "success" || outcome == "failure",
            "migration 0015 CHECKs outcome to this closed set, so free text here \
             would mean the row was written by something other than the insert"
        );
        assert!(
            *request_attempt >= 1,
            "migration 0015 CHECKs request_attempt >= 1"
        );
    }

    // The pair is migration 0015's PRIMARY KEY, so a duplicate here means one
    // attempt was written twice rather than that the schema allowed it.
    let keys: BTreeSet<(&str, i64)> = rows
        .iter()
        .map(|(request_id, request_attempt, ..)| (request_id.as_str(), *request_attempt))
        .collect();
    assert_eq!(
        keys.len(),
        rows.len(),
        "(request_id, request_attempt) must be unique across the durable rows"
    );

    // Per request, the durable attempt counters are 1..=n with no gaps — the
    // gateway increments once per dispatched candidate, so a hole means an
    // attempt was dropped between the counter and the row.
    for request_id in issued {
        let seen: Vec<i64> = rows
            .iter()
            .filter(|(id, ..)| id == request_id)
            .map(|(_, request_attempt, ..)| *request_attempt)
            .collect();
        assert_eq!(
            seen,
            (1..=seen.len() as i64).collect::<Vec<_>>(),
            "request {request_id:?} must hold attempts 1..=n with no gap"
        );
    }
}

/// A failed physical attempt is durable, and so is the retry that replaced it.
///
/// `migration 0015` justifies itself on exactly this case (lines 8-11): an
/// attempt the gateway made and abandoned is real work against a real provider
/// and appears in no other table. So the store's most valuable row is the one
/// for an attempt that produced nothing — and it is the row a happy-path test
/// can never produce, because `g04-fix-bug` spends one logical request per model
/// call and every one of them succeeds.
///
/// `g04-fix-bug-retry` resets the connection on the first physical attempt, so
/// `dispatch.rs:60`'s counter reaches 2 inside a single request. Both attempts
/// must land, with the diagnosis attached to the failed one: a bare
/// `outcome = 'failure'` would not say whether the store kept the fact or
/// invented a placeholder.
#[test]
fn a_failed_attempt_and_its_retry_are_both_durable() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());

    let attempts = {
        let runtime = open_with(dir.path(), "g04-fix-bug-retry");
        run_a_turn(&runtime, dir.path())
    };
    assert!(!attempts.is_empty(), "the turn must have made model calls");

    let rows = read_full_rows(dir.path());
    assert_eq!(
        rows.len(),
        attempts.len(),
        "the failed attempt counts as an attempt: a store that dropped it would \
         hold only the successes"
    );

    let retried: Vec<&FullRow> = rows
        .iter()
        .filter(|(request_id, ..)| {
            rows.iter()
                .filter(|(other, ..)| other == request_id)
                .count()
                > 1
        })
        .collect();
    let request_id = retried
        .first()
        .map(|(request_id, ..)| request_id.as_str())
        .expect("the scenario must produce a request with more than one attempt");
    let chain: Vec<&FullRow> = rows.iter().filter(|(id, ..)| id == request_id).collect();

    assert_eq!(
        chain.len(),
        2,
        "one failed attempt and one retry, not {chain:?}"
    );
    assert_eq!(chain[0].1, 1, "the failure is attempt 1");
    assert_eq!(chain[1].1, 2, "the retry is attempt 2, same request");
    assert_eq!(
        chain[0].5, "failure",
        "the reset attempt is a failure, not a success with no output"
    );
    assert_eq!(chain[1].5, "success", "the retry delivered");

    // The diagnosis travels with the failed row. Without these two the store
    // would record THAT an attempt failed but never WHY, which is the whole
    // point of keeping raw facts instead of a counter.
    assert_eq!(
        chain[0].6.as_deref(),
        Some("CONNECTION"),
        "the scripted reset is a connection fault, and its kind must survive \
         (ProviderErrorKind::as_str, domain/error.rs:85)"
    );
    assert_eq!(
        chain[0].7.as_deref(),
        Some("request_sent"),
        "the adapter was called and emitted no stream event"
    );

    // The successful retry carries no failure diagnosis: these columns are
    // NULL, not empty strings, so a reader can tell "nothing went wrong" from
    // "nothing was recorded".
    assert_eq!(chain[1].6, None, "a delivered response has no error kind");
    assert_eq!(
        chain[1].7, None,
        "a delivered response has no failure phase"
    );
}
