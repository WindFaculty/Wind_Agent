//! P31 — performance pass and fast startup (`wind_agent_v4.md`, PHASE 14).
//!
//! Before this phase every CLI invocation scanned the whole workspace and
//! SHA-256 hashed every file inside `WorkspaceIntelligence::open`. The pass
//! reuses the persisted SQLite index when it already holds facts, so a warm
//! start never re-scans; a cold start (empty/corrupt index) still builds it.
//!
//! Frozen behaviors:
//! * a warm runtime open reuses the persisted index and stays well under the
//!   1s startup budget;
//! * a file that appears between sessions is *not* indexed at startup, proving
//!   the scan was skipped (mutations refresh on demand instead);
//! * `wind debug startup` reports `open_ms` and the reused `indexed_files`.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use wind_runtime::{LoggingMode, RuntimeOptions, WindRuntime};

fn write(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, contents).unwrap();
}

/// A workspace with enough sources that a full scan + hash is measurable.
fn workspace() -> TempDir {
    let ws = tempfile::tempdir().unwrap();
    for i in 0..24 {
        write(
            &ws.path().join(format!("src/module_{i}.rs")),
            &format!("pub fn function_{i}() -> u32 {{ {i} }}\n"),
        );
    }
    ws
}

fn open(root: &Path) -> WindRuntime {
    let mut options = RuntimeOptions::new(root);
    options.env = Some(BTreeMap::new());
    options.logging_mode = LoggingMode::External;
    WindRuntime::open(options).expect("runtime opens")
}

/// PHASE 14: a second open against a persisted index must be fast and must not
/// rebuild what the first open already stored.
#[test]
fn warm_startup_reuses_persisted_index_and_is_fast() {
    let ws = workspace();

    let cold = open(ws.path());
    let indexed = cold.tools.indexed_files();
    assert!(
        indexed >= 24,
        "cold start must index the sources: {indexed}"
    );
    cold.shutdown().unwrap();

    let started = Instant::now();
    let warm = open(ws.path());
    let elapsed = started.elapsed();

    assert_eq!(
        warm.tools.indexed_files(),
        indexed,
        "warm start must reuse the persisted facts"
    );
    assert!(
        elapsed < Duration::from_millis(1000),
        "warm startup took {elapsed:?}, expected < 1000ms"
    );
    warm.shutdown().unwrap();
}

/// PHASE 14 rule: never refresh the whole index at startup unless the index is
/// empty. A file created between sessions is therefore invisible until the
/// next on-demand refresh — and opening must still succeed.
#[test]
fn warm_startup_does_not_rescan_the_workspace() {
    let ws = workspace();

    let cold = open(ws.path());
    let indexed = cold.tools.indexed_files();
    assert!(
        indexed >= 24,
        "cold start must index the sources: {indexed}"
    );
    cold.shutdown().unwrap();

    write(
        &ws.path().join("src/added_between_sessions.rs"),
        "pub fn added_between_sessions() {}\n",
    );

    let warm = open(ws.path());
    assert_eq!(
        warm.tools.indexed_files(),
        indexed,
        "startup must skip the scan; the new file is picked up on demand"
    );
    warm.shutdown().unwrap();
}

/// PHASE 14 diagnostics: the maintainer command reports the timed open and the
/// reused index size, so the pass is observable from the real binary.
#[test]
fn debug_startup_reports_timings_and_reused_index() {
    let ws = workspace();
    let global = tempfile::tempdir().unwrap();

    let first = run_startup(ws.path(), global.path());
    assert_eq!(first["status"], "ok", "{first}");
    let indexed = first["indexed_files"]
        .as_u64()
        .expect("indexed_files must be a number");
    assert!(
        indexed >= 24,
        "cold startup must index the sources: {first}"
    );

    let second = run_startup(ws.path(), global.path());
    assert_eq!(second["status"], "ok", "{second}");
    assert_eq!(
        second["indexed_files"].as_u64().unwrap(),
        indexed,
        "warm startup must reuse the persisted index: {second}"
    );
    assert!(
        second["open_ms"].as_u64().unwrap() < 1000,
        "warm startup must stay under the budget: {second}"
    );
}

fn run_startup(root: &Path, global: &Path) -> serde_json::Value {
    let output = Command::new(env!("CARGO_BIN_EXE_wind"))
        .env("WIND_GLOBAL_CONFIG_DIR", global)
        .args(["--workspace", root.to_str().unwrap(), "debug", "startup"])
        .output()
        .expect("wind runs");
    assert!(
        output.status.success(),
        "wind debug startup failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("startup output must be one JSON document")
}
