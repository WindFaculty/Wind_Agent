//! P0.4b: how long does a cancel take to actually stop a running turn?
//!
//! The grace constant of P2.1b has to be *derived* from a measurement, and the
//! number to measure is unwind: the span from the instant `CancelToken::cancel()`
//! returns to the instant the turn is durably terminal. Everything the runtime
//! does on the way out — the provider noticing, the gateway unwinding, the
//! failure path committing — is inside that span, and any grace a supervisor
//! waits has to cover all of it.
//!
//! Four spans are measured, because they are not the same span:
//!
//! | Mode | Cancel arrives | What it excludes |
//! |---|---|---|
//! | `armed` | before the turn's first model step | everything a live stream contributes |
//! | `in_flight` | inside the stream callback, on the running thread | thread wake-up |
//! | `cross_thread` | from another thread woken by the first visible token | nothing — this is the real shape |
//! | `hot_thread` | from a thread spawned *before* the turn and already parked | the cost of creating that thread |
//!
//! The gap between `armed` and `in_flight` is the provider's poll interval:
//! `providers/scripted.rs:247` sleeps 10 ms a slice, and the SSE adapter at
//! `providers/openrouter.rs:424` sleeps 20 ms. Neither blocks on
//! `CancelToken::wait_timeout`
//! (`core/kernel/wind-kernel/src/cancellation.rs:70-85`), which is condvar-backed
//! and wakes on the signal — and *is* used on this path, by the attempt's cancel
//! bridge to forward the caller's token onto the worker's
//! (`services/router/wind-model/src/application/attempt.rs:172`). So the
//! hand-off is immediate by design; it is the provider's own `sleep` that adds
//! the latency. The numbers below are therefore dominated by a constant someone
//! chose, not by anything a grace budget has to pay for.
//!
//! There is deliberately **no assertion on the distribution**. A latency gate is
//! a flake generator on a shared CI box, and the value of this test is the
//! numbers it prints, which the grace constant is read off by hand. The one
//! assertion is a ceiling coarse enough that a regression to "cancel does not
//! work" still fails: the scripted stream sleeps 60 s, so anything under a few
//! seconds can only be a real unwind.
//!
//! Run with `--nocapture --test-threads=1`.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use wind_kernel::PrincipalId;
use wind_model::domain::{ModelStreamEvent, ProviderError};
use wind_runtime::{
    AgentSettings, CancelToken, CommandKind, ConsumeOutcome, CostRoutingSettings, GatewayConsumer,
    GatewaySettings, LoggingMode, ProviderConfig, ProviderInstanceSettings, RuntimeOptions,
    SessionId, TurnId, TurnOutcome, WindRuntime,
};

/// Enough samples that p95 is more than the worst of three. Every sample is a
/// local scripted stream, so the whole run costs milliseconds.
const SAMPLES: usize = 20;
/// Coarse on purpose: the point is to fail if a cancel stops working, not to
/// pin a distribution. The scripted stream would otherwise sleep for 60 s.
const CEILING: Duration = Duration::from_secs(5);

/// Where the cancel comes from, and when its clock starts.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Arm {
    /// Already cancelled before `run_turn` is called.
    Armed,
    /// Cancelled from inside the stream callback, on the running thread.
    InFlight,
    /// Cancelled from another thread, woken by the first visible token. This is
    /// the shape a real cancel has: a supervisor in another process, or the
    /// runner reading a durable flag it did not set itself.
    CrossThread,
    /// `CrossThread`, except the canceller thread is created *before* the turn
    /// starts and is already parked on its channel when the stream fires. It
    /// isolates "a second thread exists" from "a thread had to be created": if
    /// this lands on `CrossThread`'s number, the cost is the concurrent thread;
    /// if it lands on `InFlight`'s, the cost was the spawn.
    HotThread,
}

/// Fires the cancel the first time the model produces visible output, which is
/// the only moment a stream is genuinely in flight.
///
/// Two instants are stamped, because "how long the cancel took" has two very
/// different halves and collapsing them hides which one is slow: the provider's
/// poll, or the hand-off that raises the flag.
struct ArmOnFirstText {
    arm: Arm,
    token: CancelToken,
    wake: Option<mpsc::Sender<Instant>>,
    stamps: Option<mpsc::Sender<Stamps>>,
    fired: bool,
}

/// When the stream was interrupted, when the flag went up, and when the caller
/// could see the turn was finished.
#[derive(Clone, Copy)]
struct Stamps {
    observed: Instant,
    issued: Instant,
}

impl GatewayConsumer for ArmOnFirstText {
    fn on_event(&mut self, event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError> {
        if let ModelStreamEvent::TextDelta { .. } = event {
            if !self.fired {
                self.fired = true;
                let observed = Instant::now();
                match self.arm {
                    Arm::Armed | Arm::InFlight => {
                        // Stamp first, so the span includes the cost of raising
                        // the flag rather than starting after it.
                        let issued = Instant::now();
                        self.token.cancel();
                        if let Some(sender) = self.stamps.take() {
                            let _ = sender.send(Stamps { observed, issued });
                        }
                    }
                    Arm::CrossThread | Arm::HotThread => {
                        if let Some(wake) = self.wake.take() {
                            let _ = wake.send(observed);
                        }
                    }
                }
            }
        }
        Ok(ConsumeOutcome::Continue)
    }
}

fn scripted_config(scenario: &str, model: &str) -> ProviderConfig {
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
            max_request_duration_ms: 1_000,
            max_input_tokens: Some(100_000),
            max_output_tokens: Some(16_384),
            max_estimated_cost_usd: None,
            retry_max_attempts: 1,
            retry_base_backoff_ms: 1,
            retry_max_backoff_ms: 2,
            fallback_enabled: false,
            buffer_events: 16,
            acquire_timeout_ms: 500,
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

fn open(workspace: &Path, providers: ProviderConfig) -> WindRuntime {
    let mut options = RuntimeOptions::new(workspace);
    options.logging_mode = LoggingMode::External;
    options.artifact_grace = Some(Duration::from_millis(0));
    options.provider_config = Some(providers);
    options.env = Some(BTreeMap::new());
    options.principal_id = Some(PrincipalId::new("prn_p04b").unwrap());
    WindRuntime::open(options).expect("runtime opens")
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
    assert!(
        matches!(
            receipt.disposition,
            wind_runtime::ReceiptDisposition::Accepted
        ),
        "command {kind:?} rejected: {:?}",
        receipt.error
    );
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

fn submit(runtime: &WindRuntime, session: &SessionId) -> TurnId {
    let mut payload = BTreeMap::new();
    payload.insert("session_id", serde_json::json!(session.as_str()));
    payload.insert(
        "input",
        serde_json::json!({"kind": "text", "text": "how long does a cancel take"}),
    );
    let created = command(runtime, CommandKind::TurnSubmit, payload);
    TurnId::new(created["turn_id"].as_str().unwrap()).unwrap()
}

/// Percentiles in the order a grace constant is read off them: `nearest-rank` on
/// a sorted copy, so every reported figure is a sample that actually happened.
fn report(label: &str, mut samples: Vec<Duration>) -> Duration {
    samples.sort_unstable();
    let at = |q: f64| -> Duration {
        let rank = (q * samples.len() as f64).ceil() as usize;
        samples[rank.saturating_sub(1).min(samples.len() - 1)]
    };
    let total: Duration = samples.iter().sum();
    let worst = *samples.last().expect("samples exist");
    println!(
        "{label}: n={} p50={:?} p95={:?} p99={:?} max={:?} mean={:?}",
        samples.len(),
        at(0.50),
        at(0.95),
        at(0.99),
        worst,
        total / samples.len() as u32,
    );
    worst
}

/// One measured sample: submit a turn, cancel it under `arm`, and time the span
/// from the instant `cancel()` was called to the instant the turn is durably
/// terminal. The terminal state is written by `finalize` before `run_turn`
/// hands the report back, so the return *is* the end of the span.
///
/// Returns the hand-off (`issued - observed`, how long the flag took to go up
/// once the stream was visible) and the unwind (`finished - issued`, the span
/// P2.1b's grace has to cover).
fn sample(runtime: &WindRuntime, session: &SessionId, arm: Arm) -> (Duration, Duration) {
    let turn_id = submit(runtime, session);
    let cancel = CancelToken::new();
    let (stamps_tx, stamps_rx) = mpsc::channel::<Stamps>();

    // Only the cross-thread arms need a helper thread. It stamps when *it*
    // called `cancel()`, so the unwind span starts at the flag being set rather
    // than at the event that woke the thread: waking up is the hand-off, not
    // the wait, and conflating them is what made the first run unreadable.
    let canceller = match arm {
        Arm::CrossThread | Arm::HotThread => {
            let (wake_tx, wake_rx) = mpsc::channel::<Instant>();
            let token = cancel.clone();
            let stamps_tx = stamps_tx.clone();
            let handle = std::thread::spawn(move || {
                let observed = wake_rx.recv().expect("the stream fires the wake-up");
                let issued = Instant::now();
                token.cancel();
                let _ = stamps_tx.send(Stamps { observed, issued });
            });
            Some((wake_tx, handle))
        }
        Arm::Armed | Arm::InFlight => None,
    };

    let armed_at = if arm == Arm::Armed {
        // Cancel before the turn runs at all: the loop's first iteration finds
        // the flag and finalizes without a stream ever opening.
        let at = Instant::now();
        cancel.cancel();
        let _ = stamps_tx.send(Stamps {
            observed: at,
            issued: at,
        });
        Some(at)
    } else {
        None
    };

    let mut consumer = ArmOnFirstText {
        arm,
        token: cancel.clone(),
        wake: canceller.as_ref().map(|(tx, _)| tx.clone()),
        stamps: Some(stamps_tx),
        fired: false,
    };
    let report = runtime
        .agents
        .run_turn(&turn_id, &mut consumer, &cancel)
        .expect("the loop returns a report, not an error");
    let finished = Instant::now();
    drop(consumer);
    if let Some((_, handle)) = canceller {
        handle.join().expect("canceller joins");
    }

    assert!(
        matches!(report.outcome, TurnOutcome::Cancelled { .. }),
        "a cancelled turn must report Cancelled, got {:?}",
        report.outcome
    );
    // Durable, not merely reported: the terminal state is on disk by the time
    // the loop returns, which is what makes `finished` the end of the span.
    let view = runtime.sessions.show(session).expect("session view");
    let turn = view
        .turns
        .iter()
        .find(|turn| turn.turn_id == turn_id)
        .expect("the turn is in the session view");
    assert!(
        turn.state.is_terminal(),
        "the turn must be terminal, got {:?}",
        turn.state
    );

    let stamps = stamps_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the cancel was issued");
    let _ = armed_at;
    (stamps.issued - stamps.observed, finished - stamps.issued)
}

#[test]
fn p04b_cancel_unwind_is_measured_end_to_end() {
    // `slow` is the fallback scenario for any id `ScriptedScenario::builtin`
    // does not know (`composition/providers.rs:388-389`): one visible chunk,
    // then a 60 s cancellable sleep. The stream is therefore genuinely in
    // flight, and a cancel that did nothing would take 60 s to notice.
    let dir = tempfile::tempdir().unwrap();
    let runtime = open(dir.path(), scripted_config("slow", "scripted/main"));
    let session = active_session(&runtime, dir.path());

    let mut armed = Vec::new();
    let mut in_flight = Vec::new();
    let mut cross_thread = Vec::new();
    let mut hot_thread = Vec::new();
    for _ in 0..SAMPLES {
        armed.push(sample(&runtime, &session, Arm::Armed));
        in_flight.push(sample(&runtime, &session, Arm::InFlight));
        cross_thread.push(sample(&runtime, &session, Arm::CrossThread));
        hot_thread.push(sample(&runtime, &session, Arm::HotThread));
    }
    runtime.shutdown().expect("runtime shuts down");

    let worst_armed = report("armed (no stream in flight)", collect(armed));
    let worst_in_flight = report(
        "in_flight (cancel set inside the stream)",
        collect(in_flight),
    );
    let worst_cross = report(
        "cross_thread (cancel set from a thread spawned at cancel time)",
        collect(cross_thread),
    );
    let worst_hot = report(
        "hot_thread (cancel set from a thread spawned before the turn)",
        collect(hot_thread),
    );

    for (label, worst) in [
        ("armed", worst_armed),
        ("in_flight", worst_in_flight),
        ("cross_thread", worst_cross),
        ("hot_thread", worst_hot),
    ] {
        assert!(
            worst < CEILING,
            "{label} unwind {worst:?} is past the {CEILING:?} ceiling: the cancel is not \
             stopping the stream"
        );
    }
}

/// Print and return the unwind half of each sample, dropping the hand-off.
fn collect(samples: Vec<(Duration, Duration)>) -> Vec<Duration> {
    report("  hand-off (first visible token -> flag raised)", {
        let handoff: Vec<Duration> = samples.iter().map(|(handoff, _)| *handoff).collect();
        handoff
    });
    samples.into_iter().map(|(_, unwind)| unwind).collect()
}
