//! P26 — default `wind` interactive experience (`wind_agent_v4.md`, PHASE 6).
//!
//! Spawns the real `wind` binary against an isolated, credential-free scripted
//! provider workspace so the first-run gate is satisfied while the interactive
//! startup banner and the REPL slash commands are exercised end to end.

use std::fs;
use std::io::Write;
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

fn wind() -> Command {
    Command::new(env!("CARGO_BIN_EXE_wind"))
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

/// The scripted provider needs no credential, so the fixture stays
/// self-contained while satisfying the P25 first-run gate.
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

fn configured_workspace() -> TempDir {
    let ws = tempfile::tempdir().unwrap();
    fs::create_dir_all(ws.path().join("config")).unwrap();
    fs::write(ws.path().join("config/providers.toml"), PROVIDER_CONFIG).unwrap();
    ws
}

fn interactive(ws: &TempDir, input: &str) -> Output {
    run_with_stdin(
        wind().args(["--workspace", ws.path().to_str().unwrap()]),
        input,
    )
}

#[test]
fn interactive_startup_banner_displayed() {
    let ws = configured_workspace();
    let output = interactive(&ws, "/exit\n");
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let text = stdout(&output);
    // Collapse the aligned banner padding so labels can be asserted exactly.
    let compact = text.split_whitespace().collect::<Vec<_>>().join(" ");
    for needle in ["Wind Agent", "Workspace :", "Model :", "Session :"] {
        assert!(
            compact.contains(needle),
            "startup banner missing {needle:?}:\n{text}"
        );
    }
    assert!(
        text.contains("Type /help for available commands."),
        "banner must point at /help:\n{text}"
    );
    // The banner must stay compact, not dump architecture/config.
    assert!(
        !text.contains("[config]"),
        "banner must not dump configuration:\n{text}"
    );
}

#[test]
fn slash_command_help() {
    let ws = configured_workspace();
    let output = interactive(&ws, "/help\n/exit\n");
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("Available commands:"), "{text}");
    for needle in ["/status", "/model", "/tools", "/usage", "/exit"] {
        assert!(text.contains(needle), "/help missing {needle}:\n{text}");
    }
}

#[test]
fn slash_command_session_and_model() {
    let ws = configured_workspace();
    let output = interactive(&ws, "/session\n/model\n/exit\n");
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let text = stdout(&output);
    assert!(
        text.contains("Session: "),
        "/session must print the active session id:\n{text}"
    );
    assert!(
        text.contains("scripted/main"),
        "/model must print the selected model:\n{text}"
    );
    assert!(
        text.contains("scripted-main"),
        "/model must list provider instances:\n{text}"
    );
}

#[test]
fn slash_command_usage_and_tools() {
    let ws = configured_workspace();
    let output = interactive(&ws, "/tools\n/usage\n/exit\n");
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("Tools ("), "/tools must list tools:\n{text}");
    assert!(
        text.contains("Usage for session "),
        "/usage must report session usage:\n{text}"
    );
}

#[test]
fn json_mode_remains_silent_from_banner() {
    let ws = configured_workspace();
    for input in ["/exit\n", ""] {
        let output = run_with_stdin(
            wind().args(["--json", "--workspace", ws.path().to_str().unwrap()]),
            input,
        );
        assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
        let text = stdout(&output);
        for needle in ["Wind Agent", "Workspace :", "Type /help", "> "] {
            assert!(
                !text.contains(needle),
                "--json must not print human text {needle:?}:\n{text}"
            );
        }
    }
}
