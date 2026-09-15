//! P30 — `wind doctor` as the primary health gate, the locked exit-code
//! taxonomy, and the global `--debug` logging switch (`wind_agent_v4.md`,
//! PHASE 11, 12 and 13).
//!
//! These tests spawn the real `wind` binary against temp workspaces. A scripted
//! provider needs no credential, so the fixtures stay self-contained and
//! offline while satisfying the first-run gate.
//!
//! Frozen behaviors:
//! * human `wind doctor` renders a deterministic check list closed by `READY`;
//! * `wind --json doctor` is a single parseable document carrying every check
//!   status plus the final status;
//! * the invariant "doctor READY ⇒ bare `wind` boots" holds;
//! * `--debug` routes verbose logs to stderr without corrupting stdout.

use std::fs;
use std::io::Write;
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

const VALID_CONFIG: &str = r#"
config_version = 1

[runtime]
runtime_root = ".wind"
shutdown_deadline_ms = 5000

[queue]
writer_queue_size = 1024
enqueue_timeout_ms = 250
"#;

const PROVIDER_CONFIG: &str = r#"
config_version = 1
default_instance = "scripted-main"

[[instance]]
id = "scripted-main"
provider = "scripted"
protocol = "scripted"
model = "scripted/main"
scenario = "text-basic"
"#;

struct Harness {
    workspace: TempDir,
    global: TempDir,
}

impl Harness {
    fn new() -> Self {
        let workspace = tempfile::tempdir().unwrap();
        fs::create_dir_all(workspace.path().join("config")).unwrap();
        fs::write(workspace.path().join("config/wind.toml"), VALID_CONFIG).unwrap();
        fs::write(
            workspace.path().join("config/providers.toml"),
            PROVIDER_CONFIG,
        )
        .unwrap();
        Self {
            workspace,
            global: tempfile::tempdir().unwrap(),
        }
    }

    /// A command rooted at this workspace with an isolated global config
    /// directory, so the host machine's configuration never leaks in.
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_wind"));
        command.env("WIND_GLOBAL_CONFIG_DIR", self.global.path());
        command.arg("--workspace").arg(self.workspace.path());
        command.args(args);
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().expect("wind runs")
    }

    fn run_json(&self, args: &[&str]) -> serde_json::Value {
        let mut full: Vec<&str> = vec!["--json"];
        full.extend_from_slice(args);
        let output = self.run(&full);
        assert!(
            output.status.success(),
            "wind {full:?} failed: {}",
            stderr(&output)
        );
        serde_json::from_slice(&output.stdout).expect("json output")
    }

    fn chat(&self, input: &str) -> Output {
        run_with_stdin(self.command(&[]), input)
    }
}

fn run_with_stdin(mut command: Command, input: &str) -> Output {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().expect("spawn wind binary");
    {
        let mut stdin = child.stdin.take().expect("piped stdin");
        let _ = stdin.write_all(input.as_bytes());
    }
    child.wait_with_output().expect("wait for wind binary")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

/// PHASE 11: a valid workspace renders the deterministic check list and closes
/// with `READY` on a zero exit code.
#[test]
fn doctor_human_reports_ready() {
    let harness = Harness::new();
    let output = harness.run(&["doctor"]);
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let text = stdout(&output);

    assert!(
        text.starts_with("Wind Doctor"),
        "doctor must open with the Wind Doctor header:\n{text}"
    );
    for needle in [
        "[PASS] version:",
        "[PASS] os:",
        "[PASS] workspace:",
        "[PASS] storage:",
        "[PASS] providers:",
        "[PASS] provider_credential:",
        "[PASS] code_intelligence:",
        "schema:",
        "READY",
    ] {
        assert!(text.contains(needle), "missing {needle:?}:\n{text}");
    }
    assert!(
        !text.contains("FAILED"),
        "READY run must not print FAILED:\n{text}"
    );
}

/// PHASE 11: an invalid environment closes with `FAILED` and a non-zero exit.
#[test]
fn doctor_human_reports_failed_when_workspace_is_invalid() {
    let workspace = tempfile::tempdir().unwrap();
    fs::create_dir_all(workspace.path().join("config")).unwrap();
    fs::write(
        workspace.path().join("config/wind.toml"),
        "[queue]\nwriter_queue_size = 0\n",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_wind"))
        .args(["--workspace", workspace.path().to_str().unwrap(), "doctor"])
        .output()
        .expect("wind runs");
    assert_eq!(output.status.code(), Some(2), "stderr: {}", stderr(&output));
    let text = stdout(&output);
    assert!(
        text.contains("FAILED"),
        "failed doctor must say FAILED:\n{text}"
    );
    assert!(
        text.contains("queue.writer_queue_size"),
        "the failing field must be visible:\n{text}"
    );
}

/// PHASE 11: `wind --json doctor` is a single document carrying every check
/// status and the final status.
#[test]
fn doctor_json_has_all_checks_and_status() {
    let harness = Harness::new();
    let value = harness.run_json(&["doctor"]);

    assert_eq!(value["status"], "ok", "doctor status: {value}");
    let checks = value["checks"]
        .as_object()
        .expect("checks must be an object");
    for name in [
        "version",
        "os",
        "workspace",
        "config",
        "providers",
        "provider_credential",
        "storage",
        "code_intelligence",
        "schema",
    ] {
        assert!(
            checks.get(name).and_then(|v| v.as_str()).is_some(),
            "check {name:?} missing a status: {value}"
        );
    }
    assert_eq!(checks["version"], "pass");
    assert_eq!(checks["workspace"], "pass");
    assert_eq!(checks["providers"], "pass");
    assert_eq!(checks["storage"], "pass");
}

/// PHASE 11 invariant: when doctor reports READY, the interactive entry point
/// must boot without a startup crash.
#[test]
fn ready_doctor_implies_wind_boots() {
    let harness = Harness::new();

    let doctor = harness.run(&["doctor"]);
    assert_eq!(doctor.status.code(), Some(0), "stderr: {}", stderr(&doctor));
    assert!(
        stdout(&doctor).contains("READY"),
        "precondition: doctor must be READY:\n{}",
        stdout(&doctor)
    );

    let output = harness.chat("/exit\n");
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let text = stdout(&output);
    assert!(
        text.contains("Wind Agent"),
        "bare wind must boot after READY:\n{text}"
    );
}

#[test]
fn doctor_rejects_unconfigured_workspace() {
    let workspace = tempfile::tempdir().unwrap();
    let global = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_wind"))
        .env("WIND_GLOBAL_CONFIG_DIR", global.path())
        .args([
            "--workspace",
            workspace.path().to_str().unwrap(),
            "--json",
            "doctor",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["checks"]["providers"], "fail");
    assert!(value["details"]["providers"]
        .as_str()
        .unwrap()
        .contains("wind setup"));
}

/// PHASE 13: `--debug` emits verbose diagnostics on stderr while stdout keeps
/// its exact machine-readable contract.
#[test]
fn debug_logs_go_to_stderr_without_corrupting_stdout() {
    let harness = Harness::new();
    let output = harness.run(&["--debug", "--json", "doctor"]);
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));

    // stdout is untouched: it is still exactly one valid doctor document.
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout must stay valid JSON under --debug");
    assert_eq!(value["status"], "ok", "{value}");

    // stderr carries the verbose debug record.
    let err = stderr(&output);
    assert!(
        err.contains("cli.debug.enabled") || err.to_lowercase().contains("debug"),
        "verbose debug output missing from stderr:\n{err}"
    );
}

/// Non-debug runs stay concise: the first-run failure tells the user exactly
/// what to run instead of dumping a raw error.
#[test]
fn first_run_failure_is_actionable() {
    let workspace = tempfile::tempdir().unwrap();
    let global = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_wind"))
        .env("WIND_GLOBAL_CONFIG_DIR", global.path())
        .args([
            "--workspace",
            workspace.path().to_str().unwrap(),
            "run",
            "hi",
        ])
        .output()
        .expect("wind runs");

    assert_eq!(output.status.code(), Some(2), "stderr: {}", stderr(&output));
    let err = stderr(&output);
    assert!(
        err.contains("wind setup"),
        "the error must point at `wind setup`:\n{err}"
    );
    assert!(
        !err.contains("RUST_BACKTRACE") && !err.contains("panicked"),
        "default errors must not dump a backtrace:\n{err}"
    );
}

/// PHASE 12: the product exit-code taxonomy is frozen.
#[test]
fn exit_taxonomy_is_frozen() {
    use wind_cli::exit;
    assert_eq!(exit::OK, 0);
    assert_eq!(exit::INVALID, 2);
    assert_eq!(exit::POLICY_DENIED, 10);
    assert_eq!(exit::APPROVAL_PENDING, 11);
    assert_eq!(exit::CANCELLED, 12);
    assert_eq!(exit::VERIFICATION_FAILED, 13);
    assert_eq!(exit::CONFLICT, 14);
    assert_eq!(exit::WORKSPACE_ERROR, 20);
    assert_eq!(exit::INTERNAL, 70);
}
