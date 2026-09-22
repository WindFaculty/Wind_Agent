//! Independently-lived control-execution workers (P01).
//!
//! A worker is spawned only after durable acceptance, claims the execution with
//! a fenced generation, runs the accepted turn through the real coding loop and
//! commits a terminal delivery. It is not owned by the IPC request: killing the
//! client never stops it, and a cancel request is delivered through the
//! in-process token registry as a *request*, never as proof the effect stopped.

use crate::control::deliverable::{self, WorkspaceSnapshot};
use crate::WindRuntime;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use wind_agent::{CodingOutcome, NullConsumer};
use wind_model::domain::CancelToken;
use wind_platform::database::{crash_if, FaultPoint};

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
        Ok(None) | Err(_) => {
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
                if !matches!(
                    runtime
                        .agents
                        .heartbeat_coding_execution(&operation_id, generation, 120),
                    Ok(true)
                ) {
                    break;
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
            let (state, verification, failure) = summarize_outcome(&outcome.report.outcome);
            // A failed outcome still carries its verifier evidence (bounded and
            // redacted) so the operator sees the cause without a log file.
            let verification = match verification {
                Some(value) => Some(value),
                None => runtime
                    .agents
                    .verification_evidence(&claim.turn_id)
                    .ok()
                    .flatten(),
            };
            let terminal = match state {
                "COMPLETED" => "COMPLETED",
                "CANCELLED" => "CANCELLED",
                _ => "FAILED",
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
            let _ = runtime.agents.finish_coding_execution(
                &claim.operation_id,
                claim.generation,
                terminal,
                Some(delivery),
                failure,
            );
        }
        Err(_) => {
            // Error text can originate in provider/tool layers; keep the
            // durable control receipt deliberately redacted.
            let _ = runtime.agents.finish_coding_execution(
                &claim.operation_id,
                claim.generation,
                "FAILED",
                None,
                Some("execution failed before a terminal delivery was committed".to_string()),
            );
        }
    }
    let _ = heartbeat.join();
    cancels.unregister(&operation_id);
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
    }
}
