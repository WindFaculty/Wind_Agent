//! `RuntimeControl` agent-surface tests (split from `agent.rs` for the file-size gate).

use super::*;

use crate::composition::test_support::scripted_runtime;
use crate::WindRuntime;
use serde_json::json;
use std::sync::Arc;
use wind_kernel::{RequestId, SessionId};
use wind_protocol::control::ControlMethod;
use wind_protocol::IdempotencyKey;

fn request(method: ControlMethod, payload: Value) -> ControlRequest {
    ControlRequest {
        request_id: RequestId::new("req-agent-test").unwrap(),
        protocol_version: wind_protocol::control::CURRENT_CONTROL_PROTOCOL_VERSION,
        deadline_ms: None,
        idempotency_key: Some(IdempotencyKey::new("agent-test").unwrap()),
        method,
        payload: payload.as_object().cloned().unwrap_or_default(),
    }
}

fn create_session(runtime: &Arc<WindRuntime>, dir: &std::path::Path, key: &str) -> SessionId {
    let receipt = runtime
        .sessions
        .create_for_workspace(dir, "new", Some(key))
        .expect("create session");
    let raw = receipt
        .result
        .as_ref()
        .and_then(|value| value.get("session_id"))
        .and_then(Value::as_str)
        .expect("session id")
        .to_string();
    SessionId::new(raw).unwrap()
}

#[test]
fn session_reads_project_the_durable_store_and_todos_refuse() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = scripted_runtime(dir.path());
    let control = RuntimeControl::new(Arc::clone(&runtime), dir.path().to_path_buf(), 1);
    let session = create_session(&runtime, dir.path(), "agent-session-read");

    let list = control
        .agent_sessions_list(&request(ControlMethod::AgentSessionsList, json!({})))
        .expect("list");
    let list: Vec<AgentSessionSummaryView> = serde_json::from_value(list).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, session.as_str());
    assert_eq!(list[0].runtime_state, "INITIAL");
    assert_eq!(list[0].turn_count, 0);
    assert_eq!(list[0].active_subagents, 0);
    assert_eq!(list[0].tokens.total, None, "no usage row is UNKNOWN, not 0");

    let get = control
        .agent_session_get(&request(
            ControlMethod::AgentSessionGet,
            json!({"task_id": session.as_str()}),
        ))
        .expect("get");
    let detail: AgentSessionDetailView = serde_json::from_value(get).unwrap();
    assert_eq!(detail.summary.id, session.as_str());
    assert!(!detail.cancellable);
    assert!(detail.workspace_root.is_some());
    assert_eq!(
        detail.summary.title,
        session_title(&session),
        "the runtime names a session from its id"
    );

    let usage = control
        .agent_usage_get(&request(
            ControlMethod::AgentUsageGet,
            json!({"task_id": session.as_str()}),
        ))
        .expect("usage");
    let usage: AgentUsageView = serde_json::from_value(usage).unwrap();
    assert_eq!(usage.requests, Some(0));
    assert_eq!(usage.failures, Some(0));
    assert_eq!(usage.totals.input, None);
    assert!(usage.started_at > 0);

    let error = control
        .agent_todos_list(&request(
            ControlMethod::AgentTodosList,
            json!({"task_id": session.as_str()}),
        ))
        .expect_err("todos must refuse, never render as an empty list");
    assert_eq!(error.code, ErrorCode::CapabilityUnsupported);
}

#[test]
fn accepted_turn_is_visible_in_messages_events_and_cancel() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = scripted_runtime(dir.path());
    let control = RuntimeControl::new(Arc::clone(&runtime), dir.path().to_path_buf(), 1);
    let session = create_session(&runtime, dir.path(), "agent-turn-read");
    runtime
        .sessions
        .start(&session, None)
        .expect("activate session");
    let accepted = runtime
        .agents
        .accept_coding_execution(
            &session,
            "inspect the render graph",
            dir.path(),
            None,
            "agent-turn-accept",
        )
        .expect("accept execution");

    let page = control
        .agent_messages_list(&request(
            ControlMethod::AgentMessagesList,
            json!({"task_id": session.as_str()}),
        ))
        .expect("messages");
    let page: AgentMessagePageView = serde_json::from_value(page).unwrap();
    assert_eq!(page.messages.len(), 1);
    assert_eq!(page.messages[0].role, "user");
    match &page.messages[0].parts[0] {
        MessagePartView::Text { text } => assert_eq!(text, "inspect the render graph"),
        other => panic!("expected a text part, got {other:?}"),
    }
    assert_eq!(page.page.has_more, false);
    assert_eq!(
        page.oldest_cursor.as_deref(),
        Some(page.messages[0].id.as_str())
    );

    let events = control
        .agent_events_poll(&request(
            ControlMethod::AgentEventsPoll,
            json!({"task_id": session.as_str()}),
        ))
        .expect("events");
    let events: Vec<DesktopEventView> = serde_json::from_value(events).unwrap();
    let started = events
        .iter()
        .find(|event| event.name == "agent.turn.started")
        .expect("turn.created maps onto agent.turn.started");
    assert_eq!(
        started.payload.get("turnId").and_then(Value::as_str),
        Some(accepted.turn_id.as_str())
    );
    assert!(events
        .iter()
        .all(|event| event.name == "agent.turn.started" || event.name == "agent.log.appended"));

    let cancelled = control
        .agent_turn_cancel(&request(
            ControlMethod::AgentTurnCancel,
            json!({"task_id": session.as_str()}),
        ))
        .expect("cancel");
    let cancelled: CancelledView = serde_json::from_value(cancelled).unwrap();
    assert!(
        cancelled.cancelled,
        "the durable turn.cancel path answers true"
    );

    let subagents = control
        .agent_subagents_list(&request(
            ControlMethod::AgentSubagentsList,
            json!({"task_id": session.as_str()}),
        ))
        .expect("subagents");
    let subagents: Vec<SubAgentNodeView> = serde_json::from_value(subagents).unwrap();
    assert!(subagents.is_empty(), "a main-agent turn delegates nothing");
    let error = control
        .agent_subagent_get(&request(
            ControlMethod::AgentSubagentGet,
            json!({"task_id": session.as_str(), "subagent_id": "task-missing"}),
        ))
        .expect_err("a missing sub-agent is NotFound");
    assert_eq!(error.code, ErrorCode::NotFound);
}

#[test]
fn delete_is_an_archive_and_hides_the_session_from_the_list() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = scripted_runtime(dir.path());
    let control = RuntimeControl::new(Arc::clone(&runtime), dir.path().to_path_buf(), 1);
    let session = create_session(&runtime, dir.path(), "agent-session-delete");
    let started = runtime
        .sessions
        .start(&session, None)
        .expect("activate the session");
    assert!(started.error.is_none(), "start: {:?}", started.error);
    let completed = runtime
        .sessions
        .complete(&session, None)
        .expect("complete the session so archive is legal");
    assert!(completed.error.is_none(), "complete: {:?}", completed.error);

    let deleted = control
        .agent_session_delete(&request(
            ControlMethod::AgentSessionDelete,
            json!({"task_id": session.as_str()}),
        ))
        .expect("archive");
    let deleted: DeletedView = serde_json::from_value(deleted).unwrap();
    assert!(deleted.deleted);

    let list = control
        .agent_sessions_list(&request(ControlMethod::AgentSessionsList, json!({})))
        .expect("list");
    let list: Vec<AgentSessionSummaryView> = serde_json::from_value(list).unwrap();
    assert!(list.is_empty(), "archived sessions leave the desktop list");
    assert_eq!(
        runtime.sessions.list(true).unwrap().len(),
        1,
        "the durable row survives: this is a soft delete"
    );
}
