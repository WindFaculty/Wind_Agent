//! Generates a large, valid profile for the M1 startup/memory measurements.
//!
//! Usage:
//!   cargo run -p windagent-session-store --example generate_profile -- \
//!     <profile-root> [sessions=1000] [events-per-session=200] [workspace-root]
//!
//! Sessions are written through the store's own `append_batch` writer so the
//! index rebuild reads exactly the format the runtime host produces. The
//! optional workspace root is written to `config/workspaces.json` so the
//! desktop start screen lists it; its sessions then carry the id the host
//! derives for that root (first 16 hex characters of SHA-256 of the
//! lowercased root), so the Sessions view lists them.

use std::{env, fs, path::PathBuf};

use sha2::{Digest, Sha256};

use windagent_clock::now_ms;
use windagent_disk::ProfileRoot;
use windagent_session_api::log::{
    EventRecord, ItemCompleted, ItemDelta, SessionCreated, SessionKind, StoredEvent, TurnCompleted,
    TurnStarted, UserMessage,
};
use windagent_session_api::{ContentBlock, TurnState};
use windagent_session_store::append_batch;
use windagent_types::{ItemId, ModelId, ModelRef, ProviderId, SessionId, TurnId, WorkspaceId};

const WORKSPACE_ID: &str = "0123456789abcdef";
const PROVIDER_ID: &str = "nvidia";
const MODEL_ID: &str = "minimaxai/minimax-m3.1-flash";

fn main() {
    if let Err(error) = run() {
        eprintln!("generate_profile: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let root = args.next().ok_or(
        "usage: generate_profile <profile-root> [sessions] [events-per-session] [workspace-root]",
    )?;
    let sessions: usize = args
        .next()
        .map(|value| value.parse())
        .transpose()?
        .unwrap_or(1_000);
    let events_per_session: usize = args
        .next()
        .map(|value| value.parse())
        .transpose()?
        .unwrap_or(200);
    let workspace_root = args.next();

    if sessions == 0 || events_per_session < 2 {
        return Err("sessions must be > 0 and events-per-session must be >= 2".into());
    }

    let profile = ProfileRoot::new(PathBuf::from(&root));
    fs::create_dir_all(profile.sessions_dir())?;
    fs::create_dir_all(profile.config_dir())?;

    let model = ModelRef {
        provider_id: ProviderId::from(PROVIDER_ID),
        model_id: ModelId::from(MODEL_ID),
    };
    let workspace_id = workspace_root
        .as_deref()
        .map(workspace_id_for)
        .unwrap_or_else(|| WORKSPACE_ID.to_string());
    let started = now_ms();
    for index in 0..sessions {
        let session = SessionId::from(format!("m1bench-{index:05}"));
        let events = session_events(&session, index, events_per_session, &model, &workspace_id);
        // One batch per session keeps the fsync count low while staying a
        // valid append_batch input (strictly increasing sequence numbers).
        append_batch(&profile.session_log(2026, &session), &events)?;
    }

    if let Some(workspace_root) = workspace_root {
        let root_path = PathBuf::from(&workspace_root);
        let name = root_path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "bench".to_string());
        let record = serde_json::json!([{
            "workspace_id": workspace_id,
            "root": workspace_root,
            "name": name,
            "storage_mode": "app_data",
            "last_opened": now_ms(),
        }]);
        let path = profile.config_dir().join("workspaces.json");
        fs::write(&path, serde_json::to_vec_pretty(&record)?)?;
    }

    println!(
        "{}",
        serde_json::json!({
            "sessions": sessions,
            "events_per_session": events_per_session,
            "profile_root": root,
            "elapsed_ms": now_ms().saturating_sub(started),
        })
    );
    Ok(())
}

fn session_events(
    session: &SessionId,
    index: usize,
    target: usize,
    model: &ModelRef,
    workspace_id: &str,
) -> Vec<EventRecord> {
    let base_ts = now_ms();
    let mut events = Vec::with_capacity(target);
    let mut seq = 1u64;
    let mut ts = base_ts;
    let mut push = |event: StoredEvent, events: &mut Vec<EventRecord>| {
        events.push(EventRecord::at(session.clone(), seq, event, ts));
        seq = seq.saturating_add(1);
        ts = ts.saturating_add(1);
    };

    push(
        StoredEvent::SessionCreated(SessionCreated {
            workspace_id: WorkspaceId::from(workspace_id),
            kind: SessionKind::Main,
            parent_session_id: None,
            title: format!("Bench session {index}"),
            model_ref: model.clone(),
        }),
        &mut events,
    );

    let mut turn = 0u64;
    while events.len() + 5 <= target {
        turn += 1;
        let turn_id = TurnId::from(format!("bench-turn-{index}-{turn}"));
        let item_id = ItemId::from(format!("bench-item-{index}-{turn}"));
        push(
            StoredEvent::TurnStarted(TurnStarted {
                turn_id: turn_id.clone(),
                parent_turn_id: None,
                model_ref: model.clone(),
            }),
            &mut events,
        );
        push(
            StoredEvent::UserMessage(UserMessage {
                item_id: ItemId::from(format!("bench-user-{index}-{turn}")),
                text_preview: format!("bench question {index}/{turn}"),
                content: Vec::<ContentBlock>::new(),
                system: None,
                activity_title: None,
                activity_ok: None,
            }),
            &mut events,
        );
        push(
            StoredEvent::ItemCompleted(ItemCompleted {
                item_id,
                kind: "agent_message".to_string(),
                text_preview: Some(format!(
                    "bench answer {index}/{turn} lorem ipsum dolor sit amet consectetur"
                )),
                item: None,
            }),
            &mut events,
        );
        push(
            StoredEvent::ModelCallStarted(windagent_session_api::log::ModelCallStarted {
                call_id: windagent_types::CallId::from(format!("bench-call-{index}-{turn}")),
                provider_id: model.provider_id.clone(),
                model_id: model.model_id.clone(),
                protocol: windagent_gateway_api::Protocol::OpenaiChat,
            }),
            &mut events,
        );
        push(
            StoredEvent::TurnCompleted(TurnCompleted {
                turn_id,
                state: TurnState::Completed,
                stop_reason: Some("stop".to_string()),
                error: None,
            }),
            &mut events,
        );
    }

    let filler_item = ItemId::from(format!("bench-filler-{index}"));
    while events.len() < target {
        push(
            StoredEvent::ItemDelta(ItemDelta {
                item_id: filler_item.clone(),
                text: "bench filler text ".to_string(),
                kind: Some("agent_message".to_string()),
            }),
            &mut events,
        );
    }
    events
}

/// Same derivation as `windagent_workspace::workspace_id_for`.
fn workspace_id_for(root: &str) -> String {
    let digest = Sha256::digest(root.to_lowercase().as_bytes());
    digest
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
