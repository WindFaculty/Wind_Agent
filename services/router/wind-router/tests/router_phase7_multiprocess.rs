//! Phase 7 — multi-process integration (ADR-017 §9, `docs/adr/ADR-017-standalone-router-service-and-request-lifecycle.md`).
//!
//! A real `wind-router` **process** (the compiled binary) is started on an
//! ephemeral loopback port with a file-backed SQLite store. Independent client
//! threads then speak the REST/SSE contract to it:
//!
//! 1. `many_clients_share_one_router_process` — several concurrent clients,
//!    each with its own session, all served by one router instance.
//! 2. `router_restart_recovers_a_committed_in_flight_request` — kill the router
//!    after commitment; a fresh process recovers the database, marks the
//!    in-flight attempt `UnknownOutcome` and fails the request `Interrupted`.
//! 3. `clients_survive_a_router_kill_and_restart` — clients keep submitting
//!    across a kill/restart; every logical request ends with exactly one
//!    consistent terminal outcome and no duplicate results.
//! 4. `host_death_while_router_completes_keeps_one_logical_request` — the host
//!    process is killed mid-stream, the router finishes the logical request on
//!    its own, and a reopened host replays the same request without a second
//!    physical attempt (WA01 B06 / S02).
//!
//! These are `#[test]` (synchronous) so process control and the blocking
//! `RouterAdmin` client compose naturally.

#![allow(clippy::result_large_err)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use wind_kernel::{SessionId, TurnId};
use wind_model::domain::{
    ChatMessage, ChatRole, ContentBlock, GenerationOptions, ModelStreamEvent, ProviderErrorKind,
    RequestTimeouts,
};
use wind_router::{
    CreateRequest, RequestBudget, RequestState, RouterAdmin, SseControl, ATTEMPT_UNKNOWN,
};

const TEXT_BASIC: &str = "Hello from WindAgent";

// ---------------------------------------------------------------------------
// Process harness
// ---------------------------------------------------------------------------

fn router_binary() -> PathBuf {
    if let Some(path) = option_env!("CARGO_BIN_EXE_wind-router") {
        return PathBuf::from(path);
    }
    if let Some(path) = option_env!("CARGO_BIN_EXE_wind_router") {
        return PathBuf::from(path);
    }
    let mut dir = std::env::current_exe().expect("test executable path");
    dir.pop();
    if dir.ends_with("deps") {
        dir.pop();
    }
    dir.join(format!("wind-router{}", std::env::consts::EXE_SUFFIX))
}

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().expect("local addr").port()
}

/// One real router process plus the info needed to reach and restart it.
struct ChildRouter {
    child: Option<Child>,
    base_url: String,
    token: String,
    port: u16,
    db: PathBuf,
    scenario: String,
}

impl ChildRouter {
    /// Start a router process, retrying bind/health failures on fresh ports.
    fn spawn(db: &Path, scenario: &str) -> Self {
        let mut last = String::from("never attempted");
        for _ in 0..5 {
            let port = free_port();
            let mut router = Self::spawn_at(db, scenario, port);
            match router.wait_healthy() {
                Ok(()) => return router,
                Err(error) => {
                    last = error;
                    router.kill();
                }
            }
        }
        panic!("wind-router never became healthy: {last}");
    }

    fn spawn_at(db: &Path, scenario: &str, port: u16) -> Self {
        let token = format!("p7-proc-{}", std::process::id());
        let child = Command::new(router_binary())
            .env("WIND_ROUTER_ADDR", format!("127.0.0.1:{port}"))
            .env("WIND_ROUTER_TOKEN", &token)
            .env("WIND_ROUTER_DB", db)
            .env("WIND_ROUTER_SCENARIO", scenario)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn wind-router process");
        Self {
            child: Some(child),
            base_url: format!("http://127.0.0.1:{port}"),
            token,
            port,
            db: db.to_path_buf(),
            scenario: scenario.to_string(),
        }
    }

    fn admin(&self) -> RouterAdmin {
        RouterAdmin::new(self.base_url.clone(), Some(self.token.clone())).expect("admin client")
    }

    fn wait_healthy(&self) -> Result<(), String> {
        let admin = self.admin();
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if matches!(admin.health_live(), Ok(true)) && matches!(admin.health_ready(), Ok(true)) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Err(format!("{} did not become healthy", self.base_url))
    }

    fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn restart(&mut self) {
        self.kill();
        let mut restarted = Self::spawn_at(&self.db, &self.scenario, self.port);
        restarted
            .wait_healthy()
            .expect("restarted router is healthy");
        // Take the handle so the temporary harness does not kill the new child.
        self.child = restarted.child.take();
    }
}

impl Drop for ChildRouter {
    fn drop(&mut self) {
        self.kill();
    }
}

fn create_request(
    request_id: &str,
    idempotency_key: &str,
    session_id: &str,
    time_budget_ms: Option<u64>,
) -> CreateRequest {
    CreateRequest {
        request_id: request_id.to_string(),
        session_id: SessionId::new(session_id).unwrap(),
        turn_id: TurnId::new("trn_phase7_proc").unwrap(),
        idempotency_key: idempotency_key.to_string(),
        payload_hash: String::new(),
        model_id: "scripted/main".to_string(),
        provider_id: None,
        messages: vec![ChatMessage {
            role: ChatRole::User,
            blocks: vec![ContentBlock::Text {
                text: "process integration".to_string(),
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
        correlation_id: "corr_phase7_proc".to_string(),
    }
    .with_computed_hash()
}

fn wait_terminal(
    admin: &RouterAdmin,
    request_id: &str,
    timeout: Duration,
) -> wind_router::RequestStatusResponse {
    let deadline = Instant::now() + timeout;
    loop {
        match admin.status(request_id) {
            Ok(status) if status.state.is_terminal() => return status,
            Ok(status) => assert!(
                Instant::now() < deadline,
                "request {request_id} never reached terminal (state={:?})",
                status.state
            ),
            Err(error) => assert!(
                Instant::now() < deadline,
                "status query for {request_id} failed: {error}"
            ),
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Submit resiliently across a router outage (idempotent replay after restart).
fn submit_resilient(
    admin: &RouterAdmin,
    create: &CreateRequest,
    timeout: Duration,
) -> wind_router::RequestStatusResponse {
    let deadline = Instant::now() + timeout;
    loop {
        match admin.submit(create) {
            Ok(status) => return status,
            Err(error) => {
                assert!(
                    Instant::now() < deadline,
                    "submit for {} never succeeded: {error}",
                    create.request_id
                );
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

fn stream_text(admin: &RouterAdmin, request_id: &str) -> String {
    let mut text = String::new();
    admin
        .stream_events(request_id, 0, |_seq, event| {
            if let ModelStreamEvent::TextDelta { text: delta } = event {
                text.push_str(delta);
            }
            SseControl::Continue
        })
        .expect("stream to terminal");
    text
}

// ---------------------------------------------------------------------------
// 1. Many clients share one router process
// ---------------------------------------------------------------------------

#[test]
fn many_clients_share_one_router_process() {
    let dir = tempfile::tempdir().unwrap();
    let router = ChildRouter::spawn(&dir.path().join("router.db"), "text-basic");

    const CLIENTS: u32 = 4;
    const PER_CLIENT: u32 = 8;

    let mut handles = Vec::new();
    for client_index in 0..CLIENTS {
        let base_url = router.base_url.clone();
        let token = router.token.clone();
        handles.push(std::thread::spawn(move || {
            let admin = RouterAdmin::new(base_url, Some(token)).expect("admin client");
            let session = format!("ses_proc_{client_index}");
            for request_index in 0..PER_CLIENT {
                let request_id = format!("mreq_proc_{client_index}_{request_index}");
                let create = create_request(
                    &request_id,
                    &format!("idem-proc-{client_index}-{request_index}"),
                    &session,
                    Some(15_000),
                );
                let admitted = admin.submit(&create).expect("submit");
                assert_eq!(admitted.request_id, request_id);
                let text = stream_text(&admin, &request_id);
                assert_eq!(text, TEXT_BASIC);
                let terminal = admin.status(&request_id).expect("status");
                assert_eq!(terminal.state, RequestState::Succeeded);
                assert_eq!(terminal.attempts_count, 1);
            }
        }));
    }
    for handle in handles {
        handle.join().expect("client thread panicked");
    }

    let admin = router.admin();
    let listed = admin.list(200).expect("list requests");
    let expected = (CLIENTS * PER_CLIENT) as usize;
    assert!(listed.len() >= expected, "expected {expected} requests");
    let unique: std::collections::HashSet<&str> = listed
        .iter()
        .map(|entry| entry.request_id.as_str())
        .collect();
    assert_eq!(unique.len(), listed.len(), "no duplicate logical requests");
    assert!(listed
        .iter()
        .all(|entry| entry.state == RequestState::Succeeded));
}

// ---------------------------------------------------------------------------
// 2. Kill the router after commitment; a fresh process recovers the database
// ---------------------------------------------------------------------------

#[test]
fn router_restart_recovers_a_committed_in_flight_request() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    // An unknown scenario id falls back to `ScriptedScenario::slow`: one visible
    // chunk, then a long cancellable sleep, which commits and then stalls.
    let mut router = ChildRouter::spawn(&db, "phase7-slow");
    let request_id = "mreq_proc_committed";

    let create = create_request(
        request_id,
        "idem-proc-committed",
        "ses_proc_committed",
        Some(60_000),
    );
    router.admin().submit(&create).expect("submit");

    // Wait until the commitment barrier is durably crossed, then crash.
    let admin = router.admin();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let status = admin.status(request_id).expect("status");
        if status.committed {
            break;
        }
        assert!(Instant::now() < deadline, "request never committed");
        std::thread::sleep(Duration::from_millis(25));
    }
    router.kill();

    router.restart();
    let restarted = router.admin();
    let terminal = wait_terminal(&restarted, request_id, Duration::from_secs(10));
    assert_eq!(terminal.state, RequestState::Failed);
    assert!(
        terminal.final_response.is_none(),
        "a committed crash is never stitched into a response"
    );
    assert_eq!(
        terminal.error.as_ref().map(|error| error.kind),
        Some(ProviderErrorKind::StreamInterrupted)
    );

    let store = wind_router::RequestStore::open(&db).expect("open the recovered store");
    let attempts = store.attempts_for(request_id).expect("attempts");
    assert_eq!(attempts.len(), 1);
    assert_eq!(attempts[0].outcome, ATTEMPT_UNKNOWN);

    // Replaying the same logical request resolves to the recovered outcome and
    // never opens a new attempt.
    let replay = restarted.submit(&create).expect("idempotent replay");
    assert_eq!(replay.state, RequestState::Failed);
    assert_eq!(replay.attempts_count, 1);
}

// ---------------------------------------------------------------------------
// 3. Clients survive a router kill/restart with one consistent outcome each
// ---------------------------------------------------------------------------

#[test]
fn clients_survive_a_router_kill_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let mut router = ChildRouter::spawn(&db, "text-basic");
    let base_url = router.base_url.clone();
    let token = router.token.clone();

    const CLIENTS: u32 = 3;
    const PER_CLIENT: u32 = 6;

    let mut handles = Vec::new();
    for client_index in 0..CLIENTS {
        let base_url = base_url.clone();
        let token = token.clone();
        handles.push(std::thread::spawn(move || {
            let admin = RouterAdmin::new(base_url, Some(token)).expect("admin client");
            let session = format!("ses_kill_{client_index}");
            let mut outcomes = Vec::new();
            for request_index in 0..PER_CLIENT {
                let request_id = format!("mreq_kill_{client_index}_{request_index}");
                let create = create_request(
                    &request_id,
                    &format!("idem-kill-{client_index}-{request_index}"),
                    &session,
                    Some(20_000),
                );
                submit_resilient(&admin, &create, Duration::from_secs(25));
                let terminal = wait_terminal(&admin, &request_id, Duration::from_secs(25));
                outcomes.push((request_id, terminal.state, terminal.attempts_count));
                // Spread submissions so the kill lands mid-flight.
                std::thread::sleep(Duration::from_millis(30));
            }
            outcomes
        }));
    }

    // Kill the router while the clients are actively submitting, then restart.
    std::thread::sleep(Duration::from_millis(120));
    router.restart();

    let mut all = Vec::new();
    for handle in handles {
        all.extend(handle.join().expect("client thread panicked"));
    }
    assert_eq!(all.len() as u32, CLIENTS * PER_CLIENT);

    let admin = router.admin();
    for (request_id, state, attempts) in &all {
        assert!(
            matches!(state, RequestState::Succeeded | RequestState::Failed),
            "{request_id} ended in an unexpected state {state:?}"
        );
        assert!(*attempts >= 1);
        let current = admin.status(request_id).expect("status");
        assert_eq!(current.state, *state, "{request_id} outcome flipped");
        if current.state == RequestState::Failed {
            assert_eq!(
                current.error.as_ref().map(|error| error.kind),
                Some(ProviderErrorKind::StreamInterrupted),
                "a failed request may only be interrupted, never a generic error"
            );
            assert!(current.final_response.is_none());
        }
        // Exactly one committed outcome per request: the durable state is
        // reachable and stable on every read.
        assert!(current.state.is_terminal());
    }

    // No request may permanently disappear.
    let listed = admin.list(200).expect("list requests");
    let ids: std::collections::HashSet<&str> = listed
        .iter()
        .map(|entry| entry.request_id.as_str())
        .collect();
    for (request_id, _, _) in &all {
        assert!(ids.contains(request_id.as_str()), "lost {request_id}");
    }
}

// ---------------------------------------------------------------------------
// 4. Host dies mid-stream; the router completes and a reopened host replays
// ---------------------------------------------------------------------------

/// Child-host workload for the interleaving test below. It only acts when the
/// parent passes the endpoint through the environment, so a normal test run
/// leaves it as a no-op.
#[test]
fn child_host_submits_and_stays_attached() {
    let Ok(base_url) = std::env::var("WIND_P7_CHILD_BASE_URL") else {
        return;
    };
    let token = std::env::var("WIND_P7_CHILD_TOKEN").expect("child token");
    let request_id = std::env::var("WIND_P7_CHILD_REQUEST_ID").expect("child request id");
    let marker = std::env::var("WIND_P7_CHILD_MARKER").expect("child marker");
    let admin = RouterAdmin::new(base_url, Some(token)).expect("child admin client");
    let create = create_request(
        &request_id,
        "idem-host-death",
        "ses_host_death",
        Some(60_000),
    );
    admin.submit(&create).expect("child submit");
    std::fs::write(&marker, b"admitted").expect("write marker");
    // Stay attached like a live host; the parent kills this process abruptly.
    let _ = admin.stream_events(&request_id, 0, |_seq, _event| SseControl::Continue);
}

#[test]
fn host_death_while_router_completes_keeps_one_logical_request() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    // `text-pause` holds a visible chunk, then sleeps before the final chunk:
    // the host kill lands while the router is still streaming the same attempt.
    let router = ChildRouter::spawn(&db, "text-pause");
    let admin = router.admin();
    let request_id = "mreq_proc_host_death";
    let create = create_request(
        request_id,
        "idem-host-death",
        "ses_host_death",
        Some(60_000),
    );

    let marker = dir.path().join("child-admitted");
    let exe = std::env::current_exe().expect("test executable");
    let mut child = Command::new(exe)
        .args([
            "--exact",
            "child_host_submits_and_stays_attached",
            "--nocapture",
        ])
        .env("WIND_P7_CHILD_BASE_URL", &router.base_url)
        .env("WIND_P7_CHILD_TOKEN", &router.token)
        .env("WIND_P7_CHILD_REQUEST_ID", request_id)
        .env("WIND_P7_CHILD_MARKER", marker.display().to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn child host process");

    // Wait until the host admitted the request and the router opened its one
    // physical attempt, then kill the host abruptly.
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let admitted = marker.exists();
        let dispatched = admin
            .status(request_id)
            .map(|status| status.attempts_count >= 1)
            .unwrap_or(false);
        if admitted && dispatched {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "child host never admitted/dispatched the request"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    child.kill().expect("kill child host");
    let _ = child.wait();

    // The router finishes the logical request on its own: exactly one physical
    // attempt and one committed outcome.
    let terminal = wait_terminal(&admin, request_id, Duration::from_secs(20));
    assert_eq!(terminal.state, RequestState::Succeeded);
    assert_eq!(terminal.attempts_count, 1, "no replay after the host died");

    // A reopened host replays the same logical request by idempotency: same
    // outcome, still no second attempt.
    let replay = admin.submit(&create).expect("idempotent replay");
    assert_eq!(replay.state, RequestState::Succeeded);
    assert_eq!(replay.attempts_count, 1, "the replay must not re-dispatch");

    // Re-attaching from sequence 0 replays the committed history exactly once.
    let mut deltas = 0u32;
    let mut text = String::new();
    admin
        .stream_events(request_id, 0, |_seq, event| {
            if let ModelStreamEvent::TextDelta { text: delta } = event {
                deltas += 1;
                text.push_str(delta);
            }
            SseControl::Continue
        })
        .expect("replay committed events");
    assert_eq!(text, "ABC", "the committed response is replayed intact");
    assert_eq!(deltas, 3, "no event may be duplicated by the replay");

    let listed = admin.list(200).expect("list requests");
    let matching = listed
        .iter()
        .filter(|entry| entry.request_id == request_id)
        .count();
    assert_eq!(matching, 1, "exactly one logical request must exist");
}
