//! P25 — first-run experience, provider and secret UX (`wind_agent_v4.md`,
//! PHASE 4 & PHASE 5).
//!
//! Spawns the real `wind` binary in isolated workspaces with an empty global
//! configuration directory, so the host machine's `%APPDATA%\WindAgent` never
//! leaks into the assertions. Credential mutations are serialized with a
//! process-local lock because they touch the shared Windows Credential Manager.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Mutex;
use tempfile::TempDir;

/// Serializes tests that mutate `WindAgent/<provider>` in the OS store.
static CREDENTIAL_LOCK: Mutex<()> = Mutex::new(());

fn wind() -> Command {
    Command::new(env!("CARGO_BIN_EXE_wind"))
}

fn run(command: &mut Command) -> Output {
    command.output().expect("run wind binary")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

fn combined(output: &Output) -> String {
    format!("{}{}", stdout(output), stderr(output))
}

/// An empty directory (no `config/`, no markers) used as a workspace root.
fn empty_dir() -> TempDir {
    tempfile::tempdir().unwrap()
}

/// A `wind` command rooted at `workspace` with an isolated global config dir.
fn wind_in(workspace: &Path, global: &Path) -> Command {
    let mut command = wind();
    command
        .current_dir(workspace)
        .env("WIND_GLOBAL_CONFIG_DIR", global)
        .env(
            "WIND_CREDENTIAL_NAMESPACE",
            format!(
                "WindAgent-test-{}",
                workspace.file_name().unwrap().to_string_lossy()
            ),
        );
    command
}

fn acquire_lock() -> std::sync::MutexGuard<'static, ()> {
    CREDENTIAL_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

#[test]
fn first_run_unconfigured_suggests_setup() {
    let ws = empty_dir();
    let global = empty_dir();

    let output = run(&mut wind_in(ws.path(), global.path()));
    assert_eq!(
        output.status.code(),
        Some(2),
        "first run must exit INVALID (2); stderr: {}",
        stderr(&output)
    );
    let text = combined(&output);
    assert!(
        text.contains("Wind Agent is not configured."),
        "missing onboarding message: {text}"
    );
    assert!(
        text.contains("wind setup"),
        "onboarding must point at `wind setup`: {text}"
    );
}

#[test]
fn first_run_unconfigured_json_mode() {
    let ws = empty_dir();
    let global = empty_dir();

    let output = run(wind_in(ws.path(), global.path()).arg("--json"));
    assert_eq!(
        output.status.code(),
        Some(2),
        "json first run must exit INVALID (2); stderr: {}",
        stderr(&output)
    );
    let value: serde_json::Value =
        serde_json::from_str(&stdout(&output)).expect("structured JSON on stdout");
    assert_eq!(value["status"], "NOT_CONFIGURED");
    assert_eq!(
        value["message"],
        "Wind Agent is not configured. Run: wind setup"
    );
}

#[test]
fn auth_lifecycle() {
    let _guard = acquire_lock();
    let ws = empty_dir();
    let global = empty_dir();
    let secret = "p25-secret-do-not-leak-0123456789abcdef";

    // Clean slate so a leftover credential cannot mask behavior.
    let _ = run(wind_in(ws.path(), global.path()).args(["auth", "remove", "openrouter"]));

    let set =
        run(wind_in(ws.path(), global.path()).args(["auth", "set", "openrouter", "--key", secret]));
    assert_eq!(set.status.code(), Some(0), "stderr: {}", stderr(&set));
    assert!(
        stdout(&set).contains("Credential for 'openrouter' stored in Windows Credential Manager."),
        "set output: {}",
        stdout(&set)
    );
    assert!(
        !stdout(&set).contains(secret),
        "set must not echo the secret"
    );

    let status = run(wind_in(ws.path(), global.path()).args(["auth", "status"]));
    assert_eq!(status.status.code(), Some(0), "stderr: {}", stderr(&status));
    let status_text = stdout(&status);
    assert!(status_text.contains("openrouter"), "status: {status_text}");
    assert!(status_text.contains("CONFIGURED"), "status: {status_text}");
    assert!(
        !status_text.contains(secret),
        "status must never leak the secret: {status_text}"
    );

    let remove = run(wind_in(ws.path(), global.path()).args(["auth", "remove", "openrouter"]));
    assert_eq!(remove.status.code(), Some(0), "stderr: {}", stderr(&remove));
    assert!(
        stdout(&remove).contains("removed from Windows Credential Manager."),
        "remove output: {}",
        stdout(&remove)
    );

    let after = run(wind_in(ws.path(), global.path()).args(["auth", "status"]));
    let after_text = stdout(&after);
    assert!(
        after_text.contains("MISSING"),
        "status after remove: {after_text}"
    );
    assert!(!after_text.contains(secret));
}

#[test]
fn setup_non_interactive_creates_config() {
    let _guard = acquire_lock();
    let ws = empty_dir();
    let global = empty_dir();

    let _ = run(wind_in(ws.path(), global.path()).args(["auth", "remove", "openrouter"]));

    let output = run(wind_in(ws.path(), global.path()).args([
        "setup",
        "--local",
        "--provider",
        "openrouter",
        "--model",
        "openai/gpt-4o-mini",
        "--key",
        "test-key",
    ]));
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("Wind Agent configuration saved."), "{text}");
    assert!(text.contains("openrouter"), "{text}");
    assert!(text.contains("openai/gpt-4o-mini"), "{text}");

    let path: PathBuf = ws.path().join("config").join("providers.toml");
    let content = fs::read_to_string(&path).expect("setup must write config/providers.toml");
    assert!(
        content.contains("default_instance = \"openrouter-main\""),
        "{content}"
    );
    assert!(
        content.contains("credential_ref = \"secret://openrouter\""),
        "{content}"
    );
    assert!(
        content.contains("model = \"openai/gpt-4o-mini\""),
        "{content}"
    );
    assert!(
        !content.contains("test-key"),
        "the credential must never be written to providers.toml: {content}"
    );

    // The credential is now resolvable from the OS store.
    let status = run(wind_in(ws.path(), global.path()).args(["auth", "status"]));
    assert!(
        stdout(&status).contains("CONFIGURED"),
        "{}",
        stdout(&status)
    );

    let _ = run(wind_in(ws.path(), global.path()).args(["auth", "remove", "openrouter"]));
}

#[test]
fn config_set_updates_model() {
    let ws = empty_dir();
    let global = empty_dir();

    // Generate a config without a credential (non-interactive, no --key).
    let setup = run(wind_in(ws.path(), global.path()).args([
        "setup",
        "--provider",
        "openrouter",
        "--model",
        "openai/gpt-4o-mini",
    ]));
    assert_eq!(setup.status.code(), Some(0), "stderr: {}", stderr(&setup));

    let new_model = "openrouter/z-ai/glm-5.3-flash";
    let output = run(wind_in(ws.path(), global.path()).args(["config", "set", "model", new_model]));
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains(new_model), "{}", stdout(&output));

    let path = global.path().join("providers.toml");
    let content = fs::read_to_string(&path).expect("providers.toml");
    let doc: toml::Value = content.parse().expect("valid toml after set");
    assert_eq!(doc["agent"]["model"].as_str(), Some(new_model));
    let instances = doc["instance"].as_array().expect("instance array");
    assert!(
        instances.iter().any(|instance| {
            instance["id"].as_str() == Some("openrouter-main")
                && instance["model"].as_str() == Some(new_model)
        }),
        "default instance model must be updated: {content}"
    );
}
