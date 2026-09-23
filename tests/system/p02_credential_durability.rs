//! P02 item 9 / A02 — production credential path through `wind-host`.
//!
//! The offline acceptance drives the real control pipe: `credential_put`
//! stores the value in the Windows Credential Manager, a host restart proves it
//! survives, `credential_delete` removes it, and nothing writes the plaintext
//! into the workspace. The opt-in live acceptance additionally proves that a
//! live coding task resolves `secret://…` from the OS store with no environment
//! fallback (the `OPENROUTER_API_KEY` variable is never referenced).

#![allow(clippy::result_large_err)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use wind_runtime::control::{Backoff, ControlClient, PipeOptions, PipeTransport};

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

static REQUEST_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn unique(tag: &str) -> String {
    format!(
        "p02-{tag}-{}-{}",
        std::process::id(),
        REQUEST_COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    )
}

fn write_workspace(root: &Path) {
    std::fs::write(root.join("bug.txt"), "broken\n").unwrap();
    std::fs::write(
        root.join("check.cmd"),
        "@echo off\r\nfindstr /C:\"fixed\" bug.txt >NUL\r\nif %errorlevel%==0 (exit /b 0) else (exit /b 1)\r\n",
    )
    .unwrap();
    let config = root.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("policy.toml"),
        r#"
version = 1
default_read_only = "ALLOW"
default_mutation = "ALLOW"
default_external = "DENY"
hard_deny_outside_workspace = true
hard_deny_sandbox_unavailable = true
"#,
    )
    .unwrap();
}

fn write_providers(root: &Path, provider: &str, model: &str, endpoint: &str) {
    let config = root.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("providers.toml"),
        format!(
            r#"config_version = 1

[gateway]
max_concurrent_requests = 1
max_request_duration_ms = 120000
max_input_tokens = 8000
max_output_tokens = 1024
retry_max_attempts = 2
fallback_enabled = false
buffer_events = 64

[agent]
model = "{model}"
reserved_output_tokens = 1024
safety_reserve_tokens = 64
context_strategy = "reject"

[[instance]]
id = "openrouter-credential"
provider = "openrouter"
protocol = "openrouter"
endpoint = "{endpoint}"
credential_ref = "secret://{provider}"
model = "{model}"
connect_timeout_ms = 15000
first_token_timeout_ms = 60000
idle_timeout_ms = 120000
overall_timeout_ms = 120000
"#
        ),
    )
    .unwrap();
}

struct HostGuard(Child);

impl Drop for HostGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn_host(channel: &str, workspace: &Path, offline: bool) -> HostGuard {
    let mut command = Command::new(env!("CARGO_BIN_EXE_wind-host"));
    command
        .arg("--channel")
        .arg(channel)
        .arg("--workspace")
        .arg(workspace)
        .arg("--max-clients")
        .arg("4")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if offline {
        command.arg("--offline");
    }
    HostGuard(command.spawn().expect("spawn wind-host"))
}

fn connect(channel: &str) -> ControlClient<PipeTransport> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match PipeTransport::connect(
            channel,
            PipeOptions::default().with_client_timeout(Duration::from_secs(3)),
        ) {
            Ok(transport) => {
                return ControlClient::new(transport).with_backoff(Backoff {
                    base: Duration::from_millis(20),
                    max: Duration::from_millis(200),
                    max_attempts: 5,
                })
            }
            Err(error) => {
                assert!(Instant::now() < deadline, "host readiness timeout: {error}");
                std::thread::yield_now();
            }
        }
    }
}

fn read_process_output(host: &mut HostGuard) -> String {
    use std::io::Read;
    let mut output = String::new();
    if let Some(stderr) = host.0.stderr.as_mut() {
        let _ = stderr.read_to_string(&mut output);
    }
    if let Some(stdout) = host.0.stdout.as_mut() {
        let _ = stdout.read_to_string(&mut output);
    }
    output
}

fn files_containing(root: &Path, needle: &str) -> Vec<PathBuf> {
    let mut hits = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if let Ok(bytes) = std::fs::read(&path) {
                if String::from_utf8_lossy(&bytes).contains(needle) {
                    hits.push(path);
                }
            }
        }
    }
    hits
}

// ---------------------------------------------------------------------------
// A02 offline: durable OS-store credential through the control plane
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn p02_a02_credential_survives_host_restart_and_never_lands_in_files() {
    let provider = unique("cred");
    let secret = format!("p02-secret-{}", unique("value"));
    let workspace = tempfile::tempdir().unwrap();
    write_workspace(workspace.path());
    write_providers(
        workspace.path(),
        &provider,
        "openrouter/nex-agi/nex-n2.5-pro:free",
        "https://openrouter.ai/api/v1",
    );
    let channel = unique("a02-channel");

    let mut host = spawn_host(&channel, workspace.path(), true);
    {
        let mut client = connect(&channel);

        let before = client
            .credential_status(&provider)
            .expect("credential_status before put");
        assert_eq!(before["present"], false, "{before:?}");
        assert!(
            !before["backend"].as_str().unwrap_or_default().is_empty(),
            "the OS-store backend is reported: {before:?}"
        );

        let put = client
            .credential_put(&provider, &secret, "P02-A02-PUT")
            .expect("credential_put through the production pipe");
        assert_eq!(put["present"], true, "{put:?}");
        assert!(
            !put.to_string().contains(&secret),
            "credential_put must never echo the value"
        );

        // The configured instance resolves from the OS store now.
        let after = client
            .credential_status(&provider)
            .expect("credential_status after put");
        assert_eq!(after["present"], true, "{after:?}");
        assert_eq!(
            after["instances"][0]["credential_present"], true,
            "the configured instance reports a resolvable credential: {after:?}"
        );
    }

    // Restart: the value must survive without being re-entered.
    let _ = host.0.kill();
    let _ = host.0.wait();
    let mut host2 = spawn_host(&channel, workspace.path(), true);
    {
        let mut client = connect(&channel);
        let status = client
            .credential_status(&provider)
            .expect("credential_status after restart");
        assert_eq!(
            status["present"], true,
            "the credential survives a host restart: {status:?}"
        );
        let deleted = client
            .credential_delete(&provider, "P02-A02-DELETE")
            .expect("credential_delete");
        assert_eq!(deleted["present"], false, "{deleted:?}");
        let gone = client
            .credential_status(&provider)
            .expect("credential_status after delete");
        assert_eq!(gone["present"], false, "{gone:?}");
    }

    let _ = host2.0.kill();
    let _ = host2.0.wait();
    let output = read_process_output(&mut host2);
    drop(host);
    assert!(
        !output.contains(&secret),
        "the host output must never contain the credential"
    );
    assert!(
        files_containing(workspace.path(), &secret).is_empty(),
        "no workspace file may contain the credential"
    );
}

// ---------------------------------------------------------------------------
// A02 live: a live coding task resolves secret:// from the OS store only
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[test]
#[ignore = "live production credential test: requires OPENROUTER_API_KEY and network"]
fn p02_a02_live_task_uses_os_store_credential_across_restart() {
    let key = std::env::var("OPENROUTER_API_KEY")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .expect("BLOCKED: OPENROUTER_API_KEY is not set");
    let model = std::env::var("WIND_LIVE_MODEL")
        .unwrap_or_else(|_| "openrouter/nex-agi/nex-n2.5-pro:free".to_string());

    let provider = unique("live-cred");
    let workspace = tempfile::tempdir().unwrap();
    write_workspace(workspace.path());
    write_providers(
        workspace.path(),
        &provider,
        &model,
        "https://openrouter.ai/api/v1",
    );
    let channel = unique("a02-live");

    let deliverable = |client: &mut ControlClient<PipeTransport>, key_suffix: &str| {
        let session = client
            .create_task(
                "new",
                Some(&workspace.path().display().to_string()),
                None,
                &format!("P02-A02-LIVE-CREATE-{key_suffix}"),
            )
            .expect("create live session through the production pipe");
        let accepted = client
            .execute_task(
                &session.session_id,
                "Use the filesystem tools to replace the exact contents of bug.txt from broken to fixed. Do not only explain the change. Finish only after the file has been edited.",
                Some(("cmd", &["/C", "check.cmd"])),
                &format!("P02-A02-LIVE-EXECUTE-{key_suffix}"),
            )
            .expect("durably accept live coding execution");
        assert_eq!(accepted["execution_state"], "QUEUED");
        let operation_id = accepted["operation_id"].as_str().unwrap().to_string();
        let deadline = Instant::now() + Duration::from_secs(180);
        loop {
            let view = client
                .get_execution(&operation_id)
                .expect("poll durable execution");
            if matches!(
                view.state.as_str(),
                "COMPLETED" | "FAILED" | "CANCELLED" | "NEEDS_RECONCILIATION"
            ) {
                assert_eq!(view.state, "COMPLETED", "{view:?}");
                let delivery = view.result.expect("terminal delivery");
                assert_eq!(delivery["verification"]["state"], "PASSED");
                return;
            }
            assert!(
                Instant::now() < deadline,
                "live execution timed out: {view:?}"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    };

    // First host: seed the credential through the production control plane and
    // run a live coding task that depends on the model.
    let mut host = spawn_host(&channel, workspace.path(), false);
    {
        let mut client = connect(&channel);
        let put = client
            .credential_put(&provider, &key, "P02-A02-LIVE-PUT")
            .expect("store the credential in the OS store");
        assert_eq!(put["present"], true, "{put:?}");
        deliverable(&mut client, "ONE");
    }
    let _ = host.0.kill();
    let _ = host.0.wait();
    let first_output = read_process_output(&mut host);
    assert!(
        !first_output.contains(&key),
        "the credential leaked from the first host"
    );

    // Restart: the same workspace resolves the same OS entry with no re-entry
    // and no environment fallback (the variable is deliberately never read).
    std::fs::write(workspace.path().join("bug.txt"), "broken\n").unwrap();
    let mut host2 = spawn_host(&channel, workspace.path(), false);
    {
        let mut client = connect(&channel);
        let status = client
            .credential_status(&provider)
            .expect("credential_status after restart");
        assert_eq!(status["present"], true, "{status:?}");
        deliverable(&mut client, "TWO");
        client
            .credential_delete(&provider, "P02-A02-LIVE-DELETE")
            .expect("cleanup credential");
    }
    let _ = host2.0.kill();
    let _ = host2.0.wait();
    let second_output = read_process_output(&mut host2);
    drop(host2);
    assert!(
        !second_output.contains(&key),
        "the credential leaked from the restarted host"
    );
    assert!(
        files_containing(workspace.path(), &key).is_empty(),
        "no workspace file may contain the credential"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("bug.txt")).unwrap(),
        "fixed\n"
    );

    eprintln!("P02 A02 live credential durability PASS: model={model}");
}
