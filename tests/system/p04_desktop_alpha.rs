//! P04 — desktop coding alpha acceptance.
//!
//! The tests drive the real [`AppCore`] (the exact code behind the Tauri
//! commands) against a real `wind-host` process over the named pipe:
//!
//! * A01 onboarding probes the real machine and writes a credential reference;
//! * A03 the renderer can die while a task runs: the host keeps the task, a
//!   reopened app sees the same single task and the same operation;
//! * A04 a host restart changes the generation and forces a resnapshot;
//! * A05 an execution waiting on provider quota keeps health/cancel responsive
//!   and cancels to a terminal state;
//! * A06 an unresolvable credential is surfaced as a failure, never completed.
//!
//! Fault injection replaces the provider HTTP response (a bounded local 429
//! server); the process, pipe, persistence and cancellation paths are the
//! production ones. The live model run (A02) is `#[ignore]`d and executed
//! during acceptance with the OS-store credential.

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

use wind_desktop::DependencyId;
use wind_desktop_app::{AppCore, DEFAULT_LIVE_MODEL};

static COUNTER: AtomicU64 = AtomicU64::new(0);
static ENV_ONCE: Once = Once::new();

/// Environment variable the fault profiles resolve their credential from.
const FAULT_KEY_VAR: &str = "WIND_P04_FAULT_KEY";
const FAULT_KEY_VALUE: &str = "p04-fault-injection-key";
const MAX_RETRY_ATTEMPTS: u32 = 5;
const FAULT_ROUTER_MODEL: &str = "openrouter/stealth/union-alpha";

fn ensure_fault_env() {
    ENV_ONCE.call_once(|| {
        std::env::set_var(FAULT_KEY_VAR, FAULT_KEY_VALUE);
    });
}

fn unique_pipe(label: &str) -> String {
    format!(
        "p04-{label}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    )
}

/// A tiny workspace with one broken file and a deterministic verifier.
fn fixture_workspace() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("config")).unwrap();
    fs::write(dir.path().join("bug.txt"), "broken\n").unwrap();
    fs::write(
        dir.path().join("check.cmd"),
        "@echo off\r\nfindstr /x /c:\"fixed\" bug.txt >nul\r\nif errorlevel 1 (echo bug.txt is not fixed & exit /b 1)\r\necho bug.txt is fixed\r\nexit /b 0\r\n",
    )
    .unwrap();
    dir
}

/// Provider profile that points the openrouter protocol at a local fault
/// server. `credential_ref` is either an environment reference (fault tests)
/// or a `secret://` name that does not exist (A06).
fn write_fault_profile(
    workspace: &Path,
    endpoint: &str,
    credential_ref: &str,
    retry_max_attempts: u32,
) {
    write_fault_profile_for_model(
        workspace,
        endpoint,
        credential_ref,
        retry_max_attempts,
        DEFAULT_LIVE_MODEL,
    );
}

fn write_fault_profile_for_model(
    workspace: &Path,
    endpoint: &str,
    credential_ref: &str,
    retry_max_attempts: u32,
    model: &str,
) {
    fs::write(
        workspace.join("config/providers.toml"),
        format!(
            r#"config_version = 1

[gateway]
max_concurrent_requests = 1
max_request_duration_ms = 120000
max_input_tokens = 8000
max_output_tokens = 1024
retry_max_attempts = {retry_max_attempts}
fallback_enabled = false
buffer_events = 64

[agent]
model = "{model}"
reserved_output_tokens = 512
safety_reserve_tokens = 64
context_strategy = "reject"

[[instance]]
id = "fault"
provider = "openrouter"
protocol = "openrouter"
endpoint = "{endpoint}"
credential_ref = "{credential_ref}"
model = "{model}"
connect_timeout_ms = 5000
first_token_timeout_ms = 10000
idle_timeout_ms = 10000
overall_timeout_ms = 120000
"#
        ),
    )
    .unwrap();
}

/// Configure the standalone production router to use the same bounded fault
/// endpoint so A05 exercises the router progress channel, not gateway guesses.
fn write_fault_router_config(workspace: &Path, endpoint: &str, credential_ref: &str, model: &str) {
    let config = serde_json::json!({
        "service": {
            "timeouts": {
                "attempt_timeout_ms": 15000,
                "first_meaningful_event_timeout_ms": 8000,
                "stream_idle_timeout_ms": 8000,
                "transport_cleanup_grace_ms": 1000,
                "min_viable_attempt_budget_ms": 100
            },
            "dispatch": {
                "max_total_attempts": 5,
                "max_attempts_per_key": 5,
                "max_transport_slots": 2,
                "max_pending_requests": 16,
                "retry_max_attempts": 2,
                "retry_base_backoff_ms": 8000,
                "retry_max_backoff_ms": 8000
            }
        },
        "providers": [{
            "id": "p04-fault-provider",
            "provider": "openrouter",
            "protocol": "openrouter",
            "endpoint": endpoint,
            "credential_ref": credential_ref,
            "model": model,
            "connect_timeout_ms": 5000,
            "first_token_timeout_ms": 8000,
            "idle_timeout_ms": 8000,
            "overall_timeout_ms": 15000,
            "max_output_tokens": 128
        }],
        "credentials": [{
            "credential_id": "p04-fault-credential",
            "secret_ref": credential_ref,
            "provider_id": "openrouter",
            "quota_group": "openrouter:p04-fault",
            "concurrency_limit": 1
        }],
        "quota": {
            "default_rate_limit_cooldown_ms": 30000,
            "max_rate_limit_cooldown_ms": 30000,
            "auth_quarantine_ms": 60000,
            "probe_lease_ms": 5000
        },
        "access": {"mode": "free_only", "unknown_model_policy": "deny"}
    });
    fs::write(
        workspace.join("config").join("router.json"),
        serde_json::to_vec_pretty(&config).unwrap(),
    )
    .unwrap();
}

/// A bounded local HTTP server that answers every request with 429 and a
/// `Retry-After` hint — the production provider path sees a rate-limited
/// upstream, exactly the quota-wait window A05 needs.
struct FaultServer {
    endpoint: String,
    stop: Arc<AtomicBool>,
    requests: Arc<AtomicU64>,
}

impl FaultServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(AtomicU64::new(0));
        let flag = Arc::clone(&stop);
        let request_count = Arc::clone(&requests);
        std::thread::spawn(move || {
            while !flag.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        request_count.fetch_add(1, Ordering::SeqCst);
                        std::thread::spawn(move || respond_rate_limited(stream));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            endpoint: format!("http://127.0.0.1:{port}/api/v1"),
            stop,
            requests,
        }
    }

    fn requests_received(&self) -> u64 {
        self.requests.load(Ordering::SeqCst)
    }
}

impl Drop for FaultServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn respond_rate_limited(mut stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut request = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let read = match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(read) => read,
        };
        request.extend_from_slice(&chunk[..read]);
        if let Some(index) = request.windows(4).position(|window| window == b"\r\n\r\n") {
            break index + 4;
        }
        if request.len() > 1024 * 1024 {
            return;
        }
    };
    let headers = String::from_utf8_lossy(&request[..header_end]);
    let content_length = headers
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    while request.len() < header_end + content_length {
        let read = match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(read) => read,
        };
        request.extend_from_slice(&chunk[..read]);
    }
    let body = r#"{"error":{"message":"rate limited by fault server","type":"rate_limit_error","code":429}}"#;
    let response = format!(
        "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nRetry-After: 30\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn open_core(base: &Path, pipe: &str, workspace: &Path) -> AppCore {
    let mut core =
        AppCore::open_with_pipe("stable", Some(base.to_path_buf()), Some(pipe.to_string()))
            .unwrap();
    core.set_workspace(workspace).unwrap();
    core
}

fn wait_until(timeout: Duration, mut predicate: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if predicate() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    predicate()
}

/// Stop a host by pid for test cleanup. Only used for a pid this test observed
/// from its own host spawn.
fn kill_pid(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/F"])
        .output();
}

// ---------------------------------------------------------------------------
// P04-A01 — onboarding: real probe, credential reference, host start
// ---------------------------------------------------------------------------

#[test]
fn p04_a01_onboarding_probes_the_machine_and_writes_a_credential_reference() {
    let base = tempfile::tempdir().unwrap();
    let workspace = fixture_workspace();
    let pipe = unique_pipe("a01");
    let mut core = open_core(base.path(), &pipe, workspace.path());

    let snapshot = core.onboarding().unwrap();
    assert!(snapshot.workspace_valid, "workspace must be accepted");
    assert_eq!(
        snapshot.state, "OFFLINE",
        "without a host the onboarding must be OFFLINE, not ready"
    );
    // The probe is the real machine probe: the toolchain that builds this test
    // must be detected.
    assert!(snapshot.dependencies.is_detected(DependencyId::Rust));
    assert!(snapshot.dependencies.is_detected(DependencyId::Git));

    // The provider profile is a reference, never a key.
    let profile = core.write_provider_profile(true).unwrap();
    let text = fs::read_to_string(&profile).unwrap();
    assert!(text.contains("secret://openrouter"));
    assert!(!text.contains("sk-"));
    assert!(text.contains("nex-agi/nex-n2.5-mini:free"));

    let status = core.ensure_host().unwrap();
    assert!(status.reachable, "host must become reachable: {status:?}");
    let snapshot = core.onboarding().unwrap();
    assert!(snapshot.host.reachable);
    assert!(
        matches!(snapshot.state.as_str(), "EMPTY" | "READY"),
        "after the host starts the only remaining blocker is the credential: {}",
        snapshot.state
    );

    let stopped = core.stop_host().unwrap();
    assert!(stopped);
}

// ---------------------------------------------------------------------------
// P04-A03 — renderer death keeps the task; reopen does not duplicate it
// ---------------------------------------------------------------------------

#[test]
fn p04_a03_renderer_death_keeps_the_task_and_reopen_does_not_duplicate_it() {
    ensure_fault_env();
    let base = tempfile::tempdir().unwrap();
    let workspace = fixture_workspace();
    let fault = FaultServer::start();
    write_fault_profile(
        workspace.path(),
        &fault.endpoint,
        &format!("env://{FAULT_KEY_VAR}"),
        MAX_RETRY_ATTEMPTS,
    );
    let pipe = unique_pipe("a03");

    let mut core = open_core(base.path(), &pipe, workspace.path());
    let acceptance = core
        .accept_mission(
            "Replace the contents of bug.txt with fixed using the file tools.",
            Some(("findstr", &["/C:fixed", "bug.txt"])),
        )
        .unwrap();
    let operation = acceptance.operation_id.clone();
    assert!(
        !operation.is_empty(),
        "a coding goal must be durably accepted"
    );
    let task_id = acceptance.session_id.clone();

    // The renderer dies here. The host is an independent process and must keep
    // the accepted execution.
    drop(core);

    let mut reopened = AppCore::open_with_pipe(
        "stable",
        Some(base.path().to_path_buf()),
        Some(pipe.clone()),
    )
    .unwrap();
    let tasks = reopened.list_tasks().unwrap();
    assert_eq!(tasks.len(), 1, "reopening must not create a second task");
    assert_eq!(tasks[0].session_id, task_id);
    assert_eq!(
        reopened.operation_for_task(&task_id).as_deref(),
        Some(operation.as_str()),
        "the app journal must point at the same durable operation"
    );

    let view = reopened.poll_operation(&operation).unwrap();
    assert_eq!(view.operation_id, operation);
    assert!(
        view.active || view.terminal,
        "the execution must still be observable after the renderer died"
    );

    let cancelled = reopened.cancel_operation(&operation).unwrap();
    assert!(
        cancelled.cancel_requested || cancelled.terminal,
        "cancel must be acknowledged or terminal: {cancelled:?}"
    );
    let terminal = wait_until(Duration::from_secs(30), || {
        reopened
            .poll_operation(&operation)
            .map(|view| view.terminal)
            .unwrap_or(false)
    });
    assert!(
        terminal,
        "a cancelled execution must reach a terminal state"
    );

    // Cleanup: the host was spawned by the core that died.
    if let Some(pid) = reopened.settings().host_pid {
        kill_pid(pid);
    }
}

// ---------------------------------------------------------------------------
// P04-A04 — host restart while the app is open forces a resnapshot
// ---------------------------------------------------------------------------

#[test]
fn p04_a04_host_restart_changes_the_generation_and_forces_a_resnapshot() {
    ensure_fault_env();
    let base = tempfile::tempdir().unwrap();
    let workspace = fixture_workspace();
    let fault = FaultServer::start();
    write_fault_profile(
        workspace.path(),
        &fault.endpoint,
        &format!("env://{FAULT_KEY_VAR}"),
        MAX_RETRY_ATTEMPTS,
    );
    let pipe = unique_pipe("a04");

    let mut core = open_core(base.path(), &pipe, workspace.path());
    let acceptance = core
        .accept_mission(
            "Fix bug.txt with the file tools.",
            Some(("findstr", &["/C:fixed", "bug.txt"])),
        )
        .unwrap();
    let task_id = acceptance.session_id.clone();
    let operation = acceptance.operation_id.clone();

    let first = core.open_run(&task_id).unwrap();
    assert_eq!(first.task.session_id, task_id);
    let generation_before = core.host_status().generation.expect("generation");

    // Restart the host: stop the managed process and start a fresh one.
    assert!(core.stop_host().unwrap());
    let status = core.ensure_host().unwrap();
    let generation_after = status.generation.expect("generation");
    assert_ne!(
        generation_before, generation_after,
        "a restarted host must present a new generation"
    );

    // The UI must resnapshot instead of keeping stale progress.
    let poll = core.poll_run(&task_id).unwrap();
    assert!(
        poll.resnapshot_required,
        "a fresh run view after a host restart must come from a new snapshot: {poll:?}"
    );
    assert!(!poll.note.is_empty());

    // The accepted execution is quarantined, never silently replayed.
    let view = core.poll_operation(&operation).unwrap();
    assert!(
        view.terminal,
        "an execution interrupted by a host restart must be terminal/quarantined"
    );

    assert!(core.stop_host().unwrap());
}

// ---------------------------------------------------------------------------
// P04-A05 — quota wait keeps health/cancel responsive and cancels cleanly
// ---------------------------------------------------------------------------

#[test]
fn p04_a05_quota_wait_stays_cancellable_from_the_app() {
    ensure_fault_env();
    let base = tempfile::tempdir().unwrap();
    let workspace = fixture_workspace();
    let fault = FaultServer::start();
    write_fault_profile_for_model(
        workspace.path(),
        &fault.endpoint,
        &format!("env://{FAULT_KEY_VAR}"),
        MAX_RETRY_ATTEMPTS,
        FAULT_ROUTER_MODEL,
    );
    write_fault_router_config(
        workspace.path(),
        &fault.endpoint,
        &format!("env://{FAULT_KEY_VAR}"),
        FAULT_ROUTER_MODEL,
    );
    let pipe = unique_pipe("a05");

    let mut core = open_core(base.path(), &pipe, workspace.path());
    let acceptance = core
        .accept_mission(
            "Fix bug.txt with the file tools.",
            Some(("findstr", &["/C:fixed", "bug.txt"])),
        )
        .unwrap();
    let operation = acceptance.operation_id.clone();

    // Observe an actual provider request before claiming that quota recovery
    // has been exercised. A nonterminal operation alone is not evidence of a
    // 429: it may still be queued before the worker starts.
    let rate_limited = wait_until(Duration::from_secs(20), || fault.requests_received() > 0);
    if !rate_limited {
        let operation_view = core.poll_operation(&operation).ok();
        let diagnostics = core.diagnostic_export().ok();
        let router_pid = core.router_status().pid;
        let _ = core.stop_host();
        if let Some(pid) = router_pid {
            kill_pid(pid);
        }
        panic!(
            "the production provider path must reach the fault server; operation={operation_view:?}; host_log={:?}",
            diagnostics.map(|bundle| bundle.host_log_tail)
        );
    }
    let cooldown_reported = wait_until(Duration::from_secs(5), || {
        core.poll_operation(&operation)
            .ok()
            .and_then(|view| view.router_progress)
            .is_some_and(|progress| progress.state == "COOLING_DOWN")
    });
    let progress_snapshot = core.poll_operation(&operation).ok();
    let host_log = fs::read_to_string(base.path().join("logs/wind-host.err.log"))
        .unwrap_or_else(|error| format!("unavailable: {error}"));
    let router_log = fs::read_to_string(base.path().join("logs/wind-router.err.log"))
        .unwrap_or_else(|error| format!("unavailable: {error}"));
    if !cooldown_reported {
        let router_pid = core.router_status().pid;
        let _ = core.stop_host();
        if let Some(pid) = router_pid {
            kill_pid(pid);
        }
    }
    assert!(
        cooldown_reported,
        "the host/router progress observer must report the real provider cooldown; \
         operation={progress_snapshot:?}; router={:?}; fault_requests={}; \
         host_log={host_log}; router_log={router_log}",
        core.router_status(),
        fault.requests_received()
    );
    let pending = core.poll_operation(&operation).unwrap();
    assert!(
        pending.active,
        "the operation must remain active during retry"
    );
    assert!(!pending.terminal);
    let progress = pending
        .router_progress
        .as_ref()
        .expect("the active operation reports the router progress");
    assert_eq!(progress.state, "COOLING_DOWN");
    assert!(progress.retry_after_ms.is_some());
    assert!(pending.note.contains("provider availability"));

    // Health stays responsive while the request waits (P01/P02 invariant).
    let started = Instant::now();
    let health = core.health().unwrap();
    assert!(!health.status.is_empty());
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "health must answer while a request waits"
    );

    // Cancel from the app: the durable acknowledgement is immediate and the
    // execution reaches a terminal state instead of hanging.
    let cancelled = core.cancel_operation(&operation).unwrap();
    assert!(cancelled.cancel_requested || cancelled.terminal);
    let terminal = wait_until(Duration::from_secs(30), || {
        core.poll_operation(&operation)
            .map(|view| view.terminal)
            .unwrap_or(false)
    });
    assert!(terminal, "cancel must terminate the waiting execution");
    let final_view = core.poll_operation(&operation).unwrap();
    assert_eq!(final_view.state, "CANCELLED");

    let router_pid = core.router_status().pid;
    assert!(core.stop_host().unwrap());
    if let Some(pid) = router_pid {
        kill_pid(pid);
    }
}

// ---------------------------------------------------------------------------
// P04-A06 — invalid credential is surfaced, never completed
// ---------------------------------------------------------------------------

#[test]
fn p04_a06_an_unresolvable_credential_fails_without_a_false_completion() {
    let base = tempfile::tempdir().unwrap();
    let workspace = fixture_workspace();
    // `secret://` has no environment fallback (P02): this reference cannot
    // resolve, and the endpoint is a closed port so no provider is reachable.
    write_fault_profile(
        workspace.path(),
        "http://127.0.0.1:9/api/v1",
        "secret://p04-missing-credential",
        1,
    );
    let pipe = unique_pipe("a06");

    let mut core = open_core(base.path(), &pipe, workspace.path());
    let acceptance = core
        .accept_mission(
            "Fix bug.txt with the file tools.",
            Some(("findstr", &["/C:fixed", "bug.txt"])),
        )
        .unwrap();
    let operation = acceptance.operation_id.clone();

    let terminal = wait_until(Duration::from_secs(60), || {
        core.poll_operation(&operation)
            .map(|view| view.terminal)
            .unwrap_or(false)
    });
    assert!(
        terminal,
        "an unresolvable credential must reach a terminal state"
    );
    let view = core.poll_operation(&operation).unwrap();
    assert_ne!(
        view.state, "COMPLETED",
        "a task with no usable credential must never be reported completed"
    );
    assert!(
        view.failure.is_some(),
        "the failure reason must be surfaced"
    );

    // The workspace was not modified by a false success.
    assert_eq!(
        fs::read_to_string(workspace.path().join("bug.txt")).unwrap(),
        "broken\n"
    );

    // Diagnostics never leak key-like tokens.
    let bundle = core.diagnostic_export().unwrap();
    for line in &bundle.host_log_tail {
        assert!(
            !line.contains("sk-"),
            "diagnostics must not leak key-like tokens: {line}"
        );
    }

    assert!(core.stop_host().unwrap());
}

// ---------------------------------------------------------------------------
// P04-A02 — live model bug fix through the app core (LIVE, opt-in)
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[test]
#[ignore = "live production coding test: requires OPENROUTER_API_KEY and network"]
fn p04_a02_live_model_fixes_the_bug_through_the_app_core() {
    let key = std::env::var("OPENROUTER_API_KEY")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .expect("BLOCKED: OPENROUTER_API_KEY is not set");
    let model = std::env::var("WIND_LIVE_MODEL")
        .unwrap_or_else(|_| "nex-agi/nex-n2.5-mini:free".to_string());

    let base = tempfile::tempdir().unwrap();
    let workspace = fixture_workspace();
    let pipe = unique_pipe("a02");
    let mut core = open_core(base.path(), &pipe, workspace.path());
    core.set_model(&model).unwrap();
    core.write_provider_profile(true).unwrap();
    // The live path uses the OS-store credential through the production host.
    core.ensure_host().unwrap();
    core.configure_credential(&key).unwrap();
    assert!(core.credential_status().present);

    let acceptance = core
        .accept_mission(
            "Use the filesystem tools to replace the exact contents of bug.txt from broken to fixed. Do not only explain the change. Finish only after the file has been edited.",
            Some(("findstr", &["/C:fixed", "bug.txt"])),
        )
        .unwrap();
    let operation = acceptance.operation_id.clone();
    let terminal = wait_until(Duration::from_secs(300), || {
        core.poll_operation(&operation)
            .map(|view| view.terminal)
            .unwrap_or(false)
    });
    assert!(terminal, "live execution must finish within the deadline");
    let view = core.poll_operation(&operation).unwrap();
    assert_eq!(view.state, "COMPLETED", "failure: {:?}", view.failure);
    let deliverable = view.deliverable.expect("deliverable");
    assert!(deliverable.is_completed());
    let verification = deliverable.verification.expect("verification");
    assert!(verification.passed, "verifier must pass: {verification:?}");
    assert_eq!(
        fs::read_to_string(workspace.path().join("bug.txt")).unwrap(),
        "fixed\n"
    );

    assert!(core.stop_host().unwrap());
}
