#![cfg(windows)]

use std::{
    collections::{BTreeMap, HashSet},
    ffi::OsString,
    io::Read,
    sync::Arc,
    time::{Duration, Instant},
};

use tempfile::tempdir;
use windagent_audit::AuditLog;
use windagent_disk::ProfileRoot;
use windagent_platform::job::{descendant_pids, is_process_alive};
use windagent_rpc::{MAX_FRAME_BYTES, frame};
use windagent_runtime_host::{
    base::paths::HostPaths,
    state::HostState,
    supervisor::{
        CORE_ENV_WHITELIST, LongLivedSpec, ManagedEnv, OwnerScope, ProcessKey, ProcessKind,
        ProcessState, ProcessSupervisor, RestartPolicy, ShortLivedSpec, ShortLivedStatus,
        resolve_command_spec,
    },
    v4::Host,
};
use windagent_types::Profile;

static ENV_MUTEX: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn comspec() -> String {
    std::env::var("COMSPEC").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".to_string())
}

/// Polls until `root_pid` has at least `min_descendants` live descendants and
/// returns `[root_pid, ...descendants]`.
async fn wait_for_tree(root_pid: u32, min_descendants: usize) -> Vec<u32> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let descendants = descendant_pids(root_pid).unwrap_or_default();
        if descendants.len() >= min_descendants {
            let mut all = Vec::with_capacity(1 + descendants.len());
            all.push(root_pid);
            all.extend(descendants);
            return all;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {min_descendants} descendants under pid {root_pid}; saw {:?}",
            descendants
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Polls until every PID in `pids` has exited and returns how long teardown took.
async fn assert_all_dead(pids: &[u32], context: &str) -> Duration {
    let started = Instant::now();
    let deadline = started + Duration::from_secs(5);
    loop {
        let alive: Vec<u32> = pids
            .iter()
            .copied()
            .filter(|&pid| is_process_alive(pid))
            .collect();
        if alive.is_empty() {
            return started.elapsed();
        }
        assert!(
            Instant::now() < deadline,
            "{context}: orphan process(es) still alive after 5 s: {alive:?} (out of {pids:?})"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Spawns a 4-process tree: `cmd -> cmd -> cmd -> ping`.
fn four_level_tree_spec(key: ProcessKey, owner: OwnerScope) -> LongLivedSpec {
    LongLivedSpec {
        key,
        owner,
        program: comspec(),
        args: Vec::new(),
        raw_args: Some("/d /c cmd /d /c cmd /d /c ping -n 60 127.0.0.1".to_string()),
        cwd: None,
        env: ManagedEnv::default(),
        restart: RestartPolicy::never(),
    }
}

/// Spawns a 2-process tree: `cmd -> ping`.
fn two_level_tree_spec(key: ProcessKey, owner: OwnerScope) -> LongLivedSpec {
    LongLivedSpec {
        key,
        owner,
        program: comspec(),
        args: Vec::new(),
        raw_args: Some("/d /c ping -n 60 127.0.0.1".to_string()),
        cwd: None,
        env: ManagedEnv::default(),
        restart: RestartPolicy::never(),
    }
}

#[tokio::test]
async fn four_process_tree_is_fully_gone_after_job_close() {
    let _env_lock = ENV_MUTEX.lock().await;
    let supervisor = ProcessSupervisor::new();
    let key = ProcessKey::Mcp {
        server_id: "tree-4".to_string(),
    };
    let process = supervisor
        .spawn_long_lived(four_level_tree_spec(key.clone(), OwnerScope::Profile))
        .expect("spawn 4-process tree");

    let pids = wait_for_tree(process.pid(), 3).await;
    assert!(
        pids.len() >= 4,
        "expected at least 4 processes in tree, got {} ({pids:?})",
        pids.len()
    );
    for &pid in &pids {
        assert!(
            is_process_alive(pid),
            "pid {pid} should be alive before close"
        );
    }

    supervisor.close(&key);
    let teardown = assert_all_dead(&pids, "four_process_tree_close").await;
    assert_eq!(supervisor.active_count(), 0);
    println!(
        "[NFR-M3A-002] four_process_tree: alive_before={}, alive_after=0, teardown_ms={}",
        pids.len(),
        teardown.as_millis()
    );
}

#[tokio::test]
async fn stopping_single_child_leaves_no_orphans() {
    let _env_lock = ENV_MUTEX.lock().await;
    let supervisor = ProcessSupervisor::new();
    let key_a = ProcessKey::Mcp {
        server_id: "srv-a".to_string(),
    };
    let key_b = ProcessKey::Mcp {
        server_id: "srv-b".to_string(),
    };
    let proc_a = supervisor
        .spawn_long_lived(two_level_tree_spec(key_a.clone(), OwnerScope::Profile))
        .expect("spawn srv-a");
    let proc_b = supervisor
        .spawn_long_lived(two_level_tree_spec(key_b.clone(), OwnerScope::Profile))
        .expect("spawn srv-b");

    let pids_a = wait_for_tree(proc_a.pid(), 1).await;
    let pids_b = wait_for_tree(proc_b.pid(), 1).await;

    supervisor.close(&key_a);
    assert_all_dead(&pids_a, "stop srv-a").await;
    assert!(
        is_process_alive(proc_b.pid()),
        "stopping srv-a must not kill unrelated srv-b"
    );

    supervisor.close(&key_b);
    assert_all_dead(&pids_b, "stop srv-b").await;
    assert_eq!(supervisor.active_count(), 0);
}

#[tokio::test]
async fn closing_workspace_stops_workspace_owned_processes_only() {
    let _env_lock = ENV_MUTEX.lock().await;
    let supervisor = ProcessSupervisor::new();
    let ws1_lsp = ProcessKey::Lsp {
        workspace_id: "ws-1".to_string(),
        language: "typescript".to_string(),
    };
    let ws2_lsp = ProcessKey::Lsp {
        workspace_id: "ws-2".to_string(),
        language: "python".to_string(),
    };
    let profile_mcp = ProcessKey::Mcp {
        server_id: "shared-mcp".to_string(),
    };

    let p_ws1 = supervisor
        .spawn_long_lived(two_level_tree_spec(
            ws1_lsp,
            OwnerScope::Workspace("ws-1".to_string()),
        ))
        .expect("spawn ws-1 lsp");
    let p_ws2 = supervisor
        .spawn_long_lived(two_level_tree_spec(
            ws2_lsp,
            OwnerScope::Workspace("ws-2".to_string()),
        ))
        .expect("spawn ws-2 lsp");
    let p_mcp = supervisor
        .spawn_long_lived(two_level_tree_spec(profile_mcp, OwnerScope::Profile))
        .expect("spawn profile mcp");

    let pids_ws1 = wait_for_tree(p_ws1.pid(), 1).await;
    let pids_ws2 = wait_for_tree(p_ws2.pid(), 1).await;
    let pids_mcp = wait_for_tree(p_mcp.pid(), 1).await;

    supervisor.stop_workspace("ws-1");
    assert_all_dead(&pids_ws1, "stop_workspace ws-1").await;
    assert!(is_process_alive(p_ws2.pid()), "ws-2 process must survive");
    assert!(is_process_alive(p_mcp.pid()), "profile mcp must survive");

    supervisor.close_all();
    assert_all_dead(&pids_ws2, "close_all ws-2").await;
    assert_all_dead(&pids_mcp, "close_all mcp").await;
    assert_eq!(supervisor.active_count(), 0);
}

#[tokio::test]
async fn stopping_session_kills_session_owned_hook_tree() {
    let _env_lock = ENV_MUTEX.lock().await;
    let supervisor = Arc::new(ProcessSupervisor::new());
    let hook_key = ProcessKey::Hook {
        session_id: "sess-1".to_string(),
        run_id: "run-1".to_string(),
    };
    let spec = ShortLivedSpec::hook(
        "sess-1",
        "run-1",
        comspec(),
        Vec::new(),
        Duration::from_secs(30),
    )
    .with_raw_args("/d /c cmd /d /c ping -n 60 127.0.0.1");

    let sup_clone = Arc::clone(&supervisor);
    let task = tokio::spawn(async move { sup_clone.run_short_lived(spec).await });

    // Wait until the hook's root and descendant PIDs are live.
    let deadline = Instant::now() + Duration::from_secs(5);
    let root_pid = loop {
        if let Some(pid) = supervisor.active_pid(&hook_key) {
            break pid;
        }
        assert!(
            Instant::now() < deadline,
            "hook never registered active pid"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let pids = wait_for_tree(root_pid, 2).await;

    supervisor.stop_session("sess-1");
    let output = task.await.expect("join hook").expect("hook result");
    assert_eq!(output.status, ShortLivedStatus::Cancelled);
    assert_all_dead(&pids, "stop_session hook").await;
    assert_eq!(supervisor.active_count(), 0);
}

#[tokio::test]
async fn host_shutdown_kills_all_supervised_process_trees() {
    let _env_lock = ENV_MUTEX.lock().await;
    let dir = tempdir().expect("tempdir");
    let paths = HostPaths::new(
        Profile::Dev,
        dir.path().join("config"),
        dir.path().join("data"),
        dir.path().join("logs"),
    )
    .expect("host paths");
    let state = HostState::new(paths).expect("host state");

    let p_mcp = state
        .supervisor
        .spawn_long_lived(two_level_tree_spec(
            ProcessKey::Mcp {
                server_id: "host-mcp".to_string(),
            },
            OwnerScope::Profile,
        ))
        .expect("spawn mcp");
    let p_lsp = state
        .supervisor
        .spawn_long_lived(two_level_tree_spec(
            ProcessKey::Lsp {
                workspace_id: "ws-host".to_string(),
                language: "rust".to_string(),
            },
            OwnerScope::Workspace("ws-host".to_string()),
        ))
        .expect("spawn lsp");

    let mut all_pids = wait_for_tree(p_mcp.pid(), 1).await;
    all_pids.extend(wait_for_tree(p_lsp.pid(), 1).await);

    state.shutdown().await;
    let teardown = assert_all_dead(&all_pids, "host_shutdown").await;
    assert_eq!(state.supervisor.active_count(), 0);
    println!(
        "[NFR-M3A-002] host_shutdown: alive_before={}, alive_after=0, teardown_ms={}",
        all_pids.len(),
        teardown.as_millis()
    );
}

#[tokio::test]
async fn dropping_supervisor_without_explicit_stop_kills_all_process_trees() {
    let _env_lock = ENV_MUTEX.lock().await;
    let all_pids = {
        let supervisor = ProcessSupervisor::new();
        let p_mcp = supervisor
            .spawn_long_lived(four_level_tree_spec(
                ProcessKey::Mcp {
                    server_id: "drop-mcp".to_string(),
                },
                OwnerScope::Profile,
            ))
            .expect("spawn drop-mcp");
        let p_lsp = supervisor
            .spawn_long_lived(two_level_tree_spec(
                ProcessKey::Lsp {
                    workspace_id: "ws-drop".to_string(),
                    language: "typescript".to_string(),
                },
                OwnerScope::Workspace("ws-drop".to_string()),
            ))
            .expect("spawn drop-lsp");

        let mut pids = wait_for_tree(p_mcp.pid(), 3).await;
        pids.extend(wait_for_tree(p_lsp.pid(), 1).await);
        for &pid in &pids {
            assert!(
                is_process_alive(pid),
                "pid {pid} should be alive before drop"
            );
        }
        // Intentionally drop `supervisor` without calling close / close_all / shutdown.
        pids
    };

    let teardown = assert_all_dead(&all_pids, "drop_without_stop").await;
    println!(
        "[NFR-M3A-002] drop_without_stop: alive_before={}, alive_after=0, teardown_ms={}",
        all_pids.len(),
        teardown.as_millis()
    );
}

struct ScopedEnvGuard {
    previous: Vec<(OsString, Option<OsString>)>,
}

impl ScopedEnvGuard {
    fn set(pairs: &[(&str, &str)]) -> Self {
        let mut previous = Vec::with_capacity(pairs.len());
        for &(key, value) in pairs {
            previous.push((OsString::from(key), std::env::var_os(key)));
            // SAFETY: every test in this binary holds ENV_MUTEX, so no other thread reads the environment concurrently.
            unsafe { std::env::set_var(key, value) };
        }
        Self { previous }
    }
}

impl Drop for ScopedEnvGuard {
    fn drop(&mut self) {
        for (key, value) in self.previous.drain(..).rev() {
            match value {
                // SAFETY: every test in this binary holds ENV_MUTEX, so no other thread reads the environment concurrently.
                Some(old) => unsafe { std::env::set_var(&key, old) },
                // SAFETY: every test in this binary holds ENV_MUTEX, so no other thread reads the environment concurrently.
                None => unsafe { std::env::remove_var(&key) },
            }
        }
    }
}

fn parse_env_dump(output: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in output.lines() {
        let trimmed = line.trim_end_matches('\r');
        // cmd.exe may emit internal drive entries like `=C:=C:\...`; skip those.
        if trimmed.is_empty() || trimmed.starts_with('=') {
            continue;
        }
        if let Some((key, value)) = trimmed.split_once('=') {
            map.insert(key.to_ascii_uppercase(), value.to_string());
        }
    }
    map
}

#[tokio::test]
async fn child_sees_only_whitelisted_and_declared_env_vars() {
    let _lock = ENV_MUTEX.lock().await;
    let _guard = ScopedEnvGuard::set(&[
        ("FAKE_API_TOKEN", "x"),
        ("GITHUB_TOKEN", "y"),
        ("NON_WHITELISTED_HOST_VAR", "must-not-leak"),
    ]);

    let supervisor = ProcessSupervisor::new();
    let declared_key = "DECLARED_SUPERVISOR_VAR";
    let declared_value = "explicitly-declared-42";

    // 1) Long-lived child prints its full environment over piped stdout.
    let key = ProcessKey::Mcp {
        server_id: "env-check".to_string(),
    };
    let mut proc = supervisor
        .spawn_long_lived(
            LongLivedSpec::mcp("env-check", comspec(), Vec::new())
                .with_raw_args("/d /c set")
                .with_env(ManagedEnv::new().plain(declared_key, declared_value))
                .with_restart(RestartPolicy::never()),
        )
        .expect("spawn env printer");

    let mut stdout = proc.take_stdout().expect("stdout pipe");
    let output = tokio::task::spawn_blocking(move || {
        let mut text = String::new();
        stdout.read_to_string(&mut text).expect("read stdout");
        text
    })
    .await
    .expect("join stdout reader");

    let seen = parse_env_dump(&output);
    assert!(
        !seen.contains_key("FAKE_API_TOKEN"),
        "FAKE_API_TOKEN leaked into child env: {seen:?}"
    );
    assert!(
        !seen.contains_key("GITHUB_TOKEN"),
        "GITHUB_TOKEN leaked into child env: {seen:?}"
    );
    assert!(
        !seen.contains_key("NON_WHITELISTED_HOST_VAR"),
        "NON_WHITELISTED_HOST_VAR leaked into child env: {seen:?}"
    );
    assert_eq!(
        seen.get(declared_key).map(String::as_str),
        Some(declared_value),
        "declared variable missing or wrong: {seen:?}"
    );
    assert!(seen.contains_key("SYSTEMROOT"), "core SYSTEMROOT missing");
    assert!(seen.contains_key("PATH"), "core PATH missing");

    let allowed: HashSet<&str> = CORE_ENV_WHITELIST
        .iter()
        .copied()
        .chain(std::iter::once(declared_key))
        // cmd.exe synthesizes PROMPT internally if unset on some Windows builds.
        .chain(std::iter::once("PROMPT"))
        .collect();
    for name in seen.keys() {
        assert!(
            allowed.contains(name.as_str()),
            "unexpected non-whitelisted variable {name} in child env: {seen:?}"
        );
    }

    // 2) Short-lived hook child obeys the exact same whitelist.
    let hook_out = supervisor
        .run_short_lived(
            ShortLivedSpec::hook(
                "s-env",
                "r-env",
                comspec(),
                Vec::new(),
                Duration::from_secs(5),
            )
            .with_raw_args("/d /c set")
            .with_env(ManagedEnv::new().plain(declared_key, declared_value)),
        )
        .await
        .expect("run env hook");
    assert_eq!(hook_out.status, ShortLivedStatus::Exited { code: 0 });
    let hook_seen = parse_env_dump(&hook_out.stdout);
    assert!(!hook_seen.contains_key("FAKE_API_TOKEN"));
    assert!(!hook_seen.contains_key("GITHUB_TOKEN"));
    assert!(!hook_seen.contains_key("NON_WHITELISTED_HOST_VAR"));
    assert_eq!(
        hook_seen.get(declared_key).map(String::as_str),
        Some(declared_value)
    );

    supervisor.close(&key);
}

#[tokio::test]
async fn long_lived_restart_with_exponential_backoff_and_give_up() {
    let _env_lock = ENV_MUTEX.lock().await;
    let supervisor = ProcessSupervisor::new();
    let mut events_rx = supervisor.subscribe();

    let policy = RestartPolicy {
        initial_delay: Duration::from_millis(60),
        max_delay: Duration::from_millis(160),
        max_restarts: 3,
        stable_reset: Duration::from_secs(60),
    };
    let key = ProcessKey::Mcp {
        server_id: "flaky-mcp".to_string(),
    };

    let started = Instant::now();
    let _proc = supervisor
        .spawn_long_lived(
            LongLivedSpec::mcp("flaky-mcp", comspec(), Vec::new())
                .with_raw_args("/d /c exit 7")
                .with_restart(policy),
        )
        .expect("spawn flaky child");

    let mut observed: Vec<(Instant, ProcessState)> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for Failed state; observed={observed:?}"
        );
        let event = tokio::time::timeout(remaining, events_rx.recv())
            .await
            .expect("recv timeout")
            .expect("broadcast event");
        assert_eq!(event.key, key);
        assert_eq!(event.kind, ProcessKind::Mcp);
        let is_failed = matches!(event.state, ProcessState::Failed { .. });
        observed.push((Instant::now(), event.state));
        if is_failed {
            break;
        }
    }

    let states: Vec<&ProcessState> = observed.iter().map(|(_, s)| s).collect();
    // Expect: Starting -> Running(0) -> [Restarting(1, 60ms) -> Starting -> Running(1)]
    //         -> [Restarting(2, 120ms) -> Starting -> Running(2)]
    //         -> [Restarting(3, 160ms) -> Starting -> Running(3)] -> Failed(3)
    assert!(matches!(states[0], ProcessState::Starting), "{states:?}");
    assert!(
        matches!(
            states[1],
            ProcessState::Running {
                restart_count: 0,
                ..
            }
        ),
        "{states:?}"
    );

    let restart_events: Vec<(u32, Duration, Option<u32>)> = observed
        .iter()
        .filter_map(|(_, state)| match state {
            ProcessState::Restarting {
                attempt,
                backoff,
                last_exit_code,
            } => Some((*attempt, *backoff, *last_exit_code)),
            _ => None,
        })
        .collect();
    assert_eq!(
        restart_events,
        vec![
            (1, Duration::from_millis(60), Some(7)),
            (2, Duration::from_millis(120), Some(7)),
            (3, Duration::from_millis(160), Some(7)),
        ],
        "unexpected restart backoff sequence: {states:?}"
    );

    let running_counts: Vec<u32> = observed
        .iter()
        .filter_map(|(_, state)| match state {
            ProcessState::Running { restart_count, .. } => Some(*restart_count),
            _ => None,
        })
        .collect();
    assert_eq!(running_counts, vec![0, 1, 2, 3]);

    let failed = observed.last().expect("failed event");
    match &failed.1 {
        ProcessState::Failed {
            attempts,
            last_exit_code,
            ..
        } => {
            assert_eq!(*attempts, 3);
            assert_eq!(*last_exit_code, Some(7));
        }
        other => panic!("expected Failed, got {other:?}"),
    }

    // Total wall time must reflect at least the three backoff sleeps (60+120+160 = 340 ms).
    let total_elapsed = started.elapsed();
    assert!(
        total_elapsed >= Duration::from_millis(300),
        "restarts happened too fast ({total_elapsed:?}) — backoff did not sleep"
    );

    // Confirm no more restarts occur after giving up.
    let extra = tokio::time::timeout(Duration::from_millis(250), events_rx.recv()).await;
    assert!(
        extra.is_err(),
        "supervisor kept emitting events after Failed: {extra:?}"
    );
    assert_eq!(supervisor.active_count(), 0);
}

#[tokio::test]
async fn hook_run_with_timeout_kills_tree_and_returns_timed_out() {
    let _env_lock = ENV_MUTEX.lock().await;
    let supervisor = Arc::new(ProcessSupervisor::new());
    let hook_key = ProcessKey::Hook {
        session_id: "sess-timeout".to_string(),
        run_id: "run-timeout".to_string(),
    };
    let spec = ShortLivedSpec::hook(
        "sess-timeout",
        "run-timeout",
        comspec(),
        Vec::new(),
        Duration::from_millis(600),
    )
    .with_raw_args("/d /c cmd /d /c ping -n 60 127.0.0.1");

    let sup_clone = Arc::clone(&supervisor);
    let run_task = tokio::spawn(async move { sup_clone.run_short_lived(spec).await });

    // Capture the live multi-process tree while the hook is still running.
    let mut captured_pids = Vec::new();
    let probe_deadline = Instant::now() + Duration::from_millis(550);
    while Instant::now() < probe_deadline {
        if let Some(root) = supervisor.active_pid(&hook_key) {
            let descendants = descendant_pids(root).unwrap_or_default();
            if !descendants.is_empty() {
                captured_pids.push(root);
                captured_pids.extend(descendants);
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let output = run_task.await.expect("join hook").expect("hook output");
    assert_eq!(output.status, ShortLivedStatus::TimedOut);
    assert_eq!(output.exit_code, None);

    if !captured_pids.contains(&output.root_pid) {
        captured_pids.push(output.root_pid);
    }
    assert!(
        captured_pids.len() >= 2,
        "expected hook + descendant PIDs before timeout, captured {captured_pids:?}"
    );
    assert_all_dead(&captured_pids, "hook_timeout").await;
    assert_eq!(supervisor.active_count(), 0);
}

#[tokio::test]
async fn hook_run_pipes_stdin_captures_stdout_and_redacts_stderr_and_audits() {
    let _env_lock = ENV_MUTEX.lock().await;
    let dir = tempdir().expect("tempdir");
    let profile = ProfileRoot::new(dir.path());
    let audit = Arc::new(AuditLog::open(profile.clone()).expect("open audit"));
    let supervisor = ProcessSupervisor::with_audit(Arc::clone(&audit));

    let payload = r#"{"hook_event_name":"PreToolUse","tool_name":"Edit"}"#;
    let output = supervisor
        .run_short_lived(
            ShortLivedSpec::hook(
                "sess-io",
                "run-io",
                comspec(),
                Vec::new(),
                Duration::from_secs(5),
            )
            .with_raw_args(
                r#"/d /c "set /p LINE= & call echo GOT:%LINE% & echo err Authorization: Bearer supersecret_hook_token 1>&2""#,
            )
            .with_stdin(format!("{payload}\r\n").into_bytes()),
        )
        .await
        .expect("run hook io");

    assert_eq!(output.status, ShortLivedStatus::Exited { code: 0 });
    assert_eq!(output.exit_code, Some(0));
    assert!(
        output.stdout.contains("PreToolUse"),
        "expected stdin payload echoed to stdout, got: {:?}",
        output.stdout
    );
    assert!(
        !output.stderr_tail.contains("supersecret_hook_token"),
        "secret leaked in stderr_tail: {:?}",
        output.stderr_tail
    );
    assert!(
        output.stderr_tail.contains("[REDACTED]"),
        "expected redaction marker in stderr_tail: {:?}",
        output.stderr_tail
    );

    audit.flush().await.expect("flush audit");
    let audit_files: Vec<_> = std::fs::read_dir(profile.audit_dir())
        .expect("read audit dir")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    assert!(!audit_files.is_empty(), "expected audit file to be written");
    let content = std::fs::read_to_string(&audit_files[0]).expect("read audit log");
    assert!(content.contains("\"kind\":\"process\""), "{content}");
    assert!(content.contains("\"action\":\"spawn\""), "{content}");
    assert!(content.contains("\"action\":\"exit\""), "{content}");
    assert!(!content.contains("supersecret_hook_token"), "{content}");
}

async fn send_rpc_frame(
    writer: &mut tokio::io::WriteHalf<tokio::io::DuplexStream>,
    message: &serde_json::Value,
) {
    let body = serde_json::to_vec(message).expect("encode json");
    frame::write(writer, &body).await.expect("write frame");
}

async fn recv_rpc_response(
    reader: &mut tokio::io::ReadHalf<tokio::io::DuplexStream>,
    expected_id: u64,
) -> serde_json::Value {
    loop {
        let body = frame::read(reader, MAX_FRAME_BYTES)
            .await
            .expect("read frame")
            .expect("host closed before reply");
        let value: serde_json::Value = serde_json::from_slice(&body).expect("parse json");
        if value.get("id").and_then(serde_json::Value::as_u64) == Some(expected_id) {
            return value;
        }
    }
}

#[tokio::test]
async fn workspace_close_rpc_kills_workspace_owned_supervised_processes() {
    let _env_lock = ENV_MUTEX.lock().await;
    let _env_guard = ScopedEnvGuard::set(&[
        ("WINDAGENT_TEST_CREDENTIALS", "memory"),
        ("WINDAGENT_TEST_OLLAMA_BASE", "http://127.0.0.1:1"),
        ("WINDAGENT_TEST_DISABLE_GPU_PROBE", "1"),
    ]);
    let dir = tempdir().expect("tempdir");
    let ws_dir = dir.path().join("workspace-a");
    std::fs::create_dir_all(&ws_dir).expect("create workspace dir");
    let paths = HostPaths::new(
        Profile::Dev,
        dir.path().join("config"),
        dir.path().join("data"),
        dir.path().join("logs"),
    )
    .expect("host paths");
    let state = HostState::new(paths).expect("host state");
    let host = Arc::new(Host::start(Arc::clone(&state)).expect("v4 host"));

    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let (mut client_rx, mut client_tx) = tokio::io::split(client_io);
    let (server_rx, server_tx) = tokio::io::split(server_io);
    let host_for_serve = Arc::clone(&host);
    let serve_task = tokio::spawn(async move {
        let _ = host_for_serve.serve(None, server_rx, server_tx).await;
    });

    // 1) Handshake API v4 connection.
    send_rpc_frame(
        &mut client_tx,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "system.handshake",
            "params": {
                "api_version": 4,
                "client": { "name": "test", "version": "0.1.0" }
            },
            "request_id": "ps-1"
        }),
    )
    .await;
    let init_resp = recv_rpc_response(&mut client_rx, 1).await;
    assert!(init_resp.get("result").is_some(), "{init_resp}");

    // 2) Open workspace via API v4.
    send_rpc_frame(
        &mut client_tx,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "workspace.open",
            "params": { "path": ws_dir.to_string_lossy() },
            "request_id": "ps-2"
        }),
    )
    .await;
    let open_resp = recv_rpc_response(&mut client_rx, 2).await;
    let workspace_id = open_resp["result"]["workspace_id"]
        .as_str()
        .expect("workspace_id")
        .to_string();

    // 3) Spawn a workspace-owned LSP process tree and a profile-owned MCP tree.
    let ws_proc = state
        .supervisor
        .spawn_long_lived(two_level_tree_spec(
            ProcessKey::Lsp {
                workspace_id: workspace_id.clone(),
                language: "typescript".to_string(),
            },
            OwnerScope::Workspace(workspace_id.clone()),
        ))
        .expect("spawn ws lsp");
    let mcp_proc = state
        .supervisor
        .spawn_long_lived(two_level_tree_spec(
            ProcessKey::Mcp {
                server_id: "profile-mcp".to_string(),
            },
            OwnerScope::Profile,
        ))
        .expect("spawn profile mcp");

    let ws_pids = wait_for_tree(ws_proc.pid(), 1).await;
    let mcp_pids = wait_for_tree(mcp_proc.pid(), 1).await;

    // 4) Close workspace via API v4 -> workspace process tree must die, profile MCP must survive.
    send_rpc_frame(
        &mut client_tx,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "workspace.close",
            "params": { "workspace_id": workspace_id },
            "request_id": "ps-3"
        }),
    )
    .await;
    let close_resp = recv_rpc_response(&mut client_rx, 3).await;
    assert!(close_resp.get("result").is_some(), "{close_resp}");

    assert_all_dead(&ws_pids, "workspace.close rpc").await;
    assert!(
        is_process_alive(mcp_proc.pid()),
        "profile-owned MCP must survive workspace.close"
    );

    // 5) Closing connection and shutting down the host kills the remaining profile MCP.
    drop(client_tx);
    drop(client_rx);
    let _ = tokio::time::timeout(Duration::from_secs(3), serve_task).await;
    host.shutdown().await;
    assert_all_dead(&mcp_pids, "connection close host shutdown").await;
    assert_eq!(state.supervisor.active_count(), 0);
}

#[tokio::test]
async fn cmd_shim_runs_via_comspec_with_no_window_and_receives_args() {
    let _env_lock = ENV_MUTEX.lock().await;
    let dir = tempdir().expect("tempdir");
    let shim = dir.path().join("echo-shim.cmd");
    std::fs::write(&shim, "@echo off\r\necho SHIM_ARGS:%~1:%~2\r\n").expect("write cmd shim");

    // Every supervised spawn goes through resolve_command_spec, which must set
    // CREATE_NO_WINDOW (DES-G5-101).
    let resolved = resolve_command_spec(
        &shim.to_string_lossy(),
        &["alpha".to_string()],
        None,
        None,
        &std::env::vars_os().collect::<Vec<_>>(),
    )
    .expect("resolve shim");
    assert!(
        resolved.no_window,
        "supervised spawns must use CREATE_NO_WINDOW"
    );

    let supervisor = ProcessSupervisor::new();
    let output = supervisor
        .run_short_lived(ShortLivedSpec::hook(
            "sess-shim",
            "run-shim",
            shim.to_string_lossy().into_owned(),
            vec!["alpha".to_string(), "beta two".to_string()],
            Duration::from_secs(5),
        ))
        .await
        .expect("run cmd shim");

    assert_eq!(output.status, ShortLivedStatus::Exited { code: 0 });
    assert!(
        output.stdout.contains("SHIM_ARGS:alpha:beta two"),
        "unexpected shim stdout: {:?}",
        output.stdout
    );
}

#[tokio::test]
async fn declared_env_value_with_nul_is_rejected_before_spawn() {
    let _env_lock = ENV_MUTEX.lock().await;
    let supervisor = ProcessSupervisor::new();
    let error = supervisor
        .run_short_lived(
            ShortLivedSpec::hook(
                "sess-nul",
                "run-nul",
                comspec(),
                vec!["/d".to_string(), "/c".to_string(), "exit 0".to_string()],
                Duration::from_secs(5),
            )
            .with_env(ManagedEnv::new().plain("BENCH_DECLARED", "a\0INJECTED=1")),
        )
        .await
        .expect_err("NUL in a value must be rejected");
    assert!(
        matches!(error, windagent_runtime_host::supervisor::SupervisorError::InvalidEnvValue(ref name) if name == "BENCH_DECLARED"),
        "unexpected error: {error:?}"
    );
    assert_eq!(supervisor.active_count(), 0);
}
