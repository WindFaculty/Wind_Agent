#![allow(dead_code)]

use windagent_session_api::TurnState;
use windagent_session_api::log::{
    ChangeSetFileEntry, ChangeSetRecorded, ChangeSetReview, EventRecord, ItemCompleted,
    ModelCallFinished, SessionCreated, SessionKind, StoredEvent, TurnCompleted, TurnStarted,
    UserMessage,
};
use windagent_types::{
    CallId, ChangeSetId, ItemId, ModelId, ModelRef, ProviderId, SessionId, TurnId, WorkspaceId,
};
use windagent_workspace_api::ChangeSource;

pub const TS: i64 = 1_768_435_200_000;
pub const WORKSPACE: &str = "w1";

pub fn model_ref() -> ModelRef {
    ModelRef {
        provider_id: ProviderId::from("openai"),
        model_id: ModelId::from("gpt-5"),
    }
}

pub fn session_created(
    session: &SessionId,
    seq: u64,
    workspace: &WorkspaceId,
    ts: i64,
) -> EventRecord {
    EventRecord::at(
        session.clone(),
        seq,
        StoredEvent::SessionCreated(SessionCreated {
            workspace_id: workspace.clone(),
            kind: SessionKind::Main,
            parent_session_id: None,
            title: format!("Session {session}"),
            model_ref: model_ref(),
        }),
        ts,
    )
}

pub fn turn_started(session: &SessionId, seq: u64, turn: &TurnId, ts: i64) -> EventRecord {
    EventRecord::at(
        session.clone(),
        seq,
        StoredEvent::TurnStarted(TurnStarted {
            turn_id: turn.clone(),
            parent_turn_id: None,
            model_ref: model_ref(),
        }),
        ts,
    )
}

pub fn user_message(
    session: &SessionId,
    seq: u64,
    item: &ItemId,
    text: &str,
    ts: i64,
) -> EventRecord {
    EventRecord::at(
        session.clone(),
        seq,
        StoredEvent::UserMessage(UserMessage {
            item_id: item.clone(),
            text_preview: text.to_string(),
            content: Vec::new(),
            system: None,
            activity_title: None,
            activity_ok: None,
        }),
        ts,
    )
}

pub fn item_completed(
    session: &SessionId,
    seq: u64,
    item: &ItemId,
    kind: &str,
    text: &str,
    ts: i64,
) -> EventRecord {
    EventRecord::at(
        session.clone(),
        seq,
        StoredEvent::ItemCompleted(ItemCompleted {
            item_id: item.clone(),
            kind: kind.to_string(),
            text_preview: Some(text.to_string()),
            item: None,
        }),
        ts,
    )
}

pub fn turn_completed(
    session: &SessionId,
    seq: u64,
    turn: &TurnId,
    state: TurnState,
    ts: i64,
) -> EventRecord {
    EventRecord::at(
        session.clone(),
        seq,
        StoredEvent::TurnCompleted(TurnCompleted {
            turn_id: turn.clone(),
            state,
            stop_reason: Some("end_turn".to_string()),
            error: None,
        }),
        ts,
    )
}

pub fn changeset_recorded(
    session: &SessionId,
    seq: u64,
    workspace: &WorkspaceId,
    changeset: &ChangeSetId,
    turn: &TurnId,
    ts: i64,
) -> EventRecord {
    EventRecord::at(
        session.clone(),
        seq,
        StoredEvent::ChangeSetRecorded(ChangeSetRecorded {
            changeset_id: changeset.clone(),
            workspace_id: workspace.clone(),
            turn_id: Some(turn.clone()),
            source: ChangeSource::Agent,
            files: vec![ChangeSetFileEntry {
                path: "src/a.rs".to_string(),
                old_path: None,
                op: "update".to_string(),
                pre_hash: Some("a".repeat(64)),
                post_hash: Some("b".repeat(64)),
                added: 3,
                removed: 1,
            }],
        }),
        ts,
    )
}

pub fn changeset_review(
    session: &SessionId,
    seq: u64,
    changeset: &ChangeSetId,
    ts: i64,
) -> EventRecord {
    EventRecord::at(
        session.clone(),
        seq,
        StoredEvent::ChangeSetReview(ChangeSetReview {
            changeset_id: changeset.clone(),
            path: Some("src/a.rs".to_string()),
            hunk_id: None,
            review_state: "kept".to_string(),
        }),
        ts,
    )
}

pub fn model_call_finished(session: &SessionId, seq: u64, turn: &TurnId, ts: i64) -> EventRecord {
    EventRecord::at(
        session.clone(),
        seq,
        StoredEvent::ModelCallFinished(ModelCallFinished {
            call_id: CallId::from(format!("call-{session}")),
            turn_id: turn.clone(),
            provider_id: ProviderId::from("openai"),
            model_id: ModelId::from("gpt-5"),
            protocol: windagent_gateway_api::Protocol::OpenaiResponses,
            started: ts,
            first_byte_ms: Some(120),
            ended: ts + 1_000,
            input_tokens: Some(10),
            output_tokens: Some(20),
            reasoning_tokens: Some(5),
            cache_read_tokens: Some(30),
            cache_write_tokens: Some(7),
            stop_reason: Some("stop".to_string()),
            error: None,
            error_code: None,
            source: None,
            caller: None,
            task_kind: None,
            routing: None,
            attempts: Vec::new(),
        }),
        ts,
    )
}

/// Full event stream for one session, split into two batches.
pub fn session_events(session: &SessionId, workspace: &WorkspaceId) -> Vec<EventRecord> {
    let turn = TurnId::from(format!("turn-{session}"));
    vec![
        session_created(session, 1, workspace, TS),
        turn_started(session, 2, &turn, TS + 1),
        user_message(
            session,
            3,
            &ItemId::from(format!("user-{session}")),
            "hello world",
            TS + 2,
        ),
        item_completed(
            session,
            4,
            &ItemId::from(format!("agent-{session}")),
            "agent_message",
            "hi there",
            TS + 3,
        ),
        changeset_recorded(
            session,
            5,
            workspace,
            &ChangeSetId::from(format!("cs-{session}")),
            &turn,
            TS + 4,
        ),
        changeset_review(
            session,
            6,
            &ChangeSetId::from(format!("cs-{session}")),
            TS + 5,
        ),
        model_call_finished(session, 7, &turn, TS + 6),
        turn_completed(session, 8, &turn, TurnState::Completed, TS + 7),
    ]
}
