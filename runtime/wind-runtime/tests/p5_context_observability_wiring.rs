//! P5 — the context measurement tap is fed by the real runtime, end to end.
//!
//! This is the wiring evidence the roadmap row asks for. The adapter-level
//! companion is `infrastructure/adapters/wind-adapters/tests/
//! p5_context_observability.rs`, and every test in it constructs its own
//! `ContextCorePort` through `ContextCorePort::with_measurement`. That would
//! stay green with the production wiring entirely removed — and the wiring is
//! exactly what can rot: `composition/providers.rs` builds the agent's context
//! port with `ContextCorePort::with_measurement(context_planner)` and keeps the
//! returned tap on `ModelRuntime::context_measurement`, so swapping that for
//! `ContextCorePort::new(...)` silently stops every snapshot from ever being
//! recorded while the adapter suite still passes.
//!
//! So nothing here constructs a tap, a context port or a request. Each test
//! opens a real [`WindRuntime`] on the repo's offline `scripted` provider
//! (`agent.model = "scripted/main"`), reads the snapshot through
//! `AgentFacade::context_measurement`, runs a real coding turn through
//! `AgentFacade::coding_task`, and reads the snapshot again. Every number
//! asserted here therefore came from a context build the runtime actually
//! performed.
//!
//! What is proven, and what is not:
//!
//!   * the collector the composition root installs starts EMPTY, so a
//!     non-zero count after a turn is attributable to that turn;
//!   * a real coding turn populates it, keyed by the turn that scoped the
//!     build, with one sample per model step;
//!   * its retained state stays inside the bounds the composition root
//!     installed, and its loss counters stay consistent with that;
//!   * the retained telemetry carries the task id and counts, and nothing that
//!     came out of the prompt, the tool calls or the workspace.
//!
//! The EVICTION path is deliberately not claimed here. The composition root
//! installs `MeasurementBounds::DEFAULT` and exposes no way to narrow it, so a
//! runtime test could only drive eviction by running more than 64 model steps.
//! That is a cost with no extra signal: eviction is already executed directly
//! by `the_tail_is_bounded_and_its_loss_is_counted` and
//! `an_evicted_task_cursor_makes_the_next_step_unknown_again` in the adapter
//! suite. What is asserted here is the invariant that must hold whether or not
//! eviction happened — `observed_builds == retained_samples + samples_evicted`
//! — plus that the runtime's collector is the bounded one.
//!
//! Offline by construction, same as the companion P3.1/P3.2 runtime tests: the
//! `scripted` protocol never opens a socket
//! (`wind-adapters/src/providers/scripted.rs`), and `model_route: "in_process"`
//! pins the in-process gateway explicitly rather than relying on `scripted`
//! being exempt from the standalone-router rule.

use std::collections::BTreeMap;
use std::path::Path;

use wind_adapters::agent::context_measurement::{ChurnUnavailable, MeasurementBounds};
use wind_context::AttributionUnavailable;
use wind_kernel::{PrincipalId, TurnId};
use wind_model::domain::{ModelStreamEvent, ProviderError};
use wind_runtime::{
    AgentSettings, CancelToken, CodingOutcome, CommandKind, ConsumeOutcome, CostRoutingSettings,
    GatewayConsumer, GatewaySettings, LoggingMode, ProviderConfig, ProviderInstanceSettings,
    RuntimeOptions, SessionId, WindRuntime,
};

/// `scripted/main` as registered in `config/providers.toml`.
const MODEL: &str = "scripted/main";

/// The workspace file the scripted turn reads and edits. Its name is prompt
/// content once it appears in a tool call, so it doubles as a leak marker.
const TARGET: &str = "bug.txt";

/// The turn's own instruction. It is the `ContextTask::description` the runtime
/// hands the port, so it is exactly the string a snapshot must NOT retain.
const TASK_TEXT: &str = "Fix the bug";

#[derive(Default)]
struct Collect {
    #[allow(dead_code)]
    text: String,
}

impl GatewayConsumer for Collect {
    fn on_event(&mut self, event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError> {
        if let ModelStreamEvent::TextDelta { text } = event {
            self.text.push_str(text);
        }
        Ok(ConsumeOutcome::Continue)
    }
}

fn scripted_config(scenario: &str) -> ProviderConfig {
    ProviderConfig {
        config_version: 1,
        default_instance: Some("scripted-main".to_string()),
        instances: vec![ProviderInstanceSettings {
            id: "scripted-main".to_string(),
            provider: "scripted".to_string(),
            protocol: "scripted".to_string(),
            endpoint: None,
            credential_ref: None,
            model: MODEL.to_string(),
            scenario: Some(scenario.to_string()),
            fallback_models: Vec::new(),
            connect_timeout_ms: None,
            first_token_timeout_ms: None,
            idle_timeout_ms: None,
            overall_timeout_ms: None,
            max_output_tokens: None,
        }],
        gateway: GatewaySettings::default(),
        agent: AgentSettings {
            model: Some(MODEL.to_string()),
            reserved_output_tokens: 256,
            safety_reserve_tokens: 64,
            context_strategy: "reject".to_string(),
            // `scripted` is exempt from the router rule; pinning it in-process
            // keeps the assertion about the in-process gateway explicit rather
            // than relying on that exemption.
            model_route: "in_process".to_string(),
            product_instruction: None,
            workspace_instruction: None,
        },
        cost: CostRoutingSettings::default(),
        loaded_files: Vec::new(),
    }
}

fn open(workspace: &Path, scenario: &str) -> WindRuntime {
    let mut options = RuntimeOptions::new(workspace);
    options.logging_mode = LoggingMode::External;
    options.artifact_grace = Some(std::time::Duration::from_millis(0));
    options.provider_config = Some(scripted_config(scenario));
    options.env = Some(BTreeMap::new());
    options.principal_id = Some(PrincipalId::new("prn_p5_measure").unwrap());
    WindRuntime::open(options).expect("runtime opens")
}

fn write_policy(root: &Path) {
    let config = root.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("policy.toml"),
        "version = 1\ndefault_read_only = \"ALLOW\"\ndefault_mutation = \"ALLOW\"\n\
         default_external = \"DENY\"\nhard_deny_outside_workspace = true\n\
         hard_deny_sandbox_unavailable = true\n",
    )
    .unwrap();
}

fn write_fixture(root: &Path) {
    std::fs::write(root.join(TARGET), "broken\n").unwrap();
    std::fs::write(
        root.join("check.cmd"),
        "@echo off\r\nfindstr /C:\"fixed\" bug.txt >NUL\r\n\
         if %errorlevel%==0 (exit /b 0) else (exit /b 1)\r\n",
    )
    .unwrap();
}

fn command(
    runtime: &WindRuntime,
    kind: CommandKind,
    payload: BTreeMap<&str, serde_json::Value>,
) -> serde_json::Value {
    let map: serde_json::Map<String, serde_json::Value> = payload
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect();
    let envelope = runtime
        .build_command(kind, map, None)
        .expect("command builds");
    let receipt = runtime.execute(&envelope).expect("command executes");
    receipt.result.unwrap_or(serde_json::Value::Null)
}

fn active_session(runtime: &WindRuntime, workspace: &Path) -> SessionId {
    let resolved = runtime
        .sessions
        .ensure_workspace(workspace)
        .expect("workspace");
    let mut payload = BTreeMap::new();
    payload.insert(
        "workspace_id",
        serde_json::json!(resolved.workspace_id.as_str()),
    );
    payload.insert("mode", serde_json::json!("new"));
    let created = command(runtime, CommandKind::SessionCreate, payload);
    let session_id = SessionId::new(created["session_id"].as_str().unwrap()).unwrap();
    let mut payload = BTreeMap::new();
    payload.insert("session_id", serde_json::json!(session_id.as_str()));
    command(runtime, CommandKind::SessionStart, payload);
    session_id
}

fn verify_ok() -> Option<(String, Vec<String>)> {
    Some((
        "findstr".to_string(),
        vec!["/C:fixed".to_string(), TARGET.to_string()],
    ))
}

/// Run one real coding turn on the offline provider.
///
/// The turn is asserted to reach a terminal outcome before its snapshot is
/// read: a runtime that built no context would otherwise satisfy every
/// downstream equality with an empty collector.
fn run_a_turn(runtime: &WindRuntime, workspace: &Path) -> (SessionId, TurnId) {
    let session = active_session(runtime, workspace);
    let mut consumer = Collect::default();
    let cancel = CancelToken::new();
    let outcome = runtime
        .agents
        .coding_task(
            &session,
            TASK_TEXT,
            workspace,
            verify_ok(),
            None,
            &mut consumer,
            &cancel,
        )
        .expect("coding task runs");

    assert!(
        matches!(
            outcome.report.outcome,
            CodingOutcome::Completed { .. } | CodingOutcome::Failed { .. }
        ),
        "the turn must reach a terminal outcome for its context builds to count"
    );
    (session, outcome.turn_id)
}

/// The fixture every test starts from: policy + the `bug.txt` acceptance pair.
fn workspace() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    dir
}

/// A runtime that has opened but never built context must report an empty
/// collector.
///
/// Without this, "the turn populated the collector" would be satisfied by a
/// snapshot that was already non-empty before the turn ran, and the wiring
/// under test could be removed without turning any other assertion red.
#[test]
fn a_fresh_runtime_reports_an_empty_collector() {
    let dir = workspace();
    let runtime = open(dir.path(), "g04-fix-bug");

    let snapshot = runtime.agents.context_measurement();
    assert_eq!(
        snapshot.observed_builds, 0,
        "constructing a runtime must not invent a measured build"
    );
    assert_eq!(snapshot.retained_samples, 0);
    assert_eq!(snapshot.retained_task_cursors, 0);
    assert!(
        snapshot.recent.is_empty(),
        "an empty collector has no sample tail"
    );
    assert!(
        snapshot.tasks.is_empty(),
        "an empty collector has no task cursor to compare a step against"
    );
    assert_eq!(snapshot.loss.samples_evicted, 0);
    assert_eq!(snapshot.loss.task_cursors_evicted, 0);
    assert_eq!(snapshot.loss.churn_unknown_without_previous_step, 0);
    assert_eq!(snapshot.loss.builds_without_task, 0);
    assert_eq!(snapshot.loss.measurement_panics, 0);
    assert_eq!(snapshot.loss.lock_poison_recoveries, 0);

    // The bounds are part of the answer, not an implementation detail: a reader
    // has to know the tail is finite before trusting its length.
    assert_eq!(
        snapshot.bounds,
        MeasurementBounds::DEFAULT,
        "the composition root installs the default bounds, and this test asserts \
         what a caller can rely on"
    );
}

/// A real coding turn populates the collector the runtime attached, one sample
/// per model step, keyed by the turn that scoped the build.
#[test]
fn a_real_coding_task_populates_the_attached_collector() {
    let dir = workspace();
    let runtime = open(dir.path(), "g04-fix-bug");
    assert_eq!(
        runtime.agents.context_measurement().observed_builds,
        0,
        "the collector must start empty for this test to be about the turn"
    );

    let (_, turn_id) = run_a_turn(&runtime, dir.path());

    let snapshot = runtime.agents.context_measurement();
    assert!(
        snapshot.observed_builds >= 2,
        "a coding turn emits at least one tool call and needs a closing step, so \
         the context port built more than once (got {})",
        snapshot.observed_builds
    );
    assert_eq!(
        snapshot.retained_samples,
        snapshot.recent.len(),
        "the reader's length must describe the tail it returns"
    );
    assert!(
        snapshot.observed_builds >= snapshot.retained_samples as u64,
        "the collector may drop samples, never invent them"
    );

    // The samples belong to the turn that scoped them. `execution_context.rs`
    // makes the turn the `ContextTask` of a coding step, so a sample that names
    // a different task would mean the loop built context outside its own turn.
    assert_eq!(
        snapshot.tasks.len(),
        1,
        "one coding turn is one task scope, and no other turn was opened"
    );
    let task = &snapshot.tasks[0];
    assert_eq!(
        task.task_id,
        turn_id.as_str(),
        "the sample must be attributed to the turn whose working set produced it"
    );
    assert_eq!(
        task.steps, snapshot.observed_builds,
        "every recorded build of this turn is a step of this task"
    );

    for sample in &snapshot.recent {
        assert_eq!(
            sample.task_id.as_deref(),
            Some(turn_id.as_str()),
            "no sample may be attributed to another task"
        );
        assert!(
            sample.message_count > 0,
            "a recorded sample describes a prompt that was actually assembled"
        );
        assert!(
            sample.estimated_input_tokens > 0,
            "the builder's own token estimate is what the tap records"
        );
        assert!(
            sample.duplicate_reads.is_some(),
            "a coding step carries a task-scoped working set, so read behaviour \
             was measured"
        );
        assert!(
            sample.mutation_refresh.is_some(),
            "refresh coverage is measured against the same working set"
        );
        assert!(
            sample.freshness.is_some(),
            "evidence coverage is measured on every build"
        );
    }

    // The sequence is a monotonic counter over this process, so the tail is
    // ordered oldest first and nothing was renumbered.
    let sequences: Vec<u64> = snapshot
        .recent
        .iter()
        .map(|sample| sample.sequence)
        .collect();
    assert_eq!(
        sequences,
        (1..=sequences.len() as u64).collect::<Vec<u64>>()
    );

    // Two unavailability claims this call site genuinely cannot make, restated
    // inside the snapshot so a reader cannot mistake them for zeros.
    for sample in &snapshot.recent {
        assert_eq!(
            sample.pack_churn_unavailable,
            ChurnUnavailable::PreviousPackNotRetained,
            "pack churn is UNKNOWN because no prompt text is kept, never 0.0"
        );
        assert_eq!(
            sample.useful_context_ratio_unavailable,
            AttributionUnavailable::NoDownstreamConsumer,
            "nothing downstream maps a packed entry to an action, so the ratio \
             stays unavailable"
        );
    }
}

/// The first step of a task has no previous step, and the collector says UNKNOWN
/// rather than reporting a churn of zero — and counts the occasion instead of
/// letting a zero stand for a gap.
///
/// Later steps of the same turn are compared against that turn's own first step,
/// which is the counterweight to a collector that reports churn for every build.
#[test]
fn the_first_step_of_the_turn_is_unknown_and_later_steps_are_measured() {
    let dir = workspace();
    let runtime = open(dir.path(), "g04-fix-bug");
    let (_, _turn_id) = run_a_turn(&runtime, dir.path());

    let snapshot = runtime.agents.context_measurement();
    assert!(
        snapshot.observed_builds >= 2,
        "the turn must have produced a step after the first"
    );

    let first = snapshot.recent.first().expect("the first sample");
    assert_eq!(
        first.working_set_churn, None,
        "the first step of a task has nothing to compare against"
    );
    assert_eq!(
        first.working_set_churn_unavailable,
        Some(ChurnUnavailable::NoRetainedPreviousStep)
    );
    assert_eq!(
        snapshot.loss.churn_unknown_without_previous_step, 1,
        "exactly one step of this turn lacked a previous step, and it is counted \
         rather than reading as a zero"
    );

    let last = snapshot.recent.last().expect("the last sample");
    assert_eq!(last.sequence, snapshot.observed_builds);

    // The second step is compared against this turn's OWN first step, whose
    // working set was empty: no tool had run when the turn's first prompt was
    // assembled. That is why the denominator below is zero rather than one.
    let second = snapshot
        .recent
        .get(1)
        .expect("the turn produced a step after the first");
    assert_eq!(
        second.working_set_churn_unavailable, None,
        "a measured step has nothing to declare unavailable"
    );
    let churn = second.working_set_churn.as_ref().expect(
        "a step after the first has this turn's own previous step retained, so \
         its churn is measured",
    );
    assert_eq!(
        churn.previous_active_paths, 0,
        "the turn's first step held no path, so the churn denominator is zero"
    );
    assert!(
        churn.entered_paths >= 1,
        "the first tool result put {TARGET} into the working set"
    );
    assert_eq!(
        churn.churn.denominator(),
        churn.previous_active_paths,
        "the denominator is the paths held before the step, never an invented one"
    );
    assert_eq!(
        churn.churn.value(),
        None,
        "an empty denominator must never render as \"no churn happened\""
    );
}

/// The collector the runtime installs is bounded, and its loss accounting stays
/// consistent with what it kept.
///
/// The eviction path itself is exercised in the adapter suite (see the module
/// note): the composition root installs `MeasurementBounds::DEFAULT` and offers
/// no way to narrow it, so a runtime test can only assert the bound and the
/// invariant, not force a sample out of the tail.
#[test]
fn the_collector_stays_inside_its_own_bounds() {
    let dir = workspace();
    let runtime = open(dir.path(), "g04-fix-bug");
    let (_, _turn_id) = run_a_turn(&runtime, dir.path());

    let snapshot = runtime.agents.context_measurement();
    assert_eq!(snapshot.bounds, MeasurementBounds::DEFAULT);
    assert!(
        snapshot.retained_samples <= snapshot.bounds.max_samples,
        "the tail may never exceed the bound it was installed with"
    );
    assert!(
        snapshot.retained_task_cursors <= snapshot.bounds.max_task_cursors,
        "the cursor map may never exceed the bound it was installed with"
    );
    assert_eq!(
        snapshot.observed_builds,
        snapshot.retained_samples as u64 + snapshot.loss.samples_evicted,
        "every build is either retained or counted as evicted: nothing is \
         dropped off the books"
    );
    assert_eq!(
        snapshot.retained_task_cursors as u64 + snapshot.loss.task_cursors_evicted,
        1,
        "one task cursor was created by this turn and none was evicted"
    );

    // A telemetry tap must never be able to fail the turn it observes. These
    // counters are the only place that could show otherwise.
    assert_eq!(snapshot.loss.measurement_panics, 0);
    assert_eq!(snapshot.loss.lock_poison_recoveries, 0);
    assert_eq!(
        snapshot.loss.builds_without_task, 0,
        "every build of a coding turn carries a task scope"
    );

    // The scope restates what this call site cannot observe. Asserted because a
    // flag flipped here would silently turn a refusal into a reported number.
    assert!(snapshot.scope.duplicate_reads_are_path_observation_proxy);
    assert!(snapshot.scope.observation_log_is_latest_action_per_path);
    assert!(!snapshot.scope.refresh_lag_milliseconds_available);
    assert!(!snapshot.scope.useful_context_ratio_available);
    assert!(!snapshot.scope.previous_pack_retained);
    assert!(!snapshot.scope.tokens_are_provider_billing);
}

/// The retained telemetry carries the task id and counts, and nothing that came
/// out of the prompt, the tool calls or the workspace.
///
/// The first half proves the check is not vacuous: the markers really did reach
/// the model on this turn, so their absence from the snapshot is a property of
/// what the tap keeps rather than of a turn that never mentioned them.
#[test]
fn the_retained_telemetry_carries_no_prompt_tool_or_workspace_text() {
    let dir = workspace();
    let runtime = open(dir.path(), "g04-fix-bug");
    let (session, _turn_id) = run_a_turn(&runtime, dir.path());

    // Non-vacuity: the turn's own durable messages carry the task text it was
    // opened with, and the workspace path the model was asked to work on. Both
    // are real prompt content here, so their absence from the snapshot below is
    // a property of what the tap keeps rather than of a turn that never
    // mentioned them.
    let messages = runtime
        .agents
        .session_messages(&session, 500)
        .expect("messages are readable");
    let rendered: String = messages
        .iter()
        .map(|row| row.blocks_json.clone())
        .collect::<Vec<_>>()
        .join("\n");
    for marker in [TASK_TEXT, TARGET] {
        assert!(
            rendered.contains(marker),
            "{marker} must reach the model, or the absence asserted below proves \
             nothing"
        );
    }

    let snapshot = runtime.agents.context_measurement();
    assert!(snapshot.observed_builds > 0, "the turn built context");
    let retained = format!("{snapshot:?}");
    for marker in [
        TASK_TEXT,
        TARGET,
        // The file's content on both sides of the edit: a read result puts the
        // "before" text in the prompt and the verification searches for the
        // "after" text.
        "broken",
        "fixed",
        "findstr",
        "check.cmd",
        "written ok",
        "read ok",
    ] {
        assert!(
            !retained.contains(marker),
            "retained telemetry must not carry prompt, tool or workspace text \
             ({marker})"
        );
    }
    assert_eq!(
        snapshot.recent[0].task_id.as_deref(),
        Some(snapshot.tasks[0].task_id.as_str()),
        "the task identifier is the only identity a retained sample keeps"
    );
}
