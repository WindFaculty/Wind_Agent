//! What the owner does to runs, workers, gates and mail by hand.
//!
//! Every action carries a request id: the same id again answers with the
//! stored outcome and changes nothing.

use std::sync::Arc;

use serde_json::json;
use windagent_clock::now_ms;
use windagent_orchestration::store::touch_orch_run_row;
use windagent_orchestration_api::OrchRunGetResult;
use windagent_orchestration_api::{OrchDispatch, OrchGate, OrchMessage, OrchMessageReplyParams};
use windagent_types::{ErrorCode, Failure, OrchDispatchId, OrchGateId, OrchRunId, SafeU64};

use super::events::flush_orch_updates;
use super::lifecycle::{self, AbandonDispatchRequest, RetryDispatchRequest, with_receipt};
use super::mailbox::run_mailbox;
use super::{Orchestrator, approvals, commands, limits, workers};

fn now() -> SafeU64 {
    SafeU64::new(u64::try_from(now_ms().max(0)).unwrap_or(0))
}

fn required(name: &str, value: &str) -> Result<(), Failure> {
    if value.trim().is_empty() {
        let message = format!("{name} must not be empty");
        return Err(Failure::new(ErrorCode::InvalidParams, message));
    }
    Ok(())
}

fn switched_on(state: &Orchestrator) -> Result<(), Failure> {
    if state.settings_snapshot().effective_orchestration_enabled() {
        return Ok(());
    }
    Err(Failure::new(
        ErrorCode::PolicyDenied,
        "orchestration đang tắt (orchestration.enabled=false)",
    ))
}

fn internal(error: impl std::fmt::Display) -> Failure {
    Failure::new(ErrorCode::Internal, error.to_string())
}

/// The owner answers a mail as `human`. Approval mails need a structured
/// decision; question mails refuse one.
pub(crate) async fn reply(
    state: &Arc<Orchestrator>,
    params: OrchMessageReplyParams,
) -> Result<OrchMessage, Failure> {
    let request_id = params.request_id.clone();
    let answer = approvals::human_reply_rpc(state, &request_id, params, now()).await?;
    flush_orch_updates(state).await;
    Ok(answer)
}

pub(crate) async fn stop_worker(
    state: &Arc<Orchestrator>,
    dispatch_id: &OrchDispatchId,
    request_id: &str,
) -> Result<OrchDispatch, Failure> {
    required("request_id", request_id)?;
    let stopped = workers::stop_dispatch_rpc(state, dispatch_id, request_id).await;
    if stopped.is_ok() {
        state.orchestration_tokens.remove(dispatch_id);
    }
    flush_orch_updates(state).await;
    let dispatch = stopped?;
    state
        .orchestration_wake
        .notify_mailbox(&run_mailbox(&dispatch.run_id));
    Ok(dispatch)
}

/// Gives up on a worker whose start or stop nobody can confirm after a host
/// restart (DES-ORCH-008).
pub(crate) async fn abandon_worker(
    state: &Arc<Orchestrator>,
    dispatch_id: &OrchDispatchId,
    request_id: &str,
) -> Result<OrchDispatch, Failure> {
    required("request_id", request_id)?;
    switched_on(state)?;
    let threshold = state
        .settings_snapshot()
        .effective_circuit_breaker_failures();
    let now = now();
    let request = AbandonDispatchRequest {
        method: "orch/worker.abandon".to_string(),
        request_id: request_id.to_string(),
        dispatch_id: dispatch_id.clone(),
    };
    let outcome = lifecycle::abandon_dispatch(&state.work, &request, threshold, now)?.result;
    limits::cleanup_worker_target(state.as_ref(), dispatch_id.as_str());
    state.orchestration_tokens.remove(dispatch_id);
    approvals::cancel_pending_for_dispatch(state, &outcome.dispatch.id, "worker abandoned", now)
        .await;
    let news = [
        Some(&outcome.status),
        outcome.escalation.as_ref(),
        outcome.stuck.as_ref(),
    ];
    for message in news.into_iter().flatten() {
        state.orchestration_wake.notify_message(message);
    }
    flush_orch_updates(state).await;
    Ok(outcome.dispatch)
}

/// Another attempt at a failed dispatch whose task is ready.
pub(crate) async fn retry_worker(
    state: &Arc<Orchestrator>,
    dispatch_id: &OrchDispatchId,
    request_id: &str,
) -> Result<OrchDispatch, Failure> {
    switched_on(state)?;
    let store = &state.work;
    let now = now();
    let request = RetryDispatchRequest {
        method: "orch/worker.retry".to_string(),
        request_id: request_id.to_string(),
        dispatch_id: dispatch_id.clone(),
        worktree_id: None,
        isolation: None,
    };
    let (outcome, token) = lifecycle::retry_dispatch_issued(store, &request, now)?;
    let dispatch = outcome.result.dispatch;
    if let Some(token) = token {
        state.orchestration_tokens.store(dispatch.id.clone(), token);
    }
    // A repeated request changed nothing, so nothing starts and nothing is said.
    if !outcome.replayed {
        let _ = store.with_conn(|conn| touch_orch_run_row(conn, &dispatch.run_id, now));
        let parent = dispatch
            .retry_of
            .as_ref()
            .and_then(|previous| state.orchestration_workers.parent_of(previous));
        workers::enqueue(state, dispatch.id.clone(), parent);
        state
            .orchestration_wake
            .notify_mailbox(&run_mailbox(&dispatch.run_id));
    }
    flush_orch_updates(state).await;
    Ok(dispatch)
}

/// The first resolution of a gate wins: the same answer again is fine, another
/// one is a conflict.
pub(crate) async fn resolve_gate(
    state: &Arc<Orchestrator>,
    gate_id: &OrchGateId,
    resolution: &str,
    request_id: &str,
) -> Result<OrchGate, Failure> {
    let resolution = resolution.trim();
    required("resolution", resolution)?;
    required("request_id", request_id)?;
    switched_on(state)?;
    let store = &state.work;
    let now = now();
    let gate = store
        .get_orch_gate(gate_id)
        .map_err(internal)?
        .ok_or_else(|| Failure::new(ErrorCode::NotFound, format!("gate {gate_id} not found")))?;
    let payload = json!({ "gate_id": gate_id.as_str(), "resolution": resolution });
    let outcome = store
        .with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let resolved = with_receipt(
                &tx,
                "orch/gate.resolve",
                request_id,
                &gate.run_id,
                &payload,
                now,
                |tx| commands::resolve_gate_tx(tx, gate_id, resolution, now),
            );
            if resolved.is_ok() {
                tx.commit()?;
            }
            Ok(resolved)
        })
        .map_err(internal)??;
    if !outcome.replayed {
        let _ = lifecycle::detect_stuck(store, &gate.run_id, now);
    }
    flush_orch_updates(state).await;
    Ok(outcome.result)
}

/// A run with its tasks, workers and gates.
pub(crate) async fn run(
    state: &Arc<Orchestrator>,
    run_id: &OrchRunId,
) -> Result<OrchRunGetResult, Failure> {
    flush_orch_updates(state).await;
    let store = &state.work;
    let run = store.get_orch_run(run_id).map_err(internal)?;
    Ok(OrchRunGetResult {
        run: run.ok_or(ErrorCode::NotFound)?,
        tasks: store.list_orch_tasks(run_id, None).map_err(internal)?,
        dispatches: store.list_orch_dispatches(run_id).map_err(internal)?,
        gates: store.list_orch_gates(run_id).map_err(internal)?,
    })
}
