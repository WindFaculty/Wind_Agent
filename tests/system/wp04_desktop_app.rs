//! WP04 — desktop app usable every day (Milestone M1).
//!
//! Gate conditions from `git history` §4.5:
//!
//! 1. `test_desktop_onboarding_and_dependency_detection` — the first-run flow
//!    selects a workspace, probes the WP00 tool list and classifies detected vs
//!    missing tools, with required tools gating readiness;
//! 2. `test_desktop_mission_create_and_runs_projection` — a mission submitted as
//!    a typed goal returns the durable task *and* a real deliverable (patch +
//!    verification) that the Runs view renders;
//! 3. `test_desktop_controls_pause_resume_cancel` — pause/resume/cancel and
//!    emergency-stop carry distinct semantics (cancel is terminal, never undo);
//! 4. `test_desktop_ui_close_keeps_host_task_alive` — dropping the UI does not
//!    cancel the host task; reconnecting resyncs, and a host restart (generation
//!    change) forces a resnapshot;
//! 5. `test_desktop_renderer_has_no_plaintext_secrets` — the secret handoff
//!    reaches the sink but the renderer view model only ever carries redacted
//!    references.
//!
//! Everything runs offline against an in-process loopback control plane over a
//! real durable runtime, so the full wire encode/decode/handle path is
//! exercised without a pipe or a paid model call.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use wind_desktop::{
    annotate_depth, ControlOutcome, ControlPlaneClient, DelegationView, DeliverableView,
    DependencyId, DependencyProbe, DependencyReport, DependencyStatus, DesktopShell, MissionDraft,
    MissionError, OnboardingError, OnboardingFlow, PollOutcome, ProviderSlot, Reconnector,
    RecordingProfileChoice, ReservationSummary, SecretInput, SecretSink, TaskControl, TaskTreeNode,
    WaitReason,
};
use wind_runtime::control::{ControlClient, ControlServer, LoopbackTransport, RuntimeControl};
use wind_runtime::{
    AgentSettings, CostRoutingSettings, GatewaySettings, LoggingMode, ProviderConfig,
    ProviderInstanceSettings, RuntimeOptions, WindRuntime,
};

// ---------------------------------------------------------------------------
// Deterministic offline runtime (scripted model, real tool pipeline + SQLite).
// ---------------------------------------------------------------------------

fn scripted_config(scenario: &str) -> ProviderConfig {
    let model = "scripted/main";
    ProviderConfig {
        config_version: 1,
        default_instance: Some("scripted-main".to_string()),
        instances: vec![ProviderInstanceSettings {
            id: "scripted-main".to_string(),
            provider: "scripted".to_string(),
            protocol: "scripted".to_string(),
            endpoint: None,
            credential_ref: None,
            model: model.to_string(),
            scenario: Some(scenario.to_string()),
            fallback_models: Vec::new(),
            connect_timeout_ms: None,
            first_token_timeout_ms: None,
            idle_timeout_ms: None,
            overall_timeout_ms: None,
            max_output_tokens: None,
        }],
        gateway: GatewaySettings {
            max_concurrent_requests: 2,
            max_request_duration_ms: 30_000,
            max_input_tokens: Some(100_000),
            max_output_tokens: Some(16_384),
            max_estimated_cost_usd: None,
            retry_max_attempts: 1,
            retry_base_backoff_ms: 1,
            retry_max_backoff_ms: 2,
            fallback_enabled: false,
            buffer_events: 16,
            acquire_timeout_ms: 2_000,
            ..GatewaySettings::default()
        },
        agent: AgentSettings {
            model: Some(model.to_string()),
            reserved_output_tokens: 256,
            safety_reserve_tokens: 64,
            context_strategy: "reject".to_string(),
            model_route: "router".to_string(),
            product_instruction: None,
            workspace_instruction: None,
        },
        cost: CostRoutingSettings::default(),
        loaded_files: Vec::new(),
    }
}

fn open_runtime(workspace: &Path, scenario: &str) -> Arc<WindRuntime> {
    let mut options = RuntimeOptions::new(workspace);
    options.logging_mode = LoggingMode::External;
    options.artifact_grace = Some(Duration::from_millis(0));
    options.provider_config = Some(scripted_config(scenario));
    options.env = Some(BTreeMap::new());
    Arc::new(WindRuntime::open(options).expect("runtime opens"))
}

fn write_policy(root: &Path) {
    let config = root.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("policy.toml"),
        r#"
version = 1
default_read_only = "ALLOW"
default_mutation = "ALLOW"
default_external = "DENY"
hard_deny_outside_workspace = true
hard_deny_sandbox_unavailable = true
"#,
    )
    .unwrap();
}

fn write_fixture(root: &Path) {
    std::fs::write(root.join("bug.txt"), "broken\n").unwrap();
    std::fs::write(
        root.join("check.cmd"),
        "@echo off\r\nfindstr /C:\"fixed\" bug.txt >NUL\r\nif %errorlevel%==0 (exit /b 0) else (exit /b 1)\r\n",
    )
    .unwrap();
}

/// A loopback client over a fresh runtime generation.
fn loopback_client(
    runtime: &Arc<WindRuntime>,
    workspace: &Path,
    generation: u64,
) -> (
    Arc<ControlServer<RuntimeControl>>,
    ControlClient<LoopbackTransport<RuntimeControl>>,
) {
    let control = RuntimeControl::new(Arc::clone(runtime), workspace.to_path_buf(), generation);
    let server = Arc::new(ControlServer::new(control));
    let client = ControlClient::new(LoopbackTransport::new(Arc::clone(&server)));
    (server, client)
}

/// Poll an accepted operation to its terminal delivery (P01: submission
/// returns the acceptance, the deliverable arrives later).
fn wait_for_deliverable<C: ControlPlaneClient>(
    client: &mut C,
    operation_id: &str,
) -> DeliverableView {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let execution = client
            .get_execution(operation_id)
            .expect("poll accepted execution");
        if matches!(
            execution.state.as_str(),
            "COMPLETED" | "FAILED" | "CANCELLED" | "NEEDS_RECONCILIATION"
        ) {
            let delivery = execution.result.unwrap_or_else(|| {
                panic!(
                    "terminal execution has no delivery: {}",
                    execution.failure.unwrap_or_default()
                )
            });
            return DeliverableView::from_delivery(&delivery);
        }
        assert!(
            std::time::Instant::now() < deadline,
            "execution timed out: {execution:?}"
        );
        std::thread::yield_now();
    }
}

// ---------------------------------------------------------------------------
// Test doubles for onboarding (no OS probing in the gate).
// ---------------------------------------------------------------------------

struct FakeProbe {
    report: DependencyReport,
}

impl DependencyProbe for FakeProbe {
    fn probe(&self) -> Result<DependencyReport, OnboardingError> {
        Ok(self.report.clone())
    }
}

#[derive(Clone, Default)]
struct SharedSink {
    stored: Arc<Mutex<Vec<(String, String)>>>,
}

impl SharedSink {
    fn stored(&self) -> Vec<(String, String)> {
        self.stored.lock().unwrap().clone()
    }
}

impl SecretSink for SharedSink {
    fn store(&mut self, name: &str, secret: SecretInput) -> Result<(), String> {
        self.stored
            .lock()
            .unwrap()
            .push((name.to_string(), secret.into_secret()));
        Ok(())
    }
}

fn report_with_missing(missing: DependencyId) -> DependencyReport {
    DependencyReport::from_statuses(
        DependencyId::ALL
            .into_iter()
            .map(|id| {
                if id == missing {
                    DependencyStatus::missing(id)
                } else {
                    DependencyStatus::detected(
                        id,
                        format!("C:/tools/{}", id.as_str()),
                        Some("1.0.0".to_string()),
                    )
                }
            })
            .collect(),
    )
}

// ---------------------------------------------------------------------------
// 1. Onboarding + dependency detection
// ---------------------------------------------------------------------------

#[test]
fn test_desktop_onboarding_and_dependency_detection() {
    let workspace = tempfile::tempdir().unwrap();
    let mut flow = OnboardingFlow::new(
        FakeProbe {
            report: report_with_missing(DependencyId::Unreal),
        },
        SharedSink::default(),
    );

    // A missing workspace is refused before anything else runs.
    assert!(matches!(
        flow.select_workspace("Z:/wp04/does/not/exist"),
        Err(OnboardingError::WorkspaceMissing(_))
    ));
    flow.select_workspace(workspace.path()).unwrap();

    let report = flow.run_probe().unwrap().clone();
    for id in [
        DependencyId::VsCode,
        DependencyId::Edge,
        DependencyId::Git,
        DependencyId::Rust,
        DependencyId::Python,
        DependencyId::Blender,
        DependencyId::Ffmpeg,
    ] {
        assert!(report.is_detected(id), "{} must be detected", id.as_str());
    }
    assert!(
        !report.is_detected(DependencyId::Unreal),
        "Unreal is absent on the reference machine"
    );
    assert_eq!(report.missing().len(), 1);
    assert!(
        report.missing_required().is_empty(),
        "Git/Rust/Python are the required tools and all are present"
    );

    // First-run configuration: keys, budget ceiling and recording profile.
    flow.configure_provider(ProviderSlot::XKiro, "xkiro", SecretInput::new("k"))
        .unwrap();
    flow.configure_provider(ProviderSlot::Google, "google", SecretInput::new("g"))
        .unwrap();
    flow.set_budget(20.0).unwrap();
    flow.set_recording_profile(RecordingProfileChoice::P1080p60);

    let view = flow.view();
    assert!(view.ready, "{}", view.note);
    assert_eq!(view.budget_usd, 20.0);
    assert_eq!(view.recording_profile, "1080p60");
    assert_eq!(view.configured_providers(), 2);

    // A missing *required* tool blocks readiness even when everything else is
    // configured.
    let mut blocked = OnboardingFlow::new(
        FakeProbe {
            report: report_with_missing(DependencyId::Git),
        },
        SharedSink::default(),
    );
    blocked.select_workspace(workspace.path()).unwrap();
    blocked.run_probe().unwrap();
    blocked
        .configure_provider(ProviderSlot::XKiro, "xkiro", SecretInput::new("k"))
        .unwrap();
    blocked
        .configure_provider(ProviderSlot::Google, "google", SecretInput::new("g"))
        .unwrap();
    let blocked_view = blocked.view();
    assert!(!blocked_view.ready);
    assert!(blocked_view.note.contains("Git"));
}

// ---------------------------------------------------------------------------
// 2. Mission submission + Runs/deliverable projection
// ---------------------------------------------------------------------------

#[test]
fn test_desktop_mission_create_and_runs_projection() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    let runtime = open_runtime(dir.path(), "g04-fix-bug");
    let (_server, client) = loopback_client(&runtime, dir.path(), 1);
    let mut shell = DesktopShell::new(client);

    let mission = MissionDraft::new("Fix the failing check")
        .with_constraint("stay inside the sandbox")
        .with_acceptance_criterion("check.cmd exits 0")
        .with_verification("findstr", &["/C:fixed", "bug.txt"])
        .with_workspace_root(dir.path().display().to_string());

    let accepted = shell
        .submit_mission(&mission, "K-WP04-MISSION")
        .expect("mission submission succeeds");
    let task_id = accepted.task_id.clone();
    assert!(!task_id.is_empty(), "the host returns a durable task id");
    assert_eq!(
        accepted.state, "QUEUED",
        "acceptance is durable, not claimed"
    );
    let deliverable = wait_for_deliverable(shell.client_mut(), &accepted.operation_id);
    assert!(deliverable.is_completed(), "{deliverable:?}");
    assert!(
        deliverable.verified(),
        "completion requires a passing deterministic verification: {deliverable:?}"
    );
    assert!(
        deliverable
            .patch
            .changed_paths()
            .contains(&"bug.txt".to_string()),
        "the patch lists the sandbox change: {deliverable:?}"
    );
    let bug = deliverable
        .patch
        .files
        .iter()
        .find(|file| file.path == "bug.txt")
        .unwrap();
    assert_eq!(bug.change, "modified");
    assert!(bug.diff.contains("+fixed"), "diff: {}", bug.diff);
    assert!(
        deliverable.tool_history.available && deliverable.tool_history.total_calls >= 1,
        "the coding report exposes tool activity: {deliverable:?}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("bug.txt")).unwrap(),
        "fixed\n",
        "the sandbox was actually modified"
    );

    // Runs projection: open the run, fold the deliverable, render the view.
    let mut run = shell.open_run(&task_id).expect("run opens");
    shell.apply_delivery(&mut run, deliverable.clone());
    let view = run.view();
    assert_eq!(view.task.task_id, task_id);
    let projected = view
        .deliverable
        .expect("the deliverable is projected into the run view");
    assert!(projected.verified());
    assert_eq!(projected.patch.modified(), 1);
    assert_eq!(
        view.tool_history.total_calls,
        deliverable.tool_history.total_calls
    );

    // Negative: a blank goal is refused locally, before any host call.
    assert!(MissionDraft::new("   ")
        .submit(shell.client_mut(), "K-WP04-BLANK")
        .is_err());
}

// ---------------------------------------------------------------------------
// 3. Control semantics: pause / resume / cancel / emergency-stop
// ---------------------------------------------------------------------------

#[test]
fn test_desktop_controls_pause_resume_cancel() {
    let dir = tempfile::tempdir().unwrap();
    write_policy(dir.path());
    let runtime = open_runtime(dir.path(), "text-basic");
    let (_server, client) = loopback_client(&runtime, dir.path(), 1);
    let mut shell = DesktopShell::new(client);

    let workspace = dir.path().display().to_string();
    let task = shell
        .client_mut()
        .create_task("new", Some(&workspace), "K-WP04-CREATE")
        .expect("task created");
    let task_id = task.task_id.clone();
    assert_eq!(task.state, "CREATED");
    assert_eq!(
        shell.start_task(&task_id, "K-WP04-START").unwrap().state,
        "ACTIVE"
    );

    // Label semantics.
    assert!(TaskControl::Pause.is_reversible());
    assert!(!TaskControl::Pause.is_terminal());
    assert!(TaskControl::Cancel.is_terminal());
    assert!(
        !TaskControl::Cancel.is_undo(),
        "cancel is never presented as undo"
    );
    assert!(TaskControl::EmergencyStop.stops_all_mutation());

    let paused = shell
        .apply_control(&task_id, TaskControl::Pause, "K-WP04-PAUSE")
        .unwrap();
    assert_eq!(paused.task_state(), Some("PAUSED"));
    let resumed = shell
        .apply_control(&task_id, TaskControl::Resume, "K-WP04-RESUME")
        .unwrap();
    assert_eq!(resumed.task_state(), Some("ACTIVE"));

    let cancelled = shell
        .apply_control(&task_id, TaskControl::Cancel, "K-WP04-CANCEL")
        .unwrap();
    assert_eq!(cancelled.task_state(), Some("CANCELLED"));
    // Cancel is terminal: a second cancel is rejected, not replayed as success.
    assert!(shell
        .apply_control(&task_id, TaskControl::Cancel, "K-WP04-CANCEL-2")
        .is_err());

    // Emergency stop halts all mutation; reads remain available.
    let stopped = shell
        .apply_control(&task_id, TaskControl::EmergencyStop, "K-WP04-STOP")
        .unwrap();
    assert!(matches!(stopped, ControlOutcome::EmergencyStop { .. }));
    assert!(shell.health().unwrap().emergency_stopped);
    assert!(
        shell.start_task(&task_id, "K-WP04-AFTER-STOP").is_err(),
        "a mutating control after emergency stop must be refused"
    );
}

// ---------------------------------------------------------------------------
// 4. UI close keeps the host task alive; reconnect resyncs
// ---------------------------------------------------------------------------

#[test]
fn test_desktop_ui_close_keeps_host_task_alive() {
    let dir = tempfile::tempdir().unwrap();
    write_policy(dir.path());
    let runtime = open_runtime(dir.path(), "text-basic");
    let workspace = dir.path().to_path_buf();
    let workspace_arg = workspace.display().to_string();

    // Host generation 1.
    let (server1, client1) = loopback_client(&runtime, &workspace, 1);
    let mut shell_a = DesktopShell::new(client1);
    let task = shell_a
        .client_mut()
        .create_task("new", Some(&workspace_arg), "K-WP04-ALIVE")
        .unwrap();
    let task_id = task.task_id.clone();
    shell_a.start_task(&task_id, "K-WP04-ALIVE-START").unwrap();
    let run_a = shell_a.open_run(&task_id).unwrap();
    assert_eq!(run_a.task().state, "ACTIVE");
    assert_eq!(shell_a.host_generation(), Some(1));

    // The UI closes: the shell and its connection are dropped. The host task
    // must survive because the desktop never owned the runtime.
    drop(run_a);
    drop(shell_a);

    // Reopen against the same host generation: still ACTIVE and resyncable.
    let (_server1_keep, client_b) = {
        let client = ControlClient::new(LoopbackTransport::new(Arc::clone(&server1)));
        (server1.clone(), client)
    };
    let mut shell_b = DesktopShell::new(client_b);
    let mut run_b = shell_b.open_run(&task_id).unwrap();
    assert_eq!(
        run_b.task().state,
        "ACTIVE",
        "closing the UI must not cancel the host task"
    );
    assert_eq!(shell_b.host_generation(), Some(1));
    let outcome = shell_b.resync(&mut run_b).unwrap();
    assert!(
        !outcome.needs_resnapshot(),
        "same generation: no resnapshot"
    );

    // Host restart: a new generation. A client that reconnects across the
    // restart is told to resnapshot instead of folding two event streams.
    let (_server2, client2) = loopback_client(&runtime, &workspace, 2);
    let mut reconnector = Reconnector::new();
    let mut client1 = ControlClient::new(LoopbackTransport::new(Arc::clone(&server1)));
    let mut run = reconnector.observe(&mut client1, &task_id).unwrap();
    assert_eq!(reconnector.generation(), Some(1));

    let mut client2 = client2;
    let stale = reconnector.resync(&mut client2, &mut run).unwrap();
    assert!(
        stale.needs_resnapshot(),
        "a changed host generation must force a resnapshot: {stale:?}"
    );
    let reopened = reconnector.resnapshot(&mut client2, &task_id).unwrap();
    assert_eq!(reconnector.generation(), Some(2));
    assert_eq!(
        reopened.task().state,
        "ACTIVE",
        "the task survives the host restart"
    );
}

// ---------------------------------------------------------------------------
// 5. Renderer secret isolation
// ---------------------------------------------------------------------------

#[test]
fn test_desktop_renderer_has_no_plaintext_secrets() {
    let workspace = tempfile::tempdir().unwrap();
    let sink = SharedSink::default();
    let mut flow = OnboardingFlow::new(
        FakeProbe {
            report: report_with_missing(DependencyId::Unreal),
        },
        sink.clone(),
    );
    flow.select_workspace(workspace.path()).unwrap();
    flow.run_probe().unwrap();
    flow.configure_provider(
        ProviderSlot::XKiro,
        "xkiro",
        SecretInput::new("xkiro-plaintext-secret"),
    )
    .unwrap();
    flow.configure_provider(
        ProviderSlot::Google,
        "google",
        SecretInput::new("google-plaintext-secret"),
    )
    .unwrap();

    // The secrets did reach the sink (the handoff happened)...
    let stored = sink.stored();
    assert_eq!(stored.len(), 2);
    assert!(stored
        .iter()
        .any(|(name, value)| name == "xkiro" && value == "xkiro-plaintext-secret"));

    // ...but the renderer view model only carries redacted references.
    let view = flow.view();
    let encoded = serde_json::to_string(&view).unwrap();
    assert!(!encoded.contains("xkiro-plaintext-secret"), "{encoded}");
    assert!(!encoded.contains("google-plaintext-secret"), "{encoded}");
    assert!(encoded.contains("credential://xkiro"));
    assert!(encoded.contains("credential://google"));
    assert_eq!(view.configured_providers(), 2);

    // The in-transit secret type itself never renders its value.
    let secret = SecretInput::new("never-log-me");
    let rendered = format!("{secret:?}");
    assert!(!rendered.contains("never-log-me"));
    assert!(rendered.contains("redacted"));
}

// ---------------------------------------------------------------------------
// 6. Mission input + real-time task tree / delegation + quota wait + controls
//    (FX04-W2)
// ---------------------------------------------------------------------------

#[test]
fn test_desktop_mission_input_task_tree_streaming_and_quota_wait() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    write_policy(dir.path());
    let runtime = open_runtime(dir.path(), "g04-fix-bug");
    let (_server, client) = loopback_client(&runtime, dir.path(), 1);
    let mut shell = DesktopShell::new(client);

    // --- Typed mission input: goal, constraints, acceptance, verification. ---
    let mission = MissionDraft::new("Fix the failing check")
        .with_constraint("stay inside the sandbox")
        .with_constraint("never touch the network")
        .with_acceptance_criterion("check.cmd exits 0")
        .with_acceptance_criterion("bug.txt reads fixed")
        .with_verification("findstr", &["/C:fixed", "bug.txt"])
        .with_workspace_root(dir.path().display().to_string());

    mission.validate().expect("the typed mission is complete");
    assert_eq!(mission.goal, "Fix the failing check");
    assert_eq!(mission.constraints.len(), 2);
    assert_eq!(mission.acceptance_criteria.len(), 2);
    let verification = mission
        .verification
        .clone()
        .expect("a verification plan is typed");
    assert_eq!(verification.command, "findstr");
    assert_eq!(
        verification.args,
        vec!["/C:fixed".to_string(), "bug.txt".to_string()]
    );

    // Incomplete input is refused locally, before any host call.
    assert_eq!(
        MissionDraft::new("   ").validate(),
        Err(MissionError::MissingGoal)
    );
    assert_eq!(
        MissionDraft::new("do it").with_constraint("  ").validate(),
        Err(MissionError::BlankConstraint(0))
    );
    assert_eq!(
        MissionDraft::new("do it")
            .with_acceptance_criterion("")
            .validate(),
        Err(MissionError::BlankCriterion(0))
    );
    assert_eq!(
        MissionDraft::new("do it")
            .with_verification("  ", &["/C", "x"])
            .validate(),
        Err(MissionError::BlankVerificationCommand)
    );

    // --- Submit: the mission becomes a durable root task + accepted operation. ---
    let accepted = shell
        .submit_mission(&mission, "K-FX04W2-MISSION")
        .expect("mission submission succeeds");
    let root_task_id = accepted.task_id.clone();
    assert!(
        !root_task_id.is_empty(),
        "the host returns a durable root task id"
    );
    assert_eq!(accepted.state, "QUEUED");
    let deliverable = wait_for_deliverable(shell.client_mut(), &accepted.operation_id);
    assert!(
        deliverable.verified(),
        "verification passed: {deliverable:?}"
    );
    let root_state = shell
        .client_mut()
        .get_task(&root_task_id)
        .expect("root task read")
        .state;
    assert_eq!(root_state, "ACTIVE");

    // --- Real-time task tree: hierarchy, depth, reservations, wait reasons. ---
    let mut nodes = vec![
        TaskTreeNode::new(root_task_id.clone(), None, root_state),
        TaskTreeNode::new("tsk_build", Some(root_task_id.clone()), "RUNNING"),
        TaskTreeNode::new("tsk_verify", Some(root_task_id.clone()), "WAITING"),
        TaskTreeNode::new(
            "tsk_test",
            Some("tsk_build".to_string()),
            "WAITING_CHILDREN",
        ),
    ];
    annotate_depth(&mut nodes);
    assert_eq!(nodes[0].depth, 0, "the root sits at depth 0");
    assert_eq!(nodes[1].depth, 1);
    assert_eq!(nodes[2].depth, 1);
    assert_eq!(nodes[3].depth, 2);

    // A malformed parent loop must terminate instead of recursing forever.
    let mut looped = vec![
        TaskTreeNode::new("tsk_a", Some("tsk_b".to_string()), "RUNNING"),
        TaskTreeNode::new("tsk_b", Some("tsk_a".to_string()), "RUNNING"),
    ];
    annotate_depth(&mut looped);
    assert!(
        looped.iter().all(|node| node.depth >= 1),
        "depth computation stops at the first repeat"
    );

    let reservations = vec![
        ReservationSummary {
            parent_id: root_task_id.clone(),
            child_id: "tsk_build".to_string(),
            reserved_units: Some(4),
            usage_unknown: false,
        },
        ReservationSummary {
            parent_id: root_task_id.clone(),
            child_id: "tsk_verify".to_string(),
            reserved_units: None,
            usage_unknown: true,
        },
    ];
    let wait_reasons = vec![
        WaitReason {
            task_id: "tsk_build".to_string(),
            reason: "provider returned 429 / quota exhausted".to_string(),
        },
        WaitReason {
            task_id: "tsk_verify".to_string(),
            reason: "provider quota window has not reset".to_string(),
        },
        WaitReason {
            task_id: "tsk_test".to_string(),
            reason: "dependency tsk_build is still running".to_string(),
        },
    ];
    let delegation =
        DelegationView::from_nodes(nodes.clone(), reservations.clone(), wait_reasons.clone());
    assert!(delegation.available);
    assert!(
        delegation.note.is_empty(),
        "an available view needs no apology note"
    );
    assert_eq!(delegation.task_tree.len(), 4);
    assert_eq!(delegation.children_of(&root_task_id).len(), 2);
    assert_eq!(delegation.children_of("tsk_build").len(), 1);
    assert_eq!(
        delegation.reserved_total(),
        4,
        "only known reservations are summed"
    );
    assert!(
        delegation.has_unknown_usage(),
        "unknown usage is surfaced, never guessed"
    );
    assert_eq!(delegation.wait_reasons.len(), 3);

    // Wait reasons quote the host's own cause and carry no synthetic countdown.
    for reason in &delegation.wait_reasons {
        assert!(!reason.reason.trim().is_empty());
        let lower = reason.reason.to_ascii_lowercase();
        assert!(
            !lower.contains("countdown") && !lower.contains("eta ") && !lower.contains("seconds"),
            "the view must not invent a timer: {reason:?}"
        );
    }
    assert!(delegation
        .wait_reasons
        .iter()
        .any(|reason| reason.reason.contains("429") || reason.reason.contains("quota")));
    assert!(delegation
        .wait_reasons
        .iter()
        .any(|reason| reason.reason.contains("cooling") || reason.reason.contains("window")));

    // Before the host exposes delegation, the run view is honestly unavailable.
    let mut run = shell.open_run(&root_task_id).expect("run opens");
    assert!(
        !run.view().worker_delegation.available,
        "an unexposed delegation view must not fabricate a tree"
    );
    run.set_delegation(delegation.clone());
    let view = run.view();
    assert!(view.worker_delegation.available);
    assert_eq!(view.worker_delegation.task_tree.len(), 4);
    assert_eq!(view.worker_delegation.reserved_total(), 4);

    // Streaming folds the real event tail; a current step is never fabricated.
    let streamed = shell.refresh_run(&mut run, 16).expect("event tail streams");
    assert!(matches!(streamed, PollOutcome::Applied(_)), "{streamed:?}");
    let view = run.view();
    if let Some(step) = &view.current_step {
        assert!(
            view.events.iter().any(|event| &event.kind == step),
            "the current step must be a real streamed event, not a label: {step}"
        );
    }

    // --- Controls: pause is reversible, cancel is terminal. ---
    assert!(TaskControl::Pause.is_reversible());
    assert!(!TaskControl::Pause.is_terminal());
    assert!(TaskControl::Cancel.is_terminal());
    assert!(
        !TaskControl::Cancel.is_undo(),
        "cancel is never presented as undo"
    );

    let paused = shell
        .apply_control(&root_task_id, TaskControl::Pause, "K-FX04W2-PAUSE")
        .expect("pause is accepted while the root task is active");
    assert_eq!(paused.task_state(), Some("PAUSED"));
    let resumed = shell
        .apply_control(&root_task_id, TaskControl::Resume, "K-FX04W2-RESUME")
        .expect("pause is reversible");
    assert_eq!(resumed.task_state(), Some("ACTIVE"));

    let cancelled = shell
        .apply_control(&root_task_id, TaskControl::Cancel, "K-FX04W2-CANCEL")
        .expect("cancel is accepted");
    assert_eq!(cancelled.task_state(), Some("CANCELLED"));
    // Cancel is terminal: a second cancel is refused, never replayed as success.
    assert!(
        shell
            .apply_control(&root_task_id, TaskControl::Cancel, "K-FX04W2-CANCEL-2")
            .is_err(),
        "cancel must be terminal"
    );

    // The unavailable delegation default invents nothing at all.
    let unavailable = DelegationView::unavailable();
    assert!(!unavailable.available);
    assert!(unavailable.task_tree.is_empty());
    assert!(unavailable.reservations.is_empty());
    assert!(unavailable.wait_reasons.is_empty());
    assert_eq!(unavailable.reserved_total(), 0);
}
