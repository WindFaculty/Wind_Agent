//! Independently-lived control-execution workers (P01).
//!
//! A worker is spawned only after durable acceptance, claims the execution with
//! a fenced generation, runs the accepted turn through the real coding loop and
//! commits a terminal delivery. It is not owned by the IPC request: killing the
//! client never stops it, and a cancel request is delivered through the
//! in-process token registry as a *request*, never as proof the effect stopped.

use crate::control::deliverable::{self, WorkspaceSnapshot};
use crate::facade::RouterProgressView;
use crate::WindRuntime;
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use wind_agent::{CodingOutcome, NullConsumer};
use wind_model::domain::CancelToken;
use wind_platform::database::{crash_if, FaultPoint};
use wind_router::{RouterProgress, RouterProgressSink};

const ROUTER_PROGRESS_CAPACITY: usize = 1_024;
/// P02: bounded retries for the worker's terminal commit. A delivery that
/// cannot be made durable is never silently dropped.
const TERMINAL_COMMIT_ATTEMPTS: u32 = 3;

#[derive(Default, Clone)]
pub struct RouterProgressStore {
    entries: Arc<Mutex<RouterProgressEntries>>,
}

#[derive(Default)]
struct RouterProgressEntries {
    latest: BTreeMap<String, RouterProgressView>,
    insertion_order: VecDeque<String>,
}

impl RouterProgressStore {
    pub fn get(&self, request_id: &str) -> Option<RouterProgressView> {
        self.entries
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .latest
            .get(request_id)
            .cloned()
    }
}

impl RouterProgressSink for RouterProgressStore {
    fn on_progress(&self, _progress: RouterProgress) {}

    fn on_request_progress(&self, request_id: &str, progress: RouterProgress) {
        let view = match progress {
            RouterProgress::Calling {
                model_id,
                provider_id,
            } => RouterProgressView {
                state: "CALLING".to_string(),
                model_id,
                provider_id,
                retry_after_ms: None,
                note: "router is dispatching the model request".to_string(),
            },
            RouterProgress::SwitchingKey {
                model_id,
                provider_id,
            } => RouterProgressView {
                state: "SWITCHING_ROUTE".to_string(),
                model_id,
                provider_id,
                retry_after_ms: None,
                note: "router is trying another eligible provider route".to_string(),
            },
            RouterProgress::CoolingDown {
                model_id,
                retry_after_ms,
            } => RouterProgressView {
                state: "COOLING_DOWN".to_string(),
                model_id,
                provider_id: None,
                retry_after_ms,
                note: "router is waiting for provider availability".to_string(),
            },
            RouterProgress::Receiving { model_id } => RouterProgressView {
                state: "RECEIVING".to_string(),
                model_id,
                provider_id: None,
                retry_after_ms: None,
                note: "provider response is streaming".to_string(),
            },
            RouterProgress::Completed { model_id, .. } => RouterProgressView {
                state: "COMPLETED".to_string(),
                model_id,
                provider_id: None,
                retry_after_ms: None,
                note: "router request reached a terminal state".to_string(),
            },
        };

        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if !entries.latest.contains_key(request_id) {
            entries.insertion_order.push_back(request_id.to_string());
        }
        entries.latest.insert(request_id.to_string(), view);
        while entries.insertion_order.len() > ROUTER_PROGRESS_CAPACITY {
            if let Some(expired) = entries.insertion_order.pop_front() {
                entries.latest.remove(&expired);
            }
        }
    }
}

/// Live cancellation tokens of claimed executions (one host process).
#[derive(Default)]
pub struct ExecutionCancels {
    tokens: Mutex<BTreeMap<String, CancelToken>>,
}

impl ExecutionCancels {
    /// Register the token a worker will use. Registered *before* the claim so a
    /// cancel request that arrives during the claim is never lost.
    pub fn register(&self, operation_id: &str, token: CancelToken) {
        let mut guard = match self.tokens.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.insert(operation_id.to_string(), token);
    }

    pub fn unregister(&self, operation_id: &str) {
        let mut guard = match self.tokens.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.remove(operation_id);
    }

    /// Signal a running worker. Returns false when no in-process worker holds
    /// the execution (a durable cancel request is still recorded).
    pub fn signal(&self, operation_id: &str) -> bool {
        let guard = match self.tokens.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        match guard.get(operation_id) {
            Some(token) => {
                token.cancel();
                true
            }
            None => false,
        }
    }
}

/// Spawn one background worker for an accepted execution.
pub(crate) fn spawn_execution_worker(
    runtime: Arc<WindRuntime>,
    cancels: Arc<ExecutionCancels>,
    operation_id: String,
) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name(format!("wind-exec-{operation_id}"))
        .spawn(move || run_execution_worker(runtime, cancels, operation_id))
        .map(|_| ())
}

/// One independently-lived production worker. The claim CAS prevents duplicate
/// execution when concurrent/replayed requests spawn competing workers; the
/// generation fences its terminal commit after a takeover.
fn run_execution_worker(
    runtime: Arc<WindRuntime>,
    cancels: Arc<ExecutionCancels>,
    operation_id: String,
) {
    let cancel = CancelToken::new();
    cancels.register(&operation_id, cancel.clone());
    let owner = format!("host-{}-{operation_id}", std::process::id());
    let claim = match runtime
        .agents
        .claim_coding_execution(&operation_id, &owner, 120)
    {
        Ok(Some(claim)) => claim,
        Ok(None) => {
            // Another worker, a cancel or a terminal write already owns it.
            cancels.unregister(&operation_id);
            return;
        }
        Err(error) => {
            // A claim failure is a durable-state failure: accepted work has no
            // worker. Surface it; the row stays QUEUED for the next startup.
            runtime.mark_degraded(format!(
                "execution {operation_id} could not be claimed: {error}"
            ));
            tracing::error!(
                component = "wind-control",
                event = "control.execution.claim_failed",
                operation_id = %operation_id,
                error = %error,
                "accepted execution could not be claimed"
            );
            cancels.unregister(&operation_id);
            return;
        }
    };
    let before = WorkspaceSnapshot::capture(&claim.workspace_root);
    let heartbeat_stop = Arc::new(AtomicBool::new(false));
    let heartbeat = {
        let runtime = Arc::clone(&runtime);
        let operation_id = claim.operation_id.clone();
        let generation = claim.generation;
        let stop = Arc::clone(&heartbeat_stop);
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                std::thread::park_timeout(std::time::Duration::from_secs(10));
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                match runtime
                    .agents
                    .heartbeat_coding_execution(&operation_id, generation, 120)
                {
                    Ok(true) => {}
                    Ok(false) => {
                        runtime.mark_degraded(format!(
                            "execution {operation_id} lost its heartbeat lease"
                        ));
                        break;
                    }
                    Err(error) => {
                        runtime.mark_degraded(format!(
                            "execution {operation_id} heartbeat failed: {error}"
                        ));
                        tracing::error!(
                            component = "wind-control",
                            event = "control.execution.heartbeat_failed",
                            operation_id = %operation_id,
                            error = %error,
                            "execution heartbeat persistence failed"
                        );
                        break;
                    }
                }
            }
        })
    };
    let mut consumer = NullConsumer;
    let execution = runtime
        .agents
        .run_accepted_coding(&claim, &mut consumer, &cancel);
    heartbeat_stop.store(true, Ordering::SeqCst);
    heartbeat.thread().unpark();
    match execution {
        Ok(outcome) => {
            // P01 failpoint: the coding loop finished (verifier ran, turn
            // terminal) but the execution's terminal delivery is not committed.
            crash_if(FaultPoint::AfterVerifyBeforeTerminal);
            let after = WorkspaceSnapshot::capture(&claim.workspace_root);
            let patch = deliverable::diff(&before, &after);
            let (state, verification, mut failure) = summarize_outcome(&outcome.report.outcome);
            // A failed outcome still carries its verifier evidence (bounded and
            // redacted) so the operator sees the cause without a log file.
            let verification = match verification {
                Some(value) => Some(value),
                None => match runtime.agents.verification_evidence(&claim.turn_id) {
                    Ok(value) => value,
                    Err(error) => {
                        runtime.mark_degraded(format!(
                            "verification evidence unavailable for {}: {}",
                            claim.operation_id,
                            wind_platform::observability::redact_text(&error.to_string())
                        ));
                        None
                    }
                },
            };
            let cancelled = if matches!(state, "FAILED" | "WAITING_APPROVAL") {
                match runtime.agents.cancellation_is_safe(&claim.operation_id) {
                    Ok(value) => value,
                    Err(cancel_error) => {
                        runtime.mark_degraded(format!(
                            "could not inspect cancellation state for {}: {}",
                            claim.operation_id,
                            wind_platform::observability::redact_text(&cancel_error.to_string())
                        ));
                        false
                    }
                }
            } else {
                false
            };
            let state = if cancelled {
                failure = None;
                "CANCELLED"
            } else {
                state
            };
            let delivery = json!({
                "session_id": claim.session_id.as_str(),
                "turn_id": claim.turn_id.as_str(),
                "state": state,
                "failure": failure,
                "verification": verification,
                "patch": patch,
                "report": serde_json::to_value(&outcome.report).unwrap_or(Value::Null),
            });
            if state == "WAITING_APPROVAL" {
                commit_waiting_approval(runtime.as_ref(), &claim, delivery);
            } else {
                let terminal = match state {
                    "COMPLETED" => "COMPLETED",
                    "CANCELLED" => "CANCELLED",
                    _ => "FAILED",
                };
                commit_terminal_delivery(
                    runtime.as_ref(),
                    &claim,
                    terminal,
                    Some(delivery),
                    failure,
                );
            }
        }
        Err(error) => {
            let cancelled = match runtime.agents.cancellation_is_safe(&claim.operation_id) {
                Ok(value) => value,
                Err(cancel_error) => {
                    runtime.mark_degraded(format!(
                        "could not inspect cancellation state for {}: {}",
                        claim.operation_id,
                        wind_platform::observability::redact_text(&cancel_error.to_string())
                    ));
                    false
                }
            };
            if cancelled {
                commit_terminal_delivery(runtime.as_ref(), &claim, "CANCELLED", None, None);
            } else {
                let detail = wind_platform::observability::redact_text(&error.to_string());
                let detail: String = detail.chars().take(384).collect();
                let failure = if detail.trim().is_empty() {
                    "execution failed before a terminal delivery was committed".to_string()
                } else {
                    format!("execution failed before a terminal delivery was committed: {detail}")
                };
                commit_terminal_delivery(runtime.as_ref(), &claim, "FAILED", None, Some(failure));
            }
        }
    }
    if heartbeat.join().is_err() {
        tracing::error!(
            component = "wind-control",
            event = "control.execution.heartbeat_panicked",
            operation_id = %operation_id,
            "execution heartbeat thread panicked"
        );
    }
    cancels.unregister(&operation_id);
}

/// P02: commit the terminal delivery. The worker only treats the job as
/// complete when the commit is durable:
///
/// * `Ok(true)` — committed;
/// * `Ok(false)` — a newer generation or a cancel already owns the terminal
///   state; the worker's write is fenced and the durable row keeps the winning
///   answer;
/// * `Err(..)` — retried with backoff; if it still fails, the failure is
///   surfaced (degraded health) and the row stays non-terminal, so startup
///   recovery classifies it as `NEEDS_RECONCILIATION` instead of losing it.
fn commit_terminal_delivery(
    runtime: &WindRuntime,
    claim: &crate::CodingExecutionClaim,
    terminal: &str,
    delivery: Option<Value>,
    failure: Option<String>,
) {
    let mut last_error = String::new();
    for attempt in 1..=TERMINAL_COMMIT_ATTEMPTS {
        match runtime.agents.finish_coding_execution(
            &claim.operation_id,
            claim.generation,
            terminal,
            delivery.clone(),
            failure.clone(),
        ) {
            Ok(true) => return,
            Ok(false) => {
                tracing::warn!(
                    component = "wind-control",
                    event = "control.execution.terminal_fenced",
                    operation_id = %claim.operation_id,
                    generation = claim.generation,
                    "terminal delivery was fenced by a newer generation or a cancel"
                );
                return;
            }
            Err(error) => {
                last_error = error.to_string();
                std::thread::sleep(std::time::Duration::from_millis(50 * u64::from(attempt)));
            }
        }
    }
    runtime.mark_degraded(format!(
        "terminal delivery for execution {} was not committed: {last_error}",
        claim.operation_id
    ));
    tracing::error!(
        component = "wind-control",
        event = "control.execution.terminal_commit_failed",
        operation_id = %claim.operation_id,
        generation = claim.generation,
        terminal = %terminal,
        error = %last_error,
        "terminal delivery could not be committed; the execution stays non-terminal"
    );
}

fn commit_waiting_approval(
    runtime: &WindRuntime,
    claim: &crate::CodingExecutionClaim,
    delivery: Value,
) {
    let mut last_error = String::new();
    for attempt in 1..=TERMINAL_COMMIT_ATTEMPTS {
        match runtime.agents.wait_coding_execution(
            &claim.operation_id,
            claim.generation,
            delivery.clone(),
        ) {
            Ok(true) => return,
            Ok(false) => {
                tracing::warn!(
                    component = "wind-control",
                    event = "control.execution.waiting_approval_fenced",
                    operation_id = %claim.operation_id,
                    generation = claim.generation,
                    "approval wait was fenced by a newer generation or a cancel"
                );
                return;
            }
            Err(error) => {
                last_error = error.to_string();
                std::thread::sleep(std::time::Duration::from_millis(50 * u64::from(attempt)));
            }
        }
    }
    runtime.mark_degraded(format!(
        "approval wait for execution {} was not committed: {last_error}",
        claim.operation_id
    ));
    tracing::error!(
        component = "wind-control",
        event = "control.execution.waiting_approval_commit_failed",
        operation_id = %claim.operation_id,
        generation = claim.generation,
        error = %last_error,
        "approval wait could not be committed; the execution stays non-terminal"
    );
}

fn summarize_outcome(outcome: &CodingOutcome) -> (&'static str, Option<Value>, Option<String>) {
    match outcome {
        CodingOutcome::Completed { verification, .. } => (
            "COMPLETED",
            verification
                .as_ref()
                .map(|result| serde_json::to_value(result).unwrap_or(Value::Null)),
            None,
        ),
        CodingOutcome::Failed { reason } => ("FAILED", None, Some(reason.clone())),
        CodingOutcome::WaitingApproval { .. } => ("WAITING_APPROVAL", None, None),
        CodingOutcome::Cancelled => ("CANCELLED", None, None),
        // P01: another runner holds the turn's lease. This execution did not
        // run the turn, so FAILED is the honest row for it; the reason names
        // the owner, because "the other process is doing it" is the whole
        // content of the event. The execution vocabulary is a SQL CHECK list
        // (migrations 0007/0010) and grows no variant for this.
        CodingOutcome::Held { owner } => (
            "FAILED",
            None,
            Some(format!(
                "turn is owned by another runner ({owner}); this execution did not run it"
            )),
        ),
        // P2.4: a status a consumer can tell apart from FAILED without reading
        // the reason string. The reason still travels, because "the turn
        // reached CANCELLED" is the whole content of it.
        CodingOutcome::Aborted {
            reason,
            terminal_state,
        } => (
            "ABORTED",
            None,
            Some(format!(
                "{reason} (terminal_state={})",
                terminal_state.as_str()
            )),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composition::test_support::scripted_runtime;

    /// P02 2.4: a terminal delivery that cannot be committed is retried, then
    /// surfaced (degraded health); the worker never reports the job complete,
    /// and the durable row stays non-terminal so startup recovery can classify
    /// it instead of losing the accepted work.
    #[test]
    fn waiting_approval_is_non_terminal_and_recovery_preserves_it() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = scripted_runtime(dir.path());
        let receipt = runtime
            .sessions
            .create_for_workspace(dir.path(), "new", Some("approval-wait-create"))
            .expect("create session");
        let session_id = wind_kernel::SessionId::new(
            receipt.result.as_ref().unwrap()["session_id"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        runtime
            .sessions
            .start(&session_id, Some("approval-wait-start"))
            .expect("activate session");
        let accepted = runtime
            .agents
            .accept_coding_execution(
                &session_id,
                "wait for approval",
                dir.path(),
                None,
                "approval-wait-accept",
            )
            .expect("accept execution");
        let claim = runtime
            .agents
            .claim_coding_execution(&accepted.operation_id, "approval-worker", 60)
            .unwrap()
            .expect("claim execution");
        let delivery = serde_json::json!({
            "session_id": session_id.as_str(),
            "turn_id": accepted.turn_id.as_str(),
            "state": "WAITING_APPROVAL"
        });
        assert!(runtime
            .agents
            .wait_coding_execution(&accepted.operation_id, claim.generation, delivery)
            .unwrap());

        let view = runtime
            .agents
            .coding_execution(&accepted.operation_id)
            .unwrap()
            .unwrap();
        assert_eq!(view.state, "WAITING_APPROVAL");
        assert_eq!(view.effect_state, "WAITING_APPROVAL");
        assert!(view.failure.is_none());
        assert!(runtime
            .agents
            .recover_control_executions()
            .unwrap()
            .is_empty());
        assert_eq!(
            runtime
                .agents
                .coding_execution(&accepted.operation_id)
                .unwrap()
                .unwrap()
                .state,
            "WAITING_APPROVAL"
        );
    }

    #[test]
    fn terminal_commit_failure_degrades_the_runtime_instead_of_being_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = scripted_runtime(dir.path());
        assert!(runtime.degraded_reason().is_none());

        // A real accepted execution: a durable, non-terminal queue row exists.
        let receipt = runtime
            .sessions
            .create_for_workspace(dir.path(), "new", Some("p02-terminal-create"))
            .expect("create session");
        let raw_session = receipt
            .result
            .as_ref()
            .and_then(|value| value.get("session_id"))
            .and_then(|value| value.as_str())
            .expect("session id")
            .to_string();
        let session_id = wind_kernel::SessionId::new(raw_session).unwrap();
        runtime
            .sessions
            .start(&session_id, None)
            .expect("activate session");
        let accepted = runtime
            .agents
            .accept_coding_execution(
                &session_id,
                "finish",
                dir.path(),
                None,
                "p02-terminal-accept",
            )
            .expect("accept the execution");
        let operation_id = accepted.operation_id.clone();
        let before = runtime
            .agents
            .coding_execution(&operation_id)
            .unwrap()
            .expect("the accepted row is durable");
        assert!(
            !matches!(before.state.as_str(), "COMPLETED" | "FAILED" | "CANCELLED"),
            "an accepted execution must start non-terminal: {before:?}"
        );

        // Every durable write now fails: the writer thread is shut down.
        runtime.core.storage.shutdown();
        let claim = crate::CodingExecutionClaim {
            operation_id: operation_id.clone(),
            session_id: session_id.clone(),
            turn_id: accepted.turn_id.clone(),
            workspace_root: dir.path().to_path_buf(),
            goal: "finish".to_string(),
            verify_command: None,
            generation: 1,
        };
        commit_terminal_delivery(
            runtime.as_ref(),
            &claim,
            "FAILED",
            None,
            Some("test failure".to_string()),
        );

        let reason = runtime
            .degraded_reason()
            .expect("a terminal-commit failure must be surfaced");
        assert!(
            reason.contains("terminal delivery") && reason.contains(&operation_id),
            "unexpected degradation reason: {reason}"
        );

        // The failed commit must not have moved the durable row: it stays
        // non-terminal so the next startup classifies it as
        // NEEDS_RECONCILIATION rather than silently completing it.
        let after = runtime
            .agents
            .coding_execution(&operation_id)
            .unwrap()
            .expect("the accepted row survives the failed commit");
        assert_eq!(
            after.state, before.state,
            "a failed terminal commit must not complete the row"
        );
        assert!(
            !matches!(after.state.as_str(), "COMPLETED" | "FAILED" | "CANCELLED"),
            "the row must stay non-terminal after a failed commit: {after:?}"
        );
    }
}
