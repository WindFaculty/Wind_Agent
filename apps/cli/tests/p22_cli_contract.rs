//! P22 — CLI product contract (`docs/contracts/cli.md`).
//!
//! These tests spawn the real `wind` binary and freeze the product surface:
//! deterministic `--help`/`--version`/`--json doctor`, the interactive root
//! default, and the two explicit usage rejections (unknown subcommand and
//! positional root argument). No credentials or providers are required.

use std::fs;
use std::io::Write;
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

fn wind() -> Command {
    Command::new(env!("CARGO_BIN_EXE_wind"))
}

fn run(command: &mut Command) -> Output {
    command.output().expect("run wind binary")
}

fn run_with_stdin(command: &mut Command, input: &str) -> Output {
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

const VALID_CONFIG: &str = r#"
config_version = 1

[runtime]
runtime_root = ".wind"
shutdown_deadline_ms = 5000

[queue]
writer_queue_size = 1024
enqueue_timeout_ms = 250
"#;

/// P25: the interactive contract is only reachable from a *configured*
/// workspace. A scripted provider needs no credential, so the fixture stays
/// self-contained while satisfying the first-run gate.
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

fn workspace_with(config: &str) -> TempDir {
    let ws = tempfile::tempdir().unwrap();
    fs::create_dir_all(ws.path().join("config")).unwrap();
    fs::write(ws.path().join("config/wind.toml"), config).unwrap();
    fs::write(ws.path().join("config/providers.toml"), PROVIDER_CONFIG).unwrap();
    ws
}

#[test]
fn p22_help_is_deterministic_and_exits_zero() {
    let first = run(wind().arg("--help"));
    let second = run(wind().arg("--help"));
    assert_eq!(first.status.code(), Some(0), "stderr: {}", stderr(&first));
    assert_eq!(second.status.code(), Some(0));
    let text = stdout(&first);
    assert_eq!(text, stdout(&second), "--help must be deterministic");
    for needle in ["Usage:", "run", "chat", "doctor", "--json", "interactive"] {
        assert!(text.contains(needle), "--help missing {needle}: {text}");
    }
}

#[test]
fn p22_version_is_deterministic_and_exits_zero() {
    let first = run(wind().arg("--version"));
    let second = run(wind().arg("--version"));
    assert_eq!(first.status.code(), Some(0), "stderr: {}", stderr(&first));
    assert_eq!(second.status.code(), Some(0));
    let text = stdout(&first);
    assert_eq!(text, stdout(&second), "--version must be deterministic");
    assert!(text.starts_with("wind "), "version output: {text}");
    assert!(text.contains("protocol 1"), "version output: {text}");
    assert!(text.contains("schema 1"), "version output: {text}");
}

#[test]
fn p22_bare_wind_opens_interactive_session() {
    let ws = workspace_with(VALID_CONFIG);
    let output = run_with_stdin(
        wind().args(["--workspace", ws.path().to_str().unwrap()]),
        "/exit\n",
    );
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let text = stdout(&output);
    assert!(
        text.contains("WindAgent chat"),
        "bare wind must open the interactive session: {text}"
    );
    assert!(
        !text.contains("Usage:"),
        "bare wind must not be a usage error: {text}"
    );
    assert!(
        !stderr(&output).contains("error:"),
        "bare wind must not print a clap error: {}",
        stderr(&output)
    );
}

#[test]
fn p22_bare_wind_json_mode_has_no_human_output() {
    let ws = workspace_with(VALID_CONFIG);
    let output = run_with_stdin(
        wind().args(["--json", "--workspace", ws.path().to_str().unwrap()]),
        "/exit\n",
    );
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert!(
        stdout(&output).is_empty(),
        "--json must not print a human banner: {}",
        stdout(&output)
    );
}

#[test]
fn p22_json_doctor_is_deterministic_and_parseable() {
    let ws = workspace_with(VALID_CONFIG);
    let doctor = || {
        run(wind().args([
            "--json",
            "--workspace",
            ws.path().to_str().unwrap(),
            "doctor",
        ]))
    };
    let first = doctor();
    let second = doctor();
    assert_eq!(first.status.code(), Some(0), "stderr: {}", stderr(&first));
    assert_eq!(second.status.code(), Some(0), "stderr: {}", stderr(&second));
    assert_eq!(
        stdout(&first),
        stdout(&second),
        "--json doctor must be deterministic"
    );
    let value: serde_json::Value = serde_json::from_str(&stdout(&first)).expect("doctor JSON");
    assert_eq!(value["status"], "ok");
    assert_eq!(value["checks"]["config"], "pass");
}

#[test]
fn p22_root_positional_argument_is_rejected() {
    let output = run(wind().arg("fix the login bug"));
    assert_eq!(output.status.code(), Some(2));
    let combined = format!("{}{}", stdout(&output), stderr(&output));
    assert!(
        combined.contains("unrecognized subcommand") || combined.contains("unexpected argument"),
        "root positional must be a usage error: {combined}"
    );
}

#[test]
fn p22_unknown_subcommand_is_usage_error() {
    let output = run(wind().arg("teleport"));
    assert_eq!(output.status.code(), Some(2));
    let combined = format!("{}{}", stdout(&output), stderr(&output));
    assert!(combined.contains("teleport"), "{combined}");
}

#[test]
fn p22_exit_codes_are_frozen() {
    use wind_cli::exit;
    assert_eq!(exit::OK, 0);
    assert_eq!(exit::INVALID, 2);
    assert_eq!(exit::POLICY_DENIED, 10);
    assert_eq!(exit::APPROVAL_PENDING, 11);
    assert_eq!(exit::CANCELLED, 12);
    assert_eq!(exit::VERIFICATION_FAILED, 13);
    assert_eq!(exit::CONFLICT, 14);
    assert_eq!(exit::INTERNAL, 70);
}
