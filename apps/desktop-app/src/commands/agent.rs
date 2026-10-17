//! Agent commands (V1). Owner: `desktop/01-agent-runtime`.
//!
//! Thin wrappers over `AppCore::agent_*` / [`super::AppState`]. Every command
//! keeps the frozen arity from `src/bindings.ts`: no argument for
//! `agent_sessions_list`, exactly one `query` for the rest, deserialized into a
//! camelCase struct (Tauri renames the top-level argument, serde does not touch
//! the nested fields).
//!
//! `agent_todos_list` forwards the host's explicit `CapabilityUnsupported`
//! refusal; it must not be softened into an empty list.

use serde::de::DeserializeOwned;
use tauri::State;

use super::AppState;

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateSessionQuery {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    workspace_root: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionIdQuery {
    session_id: String,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct MessagesQuery {
    session_id: String,
    #[serde(default)]
    before: Option<String>,
    #[serde(default)]
    limit: Option<u64>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SendMessageQuery {
    session_id: String,
    text: String,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct CancelTurnQuery {
    session_id: String,
    #[serde(default)]
    turn_id: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SubAgentQuery {
    session_id: String,
    subagent_id: String,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct LogsQuery {
    session_id: String,
    #[serde(default)]
    after_seq: Option<u64>,
    #[serde(default)]
    limit: Option<u64>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct EventsPollQuery {
    session_id: String,
    #[serde(default)]
    after_seq: Option<u64>,
}

/// Decode the one `query` argument into its command-specific struct.
fn decode_query<T: DeserializeOwned>(
    query: Option<serde_json::Value>,
    command: &str,
) -> Result<T, String> {
    let value = query.ok_or_else(|| format!("`{command}` requires its query argument"))?;
    serde_json::from_value(value).map_err(|error| format!("invalid `{command}` query: {error}"))
}

fn encode<T: serde::Serialize>(value: T) -> Result<serde_json::Value, String> {
    serde_json::to_value(value).map_err(|error| format!("response encoding failed: {error}"))
}

#[tauri::command]
pub fn agent_sessions_list(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let sessions = core.agent_sessions()?;
        Ok(encode(sessions).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn agent_session_create(
    state: State<AppState>,
    query: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    let request: CreateSessionQuery = decode_query(query, "agent_session_create")?;
    state.with(|core| {
        let session =
            core.agent_session_create(request.title, request.model, request.workspace_root)?;
        Ok(encode(session).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn agent_session_get(
    state: State<AppState>,
    query: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    let request: SessionIdQuery = decode_query(query, "agent_session_get")?;
    state.with(|core| {
        let session = core.agent_session(&request.session_id)?;
        Ok(encode(session).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn agent_session_delete(
    state: State<AppState>,
    query: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    let request: SessionIdQuery = decode_query(query, "agent_session_delete")?;
    state.with(|core| {
        let deleted = core.agent_session_delete(&request.session_id)?;
        Ok(encode(deleted).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn agent_messages_list(
    state: State<AppState>,
    query: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    let request: MessagesQuery = decode_query(query, "agent_messages_list")?;
    state.with(|core| {
        let page = core.agent_messages(
            &request.session_id,
            request.before.as_deref(),
            request.limit,
        )?;
        Ok(encode(page).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn agent_message_send(
    state: State<AppState>,
    query: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    let request: SendMessageQuery = decode_query(query, "agent_message_send")?;
    state.with(|core| {
        let sent = core.agent_message_send(&request.session_id, &request.text)?;
        Ok(encode(sent).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn agent_turn_cancel(
    state: State<AppState>,
    query: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    let request: CancelTurnQuery = decode_query(query, "agent_turn_cancel")?;
    state.with(|core| {
        let cancelled = core.agent_turn_cancel(&request.session_id, request.turn_id.as_deref())?;
        Ok(encode(cancelled).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn agent_subagents_list(
    state: State<AppState>,
    query: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    let request: SessionIdQuery = decode_query(query, "agent_subagents_list")?;
    state.with(|core| {
        let nodes = core.agent_subagents(&request.session_id)?;
        Ok(encode(nodes).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn agent_subagent_get(
    state: State<AppState>,
    query: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    let request: SubAgentQuery = decode_query(query, "agent_subagent_get")?;
    state.with(|core| {
        let detail = core.agent_subagent(&request.session_id, &request.subagent_id)?;
        Ok(encode(detail).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn agent_todos_list(
    state: State<AppState>,
    query: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    let request: SessionIdQuery = decode_query(query, "agent_todos_list")?;
    state.with(|core| core.agent_todos(&request.session_id))
}

#[tauri::command]
pub fn agent_tools_list(
    state: State<AppState>,
    query: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    let request: SessionIdQuery = decode_query(query, "agent_tools_list")?;
    state.with(|core| {
        let tools = core.agent_tools(&request.session_id)?;
        Ok(encode(tools).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn agent_logs_list(
    state: State<AppState>,
    query: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    let request: LogsQuery = decode_query(query, "agent_logs_list")?;
    state.with(|core| {
        let logs = core.agent_logs(&request.session_id, request.after_seq, request.limit)?;
        Ok(encode(logs).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn agent_usage_get(
    state: State<AppState>,
    query: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    let request: SessionIdQuery = decode_query(query, "agent_usage_get")?;
    state.with(|core| {
        let usage = core.agent_usage(&request.session_id)?;
        Ok(encode(usage).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn agent_events_poll(
    state: State<AppState>,
    query: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    let request: EventsPollQuery = decode_query(query, "agent_events_poll")?;
    state.with(|core| {
        let events = core.agent_events(&request.session_id, request.after_seq)?;
        Ok(encode(events).unwrap_or(serde_json::Value::Null))
    })
}
