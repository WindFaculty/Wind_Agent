//! The voice conversation with Gemini Live.

use std::collections::HashSet;
use std::sync::Arc;

use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use windagent_assistant_api::{AssistantToolStatus, AssistantUpdate};
use windagent_gateway_api::{LiveError, LiveEvent, LiveSocket};

use crate::frames::{LiveCommand, build_setup_frame, parse_server_frame};
use crate::state::Shared;
use crate::tools;

const LOST: &str = "Mất kết nối tới Gemini Live.";

/// How a conversation starts.
pub(crate) struct LiveStart {
    pub model_id: String,
    pub voice_name: String,
    pub system_prompt: String,
    /// Given to tools, which answer through the conversation.
    pub commands: mpsc::Sender<LiveCommand>,
    pub ready: oneshot::Sender<()>,
}

/// True when Gemini rejected the session because of quota or billing limits.
fn is_quota_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("quota") || lower.contains("exhausted") || lower.contains("billing")
}

/// Opens the conversation. A key without quota for Search grounding is refused
/// at setup, so that is tried once more without the search.
async fn open(shared: &Shared, start: &LiveStart) -> Result<LiveSocket, String> {
    let setup = |search| {
        build_setup_frame(
            &start.model_id,
            &start.voice_name,
            &start.system_prompt,
            search,
        )
    };
    let models = &shared.deps.models;
    let reason = match models.open_live(setup(true)).await {
        Ok(live) => return Ok(live),
        Err(LiveError::Refused(reason)) if is_quota_error(&reason) => reason,
        Err(error) => return Err(error.to_string()),
    };
    shared.log(
        "assistant_google_search_disabled",
        json!({ "model": start.model_id, "reason": reason }),
    );
    shared
        .emit(AssistantUpdate::ToolActivity {
            call_id: "setup-google-search".to_string(),
            name: "google_search".to_string(),
            status: AssistantToolStatus::Failed,
            summary: "Google Search không khả dụng với API key này (hết quota); trợ lý chạy không có tra cứu web."
                .to_string(),
        })
        .await;
    models
        .open_live(setup(false))
        .await
        .map_err(|error| error.to_string())
}

/// Runs until either side ends the conversation. The error is a sentence for
/// people.
pub(crate) async fn run(
    shared: &Arc<Shared>,
    start: LiveStart,
    mut commands: mpsc::Receiver<LiveCommand>,
    cancel: CancellationToken,
) -> Result<(), String> {
    let mut live = tokio::select! {
        biased;
        () = cancel.cancelled() => return Ok(()),
        live = open(shared, &start) => live?,
    };
    shared.connected(&start.model_id, &start.voice_name).await;
    let _ = start.ready.send(());

    let mut saw_output_transcription = false;
    let mut pending_tool_calls = HashSet::<String>::new();
    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => return Ok(()),
            command = commands.recv() => {
                let Some(command) = command else { return Ok(()) };
                // Gemini Live ends the conversation if realtime input arrives
                // while it waits for the answer of a tool.
                let waiting = !pending_tool_calls.is_empty();
                let message = match command {
                    LiveCommand::Stop => return Ok(()),
                    LiveCommand::Audio(_) | LiveCommand::Video(_) if waiting => continue,
                    LiveCommand::Audio(data) => json!({ "realtimeInput": {
                        "audio": { "mimeType": "audio/pcm;rate=16000", "data": data }
                    } }),
                    LiveCommand::Video(data) => json!({ "realtimeInput": {
                        "video": { "mimeType": "image/png", "data": data }
                    } }),
                    LiveCommand::Text(text) => json!({ "clientContent": {
                        "turns": [{ "role": "user", "parts": [{ "text": text }] }],
                        "turnComplete": true
                    } }),
                    LiveCommand::ToolResponse { call_id, name, response } => {
                        pending_tool_calls.remove(&call_id);
                        json!({ "toolResponse": { "functionResponses": [
                            { "id": call_id, "name": name, "response": response }
                        ] } })
                    }
                };
                // When this fails the reason is the next event.
                let _ = live.out.send(message).await;
            }
            event = live.events.recv() => {
                let value = match event {
                    Some(LiveEvent::Message(value)) => value,
                    Some(LiveEvent::Closed { reason: Some(reason) }) => return Err(reason),
                    Some(LiveEvent::Closed { reason: None }) => return Ok(()),
                    None => return Err(LOST.to_string()),
                };
                let cancelled = value["toolCallCancellation"]["ids"].as_array();
                for id in cancelled.into_iter().flatten().filter_map(Value::as_str) {
                    pending_tool_calls.remove(id);
                }
                let parsed = parse_server_frame(&value, &mut saw_output_transcription);
                for update in parsed.updates {
                    shared.emit(update).await;
                }
                for call in parsed.tool_calls {
                    pending_tool_calls.insert(call.id.clone());
                    let answers = start.commands.clone();
                    tokio::spawn(tools::execute(Arc::clone(shared), answers, call));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quota_errors_are_detected() {
        assert!(is_quota_error(
            "Gemini Live từ chối kết nối: (1011) You exceeded your current quota, please check your plan"
        ));
        assert!(is_quota_error("RESOURCE_EXHAUSTED"));
        assert!(!is_quota_error("API key not valid"));
    }
}
