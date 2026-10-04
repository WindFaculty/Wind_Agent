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

/// Same as [`run`], but launches the program directly instead of handing a
/// script to `cmd.exe /C`.
///
/// Two separate failures make the `cmd.exe` route wrong, and it is worth keeping
/// them apart because only the second is about this helper.
///
/// The launcher is *not* the problem. `resolve_executable`
/// (`wind-platform/src/os/windows/launcher.rs:306-318`) puts
/// `%SystemRoot%\System32` and `%SystemRoot%` at the head of its candidate list
/// and only then walks the inherited PATH, so the `cmd.exe` we asked for was
/// resolved to the right binary.
///
/// The problem is that resolving `cmd.exe` says nothing about what runs *inside*
/// it. `cmd.exe /C whoami /groups` performs its own PATH lookup for `whoami`,
/// using the environment the process was handed -- and `sanitized_environment`
/// copies the parent's PATH verbatim
/// (`infrastructure/platform/wind-platform/src/process/env.rs:10-13`). Under
/// a Git-for-Windows shell that PATH has `Git\usr\bin` ahead of System32, so
/// cmd.exe selects Git's MSYS2 `whoami.exe`. It imports `msys-2.0.dll` and
/// `msys-intl-8.dll` from its own directory, which lies outside the read surface
/// this container is granted, so the loader fails with STATUS_DLL_INIT_FAILED.
/// A bare name inside a script is therefore resolved by the wrong component.
///
/// Second, independent problem: the launcher quotes every argument with
/// `CommandLineToArgvW` rules, which `cmd.exe` does not share. A quoted path
/// inside a script arrives as a literal `\"...\"` and cmd reports "is not
/// recognized as an internal or external command" -- which is what happened on
/// the first attempt to fix this by quoting the absolute path.
///
/// Launching the program ourselves removes both: there is no second lookup to
/// get wrong, and no second parser to disagree with the first.
fn run_program(
    cwd: &Path,
    sandbox: ProcessSandbox,
    executable: &Path,
    args: Vec<String>,
) -> ProcessOutcome {
    let spec = ProcessSpec {
        executable: executable.to_string_lossy().to_string(),
        args,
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
    assert!(
        control.stdout.text.trim() != "000" && !control.stdout.text.trim().is_empty(),
        "INCONCLUSIVE: outbound network baseline unavailable; network confinement cannot be evidenced"
    );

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
    // Resolve `whoami` to the Windows binary and launch it directly. Handing a
    // bare `whoami` to `cmd.exe /C` makes *cmd.exe* do the PATH lookup, using
    // the environment this process was handed; `sanitized_environment` copies
    // the parent's PATH verbatim
    // (`infrastructure/platform/wind-platform/src/process/env.rs:10-13`), and
    // under a Git-for-Windows shell that PATH has `Git\usr\bin` ahead of
    // System32. So cmd.exe selects Git's MSYS2 `whoami.exe`, which imports
    // `msys-2.0.dll` and `msys-intl-8.dll` from its own directory -- outside the
    // read surface this container is granted (`read_roots` is empty below) --
    // and the loader fails with STATUS_DLL_INIT_FAILED (0xC0000142). The
    // process dies *before* the assertion below is evaluated: a failure for a
    // reason unrelated to what this test checks. See `run_program` for why the
    // launch skips `cmd.exe`.
    let system_root = std::env::var("SystemRoot").expect("SystemRoot is set on Windows");
    let whoami = Path::new(&system_root).join("System32").join("whoami.exe");
    assert!(
        whoami.is_file(),
        "Windows whoami must exist at {}",
        whoami.display()
    );

    let workspace = tempfile::tempdir().unwrap();
    let outcome = run_program(
        workspace.path(),
        appcontainer(workspace.path(), true, Vec::new()),
        &whoami,
        vec!["/groups".to_string()],
    );
    assert_eq!(
        outcome.exit_code,
        Some(0),
        "whoami must run inside the sandbox; stderr: {}",
        outcome.stderr.text
    );

    // The assertion below is a NEGATIVE one, so on its own it is satisfied by
    // an empty stdout -- and `exit_code == 0` does not rule that out. A test
    // that passes because whoami printed nothing has measured nothing, which
    // is the 0-empty / 0-real confusion wearing a green tick. So first require
    // positive evidence that the group enumeration actually ran: `whoami
    // /groups` lists `Everyone` (S-1-1-0) and the built-in groups (S-1-5-*).
    // Without this, dropping the sandbox entirely would leave the test green.
    assert!(
        outcome.stdout.text.contains("S-1-5-") || outcome.stdout.text.contains("S-1-1-0"),
        "whoami /groups must actually print the token's groups, or the \
         AppContainer-SID check below is vacuous. stdout was:\n{}",
        outcome.stdout.text
    );
    assert!(
        !outcome.stdout.text.contains("S-1-15-3-"),
        "AppContainer must not carry capability SIDs (network included):\n{}",
        outcome.stdout.text
    );
}

#[test]
fn sandbox_plan_never_falls_back_to_unrestricted() {
    // A real workspace makes profile provisioning the decision point. If the
    // host cannot provision AppContainer, the marker must never be created by
    // an unrestricted fallback process.
    let workspace = tempfile::tempdir().unwrap();
    let marker = workspace.path().join("child-ran.txt");
    let spec = ProcessSpec {
        executable: "cmd.exe".to_string(),
        args: vec!["/C".to_string(), "echo child>child-ran.txt".to_string()],
        cwd: workspace.path().to_path_buf(),
        env: sanitized_environment(&BTreeMap::new()),
        stdin: None,
        timeout_ms: Some(5_000),
        output_cap_bytes: Some(4_096),
        sandbox: appcontainer(workspace.path(), true, Vec::new()),
    };
    let result =
        ProcessManager::new("sandbox-acceptance").run(&spec, CancelToken::new().as_kernel());
    match result {
        Ok(outcome) => {
            assert_eq!(
                outcome.exit_code,
                Some(0),
                "stderr: {}",
                outcome.stderr.text
            );
            assert!(marker.exists(), "sandboxed child must have run");
        }
        Err(_) => assert!(!marker.exists(), "failed sandbox launch ran the child"),
    }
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
                .args([
                    "--exact",
                    "appcontainer_child_launch",
                    "--ignored",
                    "--nocapture",
                ])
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
#[ignore = "helper invoked only by appcontainer_profile_reuse_survives_concurrent_processes"]
fn appcontainer_child_launch() {
    assert_eq!(std::env::var("WIND_APPCONTAINER_CHILD").as_deref(), Ok("1"));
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
