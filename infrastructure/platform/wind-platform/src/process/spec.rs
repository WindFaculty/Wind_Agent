//! Fully specified process and its captured outcome (G04-07).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub const DEFAULT_TIMEOUT_MS: u64 = 120_000;
pub const DEFAULT_OUTPUT_CAP_BYTES: u64 = 64 * 1024;
pub const MAX_OUTPUT_CAP_BYTES: u64 = 10 * 1024 * 1024;

/// Fully specified process. Environment is exactly `env` (sanitized by the
/// caller); host provider keys never appear here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessSpec {
    pub executable: String,
    #[serde(default)]
    pub args: Vec<String>,
    pub cwd: PathBuf,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub stdin: Option<Vec<u8>>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub output_cap_bytes: Option<u64>,
    /// OS confinement applied at the process execution boundary. `None` is
    /// only produced for explicitly authorized full access; every sandboxed
    /// profile carries a policy that the launcher must enforce or refuse.
    #[serde(default)]
    pub sandbox: crate::process::ProcessSandbox,
}

/// Terminal process state. `TimedOut`/`Cancelled` are distinct from a plain
/// non-zero exit so the ledger can tell "failed" from "stopped".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ProcessState {
    Exited,
    TimedOut,
    Cancelled,
    SpawnFailed,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapturedOutput {
    pub text: String,
    pub total_bytes: u64,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessOutcome {
    pub process_id: String,
    pub pid: u32,
    pub state: ProcessState,
    pub exit_code: Option<i32>,
    pub stdout: CapturedOutput,
    pub stderr: CapturedOutput,
    pub duration_ms: u64,
    pub tree_terminated: bool,
}

/// Live handle used by process-control tools.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessStatus {
    pub process_id: String,
    pub pid: u32,
    pub executable: String,
    pub running: bool,
}
