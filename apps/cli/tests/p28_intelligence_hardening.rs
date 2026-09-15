//! P28 — workspace intelligence hardening (`wind_agent_v4.md`, PHASE 9).
//!
//! Verifies the hardened index scope end to end: `wind doctor --json` reports a
//! passing `code_intelligence` check whose count excludes virtualenvs, coverage
//! output, benchmark runs and every rule declared in `.windignore`. The `/context`
//! slash command also surfaces `.windignore` presence.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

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

fn wind() -> Command {
    Command::new(env!("CARGO_BIN_EXE_wind"))
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

fn write(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, contents).unwrap();
}

/// A workspace mixing legitimate sources with every category P28 must ignore.
fn hardened_workspace() -> tempfile::TempDir {
    let ws = tempfile::tempdir().unwrap();
    write(&ws.path().join("config/wind.toml"), VALID_CONFIG);
    write(&ws.path().join("config/providers.toml"), PROVIDER_CONFIG);
    write(
        &ws.path().join(".windignore"),
        "# dependencies are vendored for this fixture\nvendor/\n*.generated.rs\n\n",
    );

    // Indexable: two sources plus one document and one plain source.
    write(&ws.path().join("src/main.rs"), "fn main() {}\n");
    write(&ws.path().join("src/lib.rs"), "pub fn lib() {}\n");
    write(&ws.path().join("README.md"), "# fixture\n");
    write(&ws.path().join("keep.rs"), "fn keep() {}\n");

    // Ignored by the hard-coded directory list.
    for skipped in ["venv", "coverage", "benchmark_runs"] {
        write(&ws.path().join(skipped).join("noise.rs"), "fn noise() {}\n");
    }
    // Ignored only because `.windignore` says so.
    write(&ws.path().join("vendor/dep.rs"), "fn dep() {}\n");
    write(
        &ws.path().join("src/model.generated.rs"),
        "fn generated() {}\n",
    );

    ws
}

fn doctor_json(ws: &Path) -> serde_json::Value {
    let output = wind()
        .args(["--json", "--workspace", ws.to_str().unwrap(), "doctor"])
        .output()
        .expect("run wind doctor");
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    serde_json::from_str(&stdout(&output)).expect("doctor output must be one JSON document")
}

#[test]
fn doctor_code_intelligence_check_excludes_noise() {
    let ws = hardened_workspace();
    let value = doctor_json(ws.path());

    assert_eq!(
        value["checks"]["code_intelligence"], "pass",
        "code_intelligence must pass: {value}"
    );
    assert_eq!(
        value["details"]["code_intelligence"], "indexable files: 4",
        "only src/main.rs, src/lib.rs, README.md and keep.rs are indexable: {value}"
    );
}

#[test]
fn context_slash_command_reports_windignore() {
    let ws = tempfile::tempdir().unwrap();
    write(&ws.path().join("config/providers.toml"), PROVIDER_CONFIG);
    write(&ws.path().join(".windignore"), "vendor/\n");

    let mut command = wind();
    command
        .args(["--workspace", ws.path().to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().expect("spawn wind binary");
    {
        let mut stdin = child.stdin.take().expect("piped stdin");
        let _ = stdin.write_all(b"/context\n/exit\n");
    }
    let output = child.wait_with_output().expect("wait for wind binary");
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let text = stdout(&output);
    assert!(
        text.contains(".windignore : present"),
        "/context must report `.windignore present`:\n{text}"
    );
    assert!(
        text.contains("Index       : READY"),
        "/context must report the built index status:\n{text}"
    );
}

/// P9: once the index is built (opening the runtime on an empty index performs
/// the first full scan), doctor reports files/symbols/edges/generation.
#[test]
fn doctor_reports_index_status_after_build() {
    let ws = hardened_workspace();

    // Any command that opens the runtime performs the first full scan.
    let created = wind()
        .args([
            "--workspace",
            ws.path().to_str().unwrap(),
            "session",
            "create",
        ])
        .output()
        .expect("run wind session create");
    assert_eq!(
        created.status.code(),
        Some(0),
        "stderr: {}",
        stderr(&created)
    );

    let value = doctor_json(ws.path());
    let detail = value["details"]["code_intelligence"].as_str().unwrap();
    assert!(detail.contains("index READY"), "detail: {detail}");
    assert!(detail.contains("files=4"), "detail: {detail}");
    assert!(detail.contains("generation=1"), "detail: {detail}");
    assert!(detail.contains("indexable now=4"), "detail: {detail}");
}
