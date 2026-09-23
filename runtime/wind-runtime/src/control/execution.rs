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
        Err(error) => {
            // Error text can originate in provider/tool layers. Preserve a
            // bounded, centrally redacted cause so the desktop can distinguish
            // offline/auth/tool failures without putting credential material
            // into the durable execution receipt.
            let detail = wind_platform::observability::redact_text(&error.to_string());
            let detail: String = detail.chars().take(384).collect();
            let failure = if detail.trim().is_empty() {
                "execution failed before a terminal delivery was committed".to_string()
            } else {
                format!("execution failed before a terminal delivery was committed: {detail}")
            };
            let _ = runtime.agents.finish_coding_execution(
                &claim.operation_id,
                claim.generation,
                "FAILED",
                None,
                Some(failure),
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
