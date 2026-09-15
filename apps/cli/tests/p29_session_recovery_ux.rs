//! P29 — session / resume / recovery UX (`wind_agent_v4.md`, PHASE 10).
//!
//! Freezes three behaviors:
//! * the interactive "Previous session found … Resume? [Y/n]" contract,
//!   exercised through the renderer seam without a real TTY;
//! * deterministic create+start for machine mode and piped (non-TTY) runners;
//! * the human-mode crash-recovery summary, whose "0 unsafe tool operations
//!   replayed" line reflects the durable no-blind-replay invariant.

use std::fs;
use std::io::Write;
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;
use wind_cli::commands::chat::read_resume_choice;
use wind_runtime::SessionId;

/// The scripted provider needs no credential, so the first-run gate (P25) is
/// satisfied while the fixtures stay self-contained and offline.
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

    /// A `wind` command rooted at this workspace with an isolated global config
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

    fn run_ok(&self, args: &[&str]) -> Output {
        let output = self.run(args);
        assert!(
            output.status.success(),
            "wind {args:?} failed: {}",
            stderr(&output)
        );
        output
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

    fn chat_json(&self, input: &str) -> Output {
        run_with_stdin(self.command(&["--json"]), input)
    }

    /// Create + start a session and return its id.
    fn started_session(&self) -> String {
        let created = self.run_json(&["session", "create"]);
        let session_id = created["result"]["session_id"]
            .as_str()
            .unwrap()
            .to_string();
        self.run_ok(&["session", "start", &session_id]);
        session_id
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

/// The interactive contract rendered by the prompt seam, independent of TTY.
#[test]
fn resume_prompt_accepts_yes_and_empty() {
    let session = SessionId::new("ses_p29_resume").unwrap();
    for answer in ["y\n", "Y\n", "yes\n", "\n"] {
        let mut input = std::io::Cursor::new(answer.as_bytes().to_vec());
        let mut output = Vec::new();
        assert!(
            read_resume_choice(&session, &mut input, &mut output),
            "answer {answer:?} must resume the previous session"
        );
        let text = String::from_utf8(output).unwrap();
        assert!(
            text.contains("Previous session found (ses_p29_resume)."),
            "prompt must name the session:\n{text}"
        );
        assert!(
            text.contains("Resume? [Y/n]"),
            "prompt must ask Resume? [Y/n]:\n{text}"
        );
    }
}

#[test]
fn resume_prompt_declines_no_and_eof() {
    let session = SessionId::new("ses_p29_resume").unwrap();
    for answer in ["n\n", "N\n", "no\n", "maybe\n"] {
        let mut input = std::io::Cursor::new(answer.as_bytes().to_vec());
        let mut output = Vec::new();
        assert!(
            !read_resume_choice(&session, &mut input, &mut output),
            "answer {answer:?} must decline the previous session"
        );
    }
    // A closed stdin is not consent.
    let mut input = std::io::Cursor::new(Vec::<u8>::new());
    let mut output = Vec::new();
    assert!(!read_resume_choice(&session, &mut input, &mut output));
}

/// Piped stdin is not a TTY: bare `wind` must keep the deterministic
/// create+start behavior instead of prompting.
#[test]
fn non_interactive_chat_creates_fresh_session() {
    let harness = Harness::new();
    let previous = harness.started_session();
    harness.run_ok(&["session", "pause", &previous]);

    let output = harness.chat("/exit\n");
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let text = stdout(&output);
    assert!(
        !text.contains("Resume?"),
        "a piped runner must never prompt:\n{text}"
    );

    let listed = harness.run_json(&["session", "list"]);
    assert_eq!(
        listed.as_array().unwrap().len(),
        2,
        "a fresh session must be created in addition to the previous one: {listed}"
    );

    // The previous session is untouched: no silent resume happened.
    let shown = harness.run_json(&["session", "show", &previous]);
    assert_eq!(shown["state"], "PAUSED");
}

/// Machine mode is silent and deterministic; it never prompts and still creates
/// a fresh session when no `--session` is passed.
#[test]
fn json_mode_never_prompts_and_stays_silent() {
    let harness = Harness::new();
    let previous = harness.started_session();

    let output = harness.chat_json("/exit\n");
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let text = stdout(&output);
    assert!(
        text.trim().is_empty(),
        "--json chat must emit no human text:\n{text}"
    );

    let listed = harness.run_json(&["session", "list"]);
    assert_eq!(
        listed.as_array().unwrap().len(),
        2,
        "machine mode still creates a fresh session: {listed}"
    );
    let shown = harness.run_json(&["session", "show", &previous]);
    assert_eq!(shown["state"], "ACTIVE");
}

/// Crash recovery presentation: a non-terminal turn reconciled at startup is
/// summarized, and the no-blind-replay invariant is stated explicitly.
#[test]
fn recovery_summary_is_presented_in_human_mode() {
    let harness = Harness::new();
    let session = harness.started_session();

    // Seed an in-flight (non-terminal) turn. The next runtime open reconciles
    // it into RECOVERY_HOLD and counts one recovery event.
    let seeded = harness.run_ok(&["debug", "seed-turn", &session]);
    assert!(seeded.status.success(), "stderr: {}", stderr(&seeded));

    let output = harness.chat("/exit\n");
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let text = stdout(&output);
    for needle in [
        "Recovered previous session.",
        "interrupted model request(s) detected.",
        "1 recovery event(s) reconciled.",
        "0 unsafe tool operations replayed.",
    ] {
        assert!(text.contains(needle), "missing {needle:?}:\n{text}");
    }
}

/// The explicit `--session` path keeps working, and a PAUSED session is still
/// rejected (chat requires ACTIVE) exactly as before.
#[test]
fn explicit_paused_session_still_requires_resume() {
    let harness = Harness::new();
    let session = harness.started_session();
    harness.run_ok(&["session", "pause", &session]);

    let output = harness.run(&["chat", "--session", &session]);
    assert_eq!(
        output.status.code(),
        Some(14),
        "stderr: {}",
        stderr(&output)
    );
    let combined = format!("{}{}", stdout(&output), stderr(&output));
    assert!(
        combined.contains("chat requires ACTIVE"),
        "explicit paused session must be a conflict:\n{combined}"
    );
}
