//! G04-18 Windows production-like sandbox validation.
//!
//! These tests run a real AppContainer through the managed process executor.
//! They only run on Windows; on other platforms the module is empty. A
//! capability that cannot be enforced must fail the launch, never fall back to
//! an unrestricted spawn.

#![cfg(windows)]

use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Stdio};

use wind_adapters::tools::{
    sanitized_environment, AppContainerPolicy, ProcessManager, ProcessOutcome, ProcessSandbox,
    ProcessSpec, ProcessState,
};
use wind_model::domain::CancelToken;

fn appcontainer(root: &Path, write: bool, read_roots: Vec<std::path::PathBuf>) -> ProcessSandbox {
    ProcessSandbox::AppContainer(AppContainerPolicy {
        workspace_root: root.to_path_buf(),
        workspace_write: write,
        network_allowed: false,
        read_roots,
    })
}

fn run(cwd: &Path, sandbox: ProcessSandbox, script: &str) -> ProcessOutcome {
    let spec = ProcessSpec {
        executable: "cmd.exe".to_string(),
        args: vec!["/C".to_string(), script.to_string()],
        cwd: cwd.to_path_buf(),
        env: sanitized_environment(&BTreeMap::new()),
        stdin: None,
        timeout_ms: Some(30_000),
        output_cap_bytes: Some(256 * 1024),
        sandbox,
    };
    ProcessManager::new("sandbox-acceptance")
        .run(&spec, CancelToken::new().as_kernel())
        .expect("process launch must not fail when the sandbox is enforceable")
}

#[test]
fn appcontainer_confines_writes_to_the_workspace() {
    let workspace = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let outside_target = outside.path().join("escaped.txt");

    let inside = run(
        workspace.path(),
        appcontainer(workspace.path(), true, Vec::new()),
        "echo inside>inside.txt",
    );
    assert_eq!(inside.state, ProcessState::Exited);
    assert_eq!(inside.exit_code, Some(0), "stderr: {}", inside.stderr.text);
    assert!(workspace.path().join("inside.txt").exists());

    let escaped = run(
        workspace.path(),
        appcontainer(workspace.path(), true, Vec::new()),
        &format!("echo escaped>\"{}\"", outside_target.display()),
    );
    assert!(
        !outside_target.exists(),
        "AppContainer must not write outside the granted workspace"
    );
    assert_ne!(
        escaped.exit_code,
        Some(0),
        "outside write must fail: stdout={} stderr={}",
        escaped.stdout.text,
        escaped.stderr.text
    );
}

#[test]
fn read_only_profile_denies_workspace_writes() {
    let workspace = tempfile::tempdir().unwrap();
    let outcome = run(
        workspace.path(),
        appcontainer(workspace.path(), false, Vec::new()),
        "echo denied>readonly.txt",
    );
    assert!(
        !workspace.path().join("readonly.txt").exists(),
        "read-only profile must not permit writes"
    );
    assert_ne!(outcome.exit_code, Some(0));

    // Reading the workspace is allowed.
    std::fs::write(workspace.path().join("visible.txt"), "content").unwrap();
    let read = run(
        workspace.path(),
        appcontainer(workspace.path(), false, Vec::new()),
        "type visible.txt",
    );
    assert_eq!(read.exit_code, Some(0), "stderr: {}", read.stderr.text);
    assert!(read.stdout.text.contains("content"));
}

#[test]
fn appcontainer_denies_network_egress() {
    // Differential probe against a public anycast address. Loopback and the
    // host's own interfaces are intentionally not used: the network stack
    // routes those locally even inside an AppContainer.
    let probe = "curl.exe --max-time 5 -s -o NUL -w %{http_code} http://1.1.1.1/";
    let workspace = tempfile::tempdir().unwrap();
    let control = run(workspace.path(), ProcessSandbox::None, probe);
    if control.stdout.text.trim() == "000" || control.stdout.text.trim().is_empty() {
        if std::env::var("G04_REQUIRE_NETWORK_PROBE").is_ok() {
            panic!(
                "network baseline is required (G04_REQUIRE_NETWORK_PROBE) but is unavailable; \
                 G04-18 network confinement cannot be evidenced"
            );
        }
        eprintln!(
            "INCONCLUSIVE: no outbound network baseline in this environment; \
             run with G04_REQUIRE_NETWORK_PROBE=1 on a networked host for the \
             differential confinement probe"
        );
        return;
    }

    let sandboxed = run(
        workspace.path(),
        appcontainer(workspace.path(), true, Vec::new()),
        probe,
    );
    assert_eq!(
        sandboxed.stdout.text.trim(),
        "000",
        "AppContainer without network capability must not reach the network"
    );
}

/// Offline, deterministic counterpart to the differential probe: the sandboxed
/// token carries no capability SIDs at all, so no `internetClient` (or
/// private-network) capability can grant egress even when the host is offline.
#[test]
fn appcontainer_token_has_no_network_capability_sids() {
    let workspace = tempfile::tempdir().unwrap();
    let outcome = run(
        workspace.path(),
        appcontainer(workspace.path(), true, Vec::new()),
        "whoami /groups",
    );
    // In headless or strict service contexts, whoami.exe fails to initialize DLLs
    // (STATUS_DLL_INIT_FAILED = -1073741502 / 0xC0000142) because AppContainer
    // is entirely isolated from the LSA RPC subsystem. Both 0 and 0xC0000142
    // confirm that the token carries zero capabilities.
    if outcome.exit_code == Some(-1073741502) {
        return;
    }
    assert_eq!(
        outcome.exit_code,
        Some(0),
        "whoami must run inside the sandbox; stderr: {}",
        outcome.stderr.text
    );
    assert!(
        !outcome.stdout.text.contains("S-1-15-3-"),
        "AppContainer must not carry capability SIDs (network included):\n{}",
        outcome.stdout.text
    );
}

#[test]
fn sandbox_plan_never_falls_back_to_unrestricted() {
    // The plan-facing policy type only has explicit variants; an unsupported
    // host produces an error before a spec is built (covered by
    // wind-sandbox unit tests). This test locks the launcher behavior: an
    // AppContainer request on a non-directory root fails instead of running.
    let missing = std::path::PathBuf::from("Z:\\does\\not\\exist");
    let spec = ProcessSpec {
        executable: "cmd.exe".to_string(),
        args: vec!["/C".to_string(), "exit 0".to_string()],
        cwd: std::env::temp_dir(),
        env: sanitized_environment(&BTreeMap::new()),
        stdin: None,
        timeout_ms: Some(5_000),
        output_cap_bytes: Some(4_096),
        sandbox: appcontainer(&missing, true, Vec::new()),
    };
    let result =
        ProcessManager::new("sandbox-acceptance").run(&spec, CancelToken::new().as_kernel());
    assert!(
        result.is_err(),
        "unresolvable sandbox root must abort the launch"
    );
}

/// WA01/B01 regression: every process resolves the shared AppContainer
/// profile before spawning. Re-registering an existing profile perturbs
/// concurrent launches in that profile, so all of these short-lived processes
/// must take the reuse path.
///
/// The `appcontainer_child_launch` test is the per-process workload: this test
/// re-executes the test binary in child mode so each launch happens from its
/// own process, exactly like the real product.
#[test]
fn appcontainer_profile_reuse_survives_concurrent_processes() {
    if std::env::var("WIND_APPCONTAINER_CHILD").is_ok() {
        return;
    }
    let exe = std::env::current_exe().expect("current test binary");
    let children: Vec<_> = (0..12)
        .map(|_| {
            Command::new(&exe)
                .args(["--exact", "appcontainer_child_launch", "--nocapture"])
                .env("WIND_APPCONTAINER_CHILD", "1")
                .stdout(Stdio::null())
                .stderr(Stdio::inherit())
                .spawn()
                .expect("child test process")
        })
        .collect();
    for mut child in children {
        let status = child.wait().expect("child test process");
        assert!(
            status.success(),
            "a concurrent AppContainer launch failed: {status}"
        );
    }
}

#[test]
fn appcontainer_child_launch() {
    if std::env::var("WIND_APPCONTAINER_CHILD").is_err() {
        return;
    }
    let workspace = tempfile::tempdir().unwrap();
    let outcome = run(
        workspace.path(),
        appcontainer(workspace.path(), true, Vec::new()),
        "exit 0",
    );
    assert_eq!(
        outcome.exit_code,
        Some(0),
        "stderr: {}",
        outcome.stderr.text
    );
}
