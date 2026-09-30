//! P2.2 probe — is there a double-effect hole on the tool re-entry path?
//!
//! Two questions, one file.
//!
//! 1. `chat_never_dispatches_a_tool_call` pins a structural claim with an
//!    executable assertion: the direct chat path
//!    (`AgentFacade::chat` -> `AgentRuntime::run_turn`, which calls
//!    `run_turn_step` with `coding_step = false`) can normalize and persist a
//!    tool call but has no route to `ToolPipeline::dispatch`. The only
//!    production `FaultPoint::AfterToolEffect` site is inside
//!    `execute_authorized`, so arming that fault on a chat turn is the
//!    cheapest possible proof: if chat could dispatch, the process would
//!    abort. It must not.
//!
//! 2. `reentry_after_effect_crash_does_not_dispatch_twice` is the experiment
//!    the P2.2 item asks for, aimed at the path that *can* dispatch
//!    (`wind run` -> `AgentFacade::coding_task` -> `CodingLoop`):
//!    scripted model proposes one `write_file` -> effect lands -> abort at
//!    `after_tool_effect` -> the same request is re-submitted under the same
//!    idempotency key -> does `dispatch` run a second time?
//!
//! The measurement is the ledger, not the exit code: `tool_operations` row
//! count and `COUNT(DISTINCT tool_call_id)`. A second dispatch would add a
//! row no matter which id it carried.
//!
//! FIRST RUN 2026-09-30: 2/2 green, and the second test carries positive
//! evidence rather than passing vacuously -- run 1 aborts at
//! `after_tool_effect` with the file already written once
//! (`tool_operations` = 1, one distinct `tool_call_id`, `tool_results` = 0),
//! the test then edits that file, and run 2 replays the identical request
//! under the identical idempotency key without disturbing it.
//!
//! What that measures, precisely: the guard that already exists is a
//! REFUSAL at turn granularity, not dedup at tool-call granularity. Run 2
//! fails closed ("re-entry onto a finalized turn is expected to fail
//! closed"). So a turn that died after its effect cannot resume at all --
//! it does not resume and skip what is already done. That is the shape T.14
//! describes, now with a run behind it instead of an inference.
//!
//! WHAT THE LEDGER ACTUALLY SAYS AT CRASH TIME (measured, 2026-09-30):
//! `tool_operations.state = "DISPATCHING"`, `side_effect_class =
//! "WORKSPACE_MUTATION"` -- while `approved.txt` on disk already contains
//! the write. So the row does NOT record that the effect landed, because the
//! terminal state is written together with the receipt and the receipt never
//! landed.
//!
//! This is the finding that decides P2.2's design. It rules out the cheap
//! build: a resumed turn cannot skip the effect with a
//! `state = 'Succeeded'` join, because the row is `DISPATCHING` for a
//! mutation that demonstrably completed. The effect marker has to be written
//! at the moment of the mutation, independently of whether a result comes
//! back. `DISPATCHING` is also one of the three states
//! `composition/recovery.rs:127-134` refuses to resume past -- correctly,
//! since "maybe nothing happened" and "it happened, the receipt was lost"
//! are indistinguishable in the row as written.
//!
//! Not measured here, and still open: a resumed turn that SKIPS a completed
//! effect (what P2.2 wants to build), and any scenario where a *different*
//! tool call in the same turn is at risk.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use wind_runtime::{
    CommandKind, ConnectionSettings, LoggingMode, ReadPool, RuntimeOptions, SessionId,
    StorageError, StoragePaths, WindRuntime,
};

fn wind() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_wind"))
}

fn crash_helper() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_wind-crash-helper"))
}

fn stderr_str(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

// ---------------------------------------------------------------------------
// Direct-SQL ledger probes
//
// Every test owns a private tempdir, so the database holds exactly one
// session's rows. That lets the probes count whole tables with the
// no-parameter `query_row` form already proven to compile in
// `crash_recovery.rs:78-87`, instead of binding a session id.
// ---------------------------------------------------------------------------

fn read_pool(root: &Path) -> ReadPool {
    let paths = StoragePaths::from_workspace(root, ".wind").unwrap();
    ReadPool::new(
        paths.database_path(),
        ConnectionSettings {
            durability: wind_runtime::Durability::Normal,
            busy_timeout_ms: 5_000,
        },
        1,
    )
}

fn count(root: &Path, sql: &str) -> i64 {
    let sql = sql.to_string();
    read_pool(root)
        .with_connection(move |conn| {
            conn.raw()
                .query_row(&sql, [], |row| row.get::<_, i64>(0))
                .map_err(StorageError::from)
        })
        .unwrap()
}

fn text(root: &Path, sql: &str) -> String {
    let sql = sql.to_string();
    read_pool(root)
        .with_connection(move |conn| {
            conn.raw()
                .query_row(&sql, [], |row| row.get::<_, String>(0))
                .map_err(StorageError::from)
        })
        .unwrap()
}

// ---------------------------------------------------------------------------
// Workspace fixtures (mirrors apps/cli/tests/p33_windows_acceptance.rs:73-163)
// ---------------------------------------------------------------------------

fn write_scripted_config(workspace: &Path, scenario: &str) {
    let cfg_dir = workspace.join("config");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::write(
        cfg_dir.join("providers.toml"),
        format!(
            r#"
config_version = 1
default_instance = "scripted-main"

[gateway]
max_concurrent_requests = 2
max_request_duration_ms = 30000
max_input_tokens = 100000
max_output_tokens = 16384
retry_max_attempts = 1
fallback_enabled = false
buffer_events = 16

[agent]
model = "scripted/main"
reserved_output_tokens = 256
safety_reserve_tokens = 64
context_strategy = "reject"

[[instance]]
id = "scripted-main"
provider = "scripted"
protocol = "scripted"
model = "scripted/main"
scenario = "{scenario}"
"#
        ),
    )
    .unwrap();
}

fn write_policy(workspace: &Path, mutation: &str) {
    let cfg_dir = workspace.join("config");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::write(
        cfg_dir.join("policy.toml"),
        format!(
            r#"
version = 1
default_read_only = "ALLOW"
default_mutation = "{mutation}"
default_external = "DENY"
hard_deny_outside_workspace = true
hard_deny_sandbox_unavailable = true
"#
        ),
    )
    .unwrap();
}

fn seed_started_session(workspace: &Path) -> SessionId {
    let mut options = RuntimeOptions::new(workspace);
    options.logging_mode = LoggingMode::External;
    options.artifact_grace = Some(std::time::Duration::from_millis(0));
    options.env = Some(BTreeMap::new());
    let runtime = WindRuntime::open(options).expect("runtime opens");
    let resolved = runtime.sessions.ensure_workspace(workspace).unwrap();
    let payload = serde_json::Map::from_iter([
        (
            "workspace_id".to_string(),
            serde_json::json!(resolved.workspace_id.as_str()),
        ),
        ("mode".to_string(), serde_json::json!("new")),
    ]);
    let envelope = runtime
        .build_command(CommandKind::SessionCreate, payload, None)
        .unwrap();
    let receipt = runtime.execute(&envelope).unwrap();
    let session = SessionId::new(
        receipt.result.as_ref().unwrap()["session_id"]
            .as_str()
            .unwrap(),
    )
    .unwrap();

    let payload = serde_json::Map::from_iter([(
        "session_id".to_string(),
        serde_json::json!(session.as_str()),
    )]);
    let start_envelope = runtime
        .build_command(CommandKind::SessionStart, payload, None)
        .unwrap();
    runtime.execute(&start_envelope).unwrap();
    runtime.shutdown().unwrap();
    session
}

// ---------------------------------------------------------------------------
// Probe 1 — the direct chat path has no route to a tool effect
// ---------------------------------------------------------------------------

/// The scripted scenario's first response is a `write_file`; the second (never
/// requested by a direct turn) is a plain text turn
/// (`scripted_scenarios.rs:365-372`).
///
/// Expected, from the call chain:
/// * `chat` -> `run_turn` -> `run_turn_step(..., coding_step = false)`
///   (`agent/wind-agent/src/execution/execute_turn.rs:96-105`);
/// * `completion_action(false, has_tool_calls, false)` returns `Complete`,
///   never `WaitForTools` (`execution/transition.rs`), so the turn finalizes
///   COMPLETED with the tool call persisted to `model_tool_calls`
///   (`execution/response_commit.rs:74`, `:185-198`) and nothing dispatched;
/// * `execute_tool_batch` — the sole caller of `ToolDispatch::dispatch_call` —
///   is reached only from `CodingLoop::execute`
///   (`execution/execution_loop/step.rs:294`), which `chat` never enters.
///
/// So the helper must exit 0 even with `after_tool_effect` armed, and the
/// workspace must be untouched.
#[test]
fn chat_never_dispatches_a_tool_call() {
    let ws = tempfile::tempdir().unwrap();
    write_scripted_config(ws.path(), "g04-approval-write");
    write_policy(ws.path(), "ALLOW");
    let session = seed_started_session(ws.path());

    let output = Command::new(crash_helper())
        .arg("--workspace")
        .arg(ws.path())
        .args([
            "chat",
            session.as_str(),
            "write the file",
            "--fault",
            "after_tool_effect",
        ])
        .output()
        .expect("helper runs");

    let stderr = stderr_str(&output);
    assert!(
        output.status.success(),
        "chat must not reach the tool pipeline; helper failed instead of \
         completing. stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        stderr
    );
    assert!(
        !stderr.contains("after_tool_effect"),
        "chat reached FaultPoint::AfterToolEffect — the direct path CAN dispatch \
         tools, which invalidates the P2.2 premise. stderr={stderr}"
    );
    assert!(
        !ws.path().join("approved.txt").exists(),
        "the write_file effect must not have run on the direct path"
    );

    // The tool call was normalized and persisted, then dropped: one
    // `model_tool_calls` row, zero `tool_operations` rows.
    assert_eq!(
        count(ws.path(), "SELECT COUNT(*) FROM model_tool_calls"),
        1,
        "the direct turn should still persist the normalized tool call"
    );
    assert_eq!(
        count(ws.path(), "SELECT COUNT(*) FROM tool_operations"),
        0,
        "no operation may exist for a direct turn"
    );
    assert_eq!(
        count(ws.path(), "SELECT COUNT(*) FROM tool_results"),
        0
    );
}

// ---------------------------------------------------------------------------
// Probe 2 — the re-entry experiment on the path that can dispatch
// ---------------------------------------------------------------------------

const KEY: &str = "p2_2_reentry_key";

/// Run the same request twice under one idempotency key, with an abort between
/// the side effect and its durable receipt.
///
/// Expected, from the call chain:
/// * Run 1: `wind run` -> `coding_task` (`facade/agents.rs:216-268`) ->
///   `CodingLoop` -> `execute_tool_batch` -> `ToolPipeline::dispatch`
///   (`tools/pipeline/mod.rs:243`) -> `execute_authorized` runs the tool
///   (`:334`) and aborts at `crash_if(AfterToolEffect)` (`:352-354`), before
///   `finish_succeeded` (`:367`). So the file exists but no `tool_results`
///   row does: the exact window `get_by_call` would have to answer about.
/// * Startup on the next process reconciles the DISPATCHING operation to
///   OUTCOME_UNKNOWN (`tools/pipeline/reconcile.rs:46-56`, called from
///   `composition/runtime_builder.rs:358`) and then finalizes the held turn
///   FAILED, because `classify_held_turns` sees a resume blocker
///   (`composition/recovery.rs:100-118`, `:127-134`).
/// * Run 2 re-submits the identical payload under the same key, so
///   `CommandRuntime` returns the cached receipt with the same `turn_id`
///   (`messaging/command_runtime.rs:113-118`), `resume_held_if_safe` declines
///   a terminal turn (`facade/agents.rs:52-55`), and `ensure_runnable`
///   refuses the loop (`domain/turn_state.rs:33-39`). No second dispatch.
#[test]
fn reentry_after_effect_crash_does_not_dispatch_twice() {
    let ws = tempfile::tempdir().unwrap();
    write_scripted_config(ws.path(), "g04-approval-write");
    write_policy(ws.path(), "ALLOW");
    let session = seed_started_session(ws.path());

    // --- run 1: crash between the effect and its receipt ---
    let first = Command::new(wind())
        .current_dir(ws.path())
        .env("WIND_FAULT_POINT", "after_tool_effect")
        .args([
            "run",
            "--session",
            session.as_str(),
            "--idempotency-key",
            KEY,
            "write the file",
        ])
        .output()
        .expect("wind run 1");
    assert!(
        !first.status.success(),
        "run 1 must abort at after_tool_effect; stdout={}",
        String::from_utf8_lossy(&first.stdout)
    );
    assert!(stderr_str(&first).contains("after_tool_effect"));
    assert_eq!(
        fs::read_to_string(ws.path().join("approved.txt")).unwrap(),
        "approved",
        "the effect must have landed before the abort"
    );

    // Baseline: exactly one dispatch, one distinct call id, and no receipt.
    assert_eq!(count(ws.path(), "SELECT COUNT(*) FROM tool_operations"), 1);
    assert_eq!(
        count(
            ws.path(),
            "SELECT COUNT(DISTINCT tool_call_id) FROM tool_operations"
        ),
        1
    );

    // The state the operation was left in, which decides P2.2's design and is
    // not implied by the row count. Two outcomes, and they call for opposite
    // builds:
    //
    //   `Succeeded` -- the ledger already knows the effect landed, so a
    //     resumed turn can skip it with a query and P2.2 needs no new column,
    //     only a check.
    //   anything else (`Dispatched`, `OutcomeUnknown`, ...) -- the effect
    //     landed but the row does not say so, because the state is written
    //     together with the receipt and the receipt never landed. Then a
    //     `state = 'Succeeded'` join would MISS a real effect, which is
    //     precisely the dangerous case, and the effect marker has to be
    //     written at the moment of the mutation rather than with the result.
    //
    // Recorded rather than asserted, because either value is a real finding
    // and the test must not fail merely to report which one we got.
    let crash_state = text(
        ws.path(),
        "SELECT state FROM tool_operations LIMIT 1",
    );
    let crash_class = text(
        ws.path(),
        "SELECT side_effect_class FROM tool_operations LIMIT 1",
    );
    eprintln!(
        "P2.2 effect-trace probe: at crash, tool_operations.state = \
         {crash_state:?}, side_effect_class = {crash_class:?}"
    );
    assert_eq!(count(ws.path(), "SELECT COUNT(*) FROM model_tool_calls"), 1);
    assert_eq!(
        count(ws.path(), "SELECT COUNT(*) FROM tool_results"),
        0,
        "the abort precedes the durable receipt by construction"
    );

    // --- restart: reconcile + held-turn classification ---
    {
        let runtime = WindRuntime::open(RuntimeOptions::new(ws.path())).unwrap();
        let summary = runtime.tools.session_tool_summary(&session).unwrap();
        assert_eq!(
            summary.unknown_operations, 1,
            "the interrupted dispatch must be reported as OUTCOME_UNKNOWN, never \
             as completed"
        );
        assert_eq!(summary.completed_operations, 0);
        runtime.shutdown().unwrap();
    }
    assert_eq!(
        text(ws.path(), "SELECT state FROM turns"),
        "FAILED",
        "a held turn with an unresolved effect must be finalized, not left held"
    );

    // The user edits the file the crashed run wrote. Any second dispatch would
    // overwrite this.
    fs::write(ws.path().join("approved.txt"), "user edit after crash").unwrap();

    // --- run 2: identical request, identical idempotency key ---
    let second = Command::new(wind())
        .current_dir(ws.path())
        .args([
            "run",
            "--session",
            session.as_str(),
            "--idempotency-key",
            KEY,
            "write the file",
        ])
        .output()
        .expect("wind run 2");

    // The measurement. Unchanged counts mean `dispatch` was not entered again.
    assert_eq!(
        count(ws.path(), "SELECT COUNT(*) FROM tool_operations"),
        1,
        "a second dispatch would add a tool_operations row; stdout={} stderr={}",
        String::from_utf8_lossy(&second.stdout),
        stderr_str(&second)
    );
    assert_eq!(
        count(
            ws.path(),
            "SELECT COUNT(DISTINCT tool_call_id) FROM tool_operations"
        ),
        1,
        "the ledger still references exactly one tool_call_id"
    );
    assert_eq!(
        count(ws.path(), "SELECT COUNT(*) FROM model_tool_calls"),
        1,
        "re-entry must not ask the model for the call a second time"
    );
    assert_eq!(
        fs::read_to_string(ws.path().join("approved.txt")).unwrap(),
        "user edit after crash",
        "the user's edit survived: no second write_file ran"
    );
    assert!(
        !second.status.success(),
        "re-entry onto a finalized turn is expected to fail closed; stdout={} \
         stderr={}",
        String::from_utf8_lossy(&second.stdout),
        stderr_str(&second)
    );
}
