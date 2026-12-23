//! `assistant.*`: trợ lý ảo trên màn hình và lịch sử hội thoại của nó.

mod voice;

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::json;
use windagent_api_v4::ns::assistant as q;
use windagent_api_v4::value::{BlobId, Cursor, Empty, SafeU64};
use windagent_protocol::v3 as p;
use windagent_rpc::Router;

use super::{Bridge, Result, convert, error};
use crate::rpc::HostEvent;

pub use self::voice::Voice;

pub fn voice_project(bridge: &Bridge, event: &HostEvent) {
    voice::project(bridge, event);
}

const MAX_HISTORY: usize = 2000;

/// Lịch sử nói/nghe của trợ lý và câu hỏi đang chờ xác nhận. Không nằm
/// trong phiên chat nào.
pub struct Assistant {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    history: VecDeque<q::AssistantHistoryEntry>,
    next_id: u64,
    pending: Option<q::AssistantConfirm>,
}

impl Assistant {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn pending(&self) -> Option<q::AssistantConfirm> {
        self.lock().pending.clone()
    }

    fn add_history(
        &self,
        bridge: &Bridge,
        speaker: q::AssistantSpeaker,
        text: String,
        spoken: bool,
    ) {
        let entry = {
            let mut inner = self.lock();
            inner.next_id += 1;
            let entry = q::AssistantHistoryEntry {
                entry_id: SafeU64::new(inner.next_id),
                at_ms: SafeU64::new(store_now()),
                speaker,
                text,
                spoken,
            };
            inner.history.push_back(entry.clone());
            while inner.history.len() > MAX_HISTORY {
                inner.history.pop_front();
            }
            entry
        };
        bridge
            .hub
            .publish::<q::AssistantTopic>(None, &q::AssistantEvent::HistoryAdded(entry));
    }
}

fn store_now() -> u64 {
    u64::try_from(convert::now_ms()).unwrap_or(0)
}

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<q::AssistantStatusGet, _, _>(|bridge, _| async move {
        let watermark = bridge.hub.watermark::<q::AssistantTopic>(None);
        let status = status_of(&bridge).await?;
        Ok(q::AssistantStatusResult { status, watermark })
    });
    router.handle::<q::AssistantHistoryList, _, _>(|bridge, params| async move {
        history(&bridge, params)
    });
    router
        .handle::<q::AssistantSourceList, _, _>(|bridge, _| async move { sources(&bridge).await });
    router.handle::<q::AssistantAudioSend, _, _>(|bridge, params| async move {
        bridge
            .v3::<_, Empty>(
                "assistant/send_audio",
                &json!({ "pcm16k_base64": params.pcm16k_base64 }),
            )
            .await?;
        Ok(Empty {})
    });
    router.handle::<q::AssistantTextSend, _, _>(|bridge, params| async move {
        let text = params.text.clone();
        bridge
            .v3::<_, Empty>("assistant/send_text", &json!({ "text": text.clone() }))
            .await?;
        if !text.trim().is_empty() {
            bridge
                .assistant
                .add_history(&bridge, q::AssistantSpeaker::User, text, false);
        }
        Ok(Empty {})
    });
    router.handle::<q::AssistantCaptureSet, _, _>(|bridge, params| async move {
        let mode = v3_capture_mode(params.mode);
        bridge
            .v3::<_, p::AssistantSetCaptureResult>(
                "assistant/set_capture",
                &json!({ "mode": mode, "target_id": params.target_id }),
            )
            .await?;
        bridge.settled().await;
        status_of(&bridge).await
    });
    router.handle::<q::AssistantContextSet, _, _>(|bridge, params| async move {
        bridge
            .v3::<_, Empty>(
                "assistant/set_context",
                &json!({
                    "workspace_id": params.workspace_id.map(|id| id.0),
                    "session_id": params.session_id.map(|id| id.0),
                }),
            )
            .await?;
        bridge.settled().await;
        status_of(&bridge).await
    });
    router.handle::<q::AssistantModeSet, _, _>(|bridge, params| async move {
        bridge
            .v3::<_, p::AssistantSetModeResult>(
                "assistant/set_mode",
                &json!({ "mode": v3_mode(params.mode) }),
            )
            .await?;
        bridge.settled().await;
        status_of(&bridge).await
    });
    router.handle::<q::AssistantConfigSet, _, _>(|bridge, params| async move {
        if params.model_id.is_some() {
            return Err(error::unsupported(
                "model_id",
                "Host chưa đổi được mô hình trò chuyện khi trợ lý đang chạy.",
            ));
        }
        if params.voice_name.is_some() {
            return Err(error::unsupported(
                "voice_name",
                "Host chưa đổi được giọng nói khi trợ lý đang chạy.",
            ));
        }
        bridge
            .v3::<_, p::AssistantSetConfigResult>(
                "assistant/set_config",
                &json!({
                    "planner_model": params.planner_model,
                    "decision_model": params.decision_model,
                    "stt_model": params.stt_model,
                }),
            )
            .await?;
        bridge.settled().await;
        status_of(&bridge).await
    });
    router.handle::<q::AssistantTaskRun, _, _>(|bridge, params| async move {
        let result: p::AssistantRunTaskResult = bridge
            .v3(
                "assistant/run_task",
                &json!({ "text": params.text, "mode": params.mode.map(v3_mode) }),
            )
            .await?;
        Ok(task(result.task))
    });
    router.handle::<q::AssistantTaskStop, _, _>(|bridge, _| async move {
        bridge
            .v3::<_, p::AssistantStopTaskResult>("assistant/stop_task", &json!({}))
            .await?;
        bridge.settled().await;
        status_of(&bridge).await
    });
    router.handle::<q::AssistantConfirmReply, _, _>(|bridge, params| async move {
        let result: std::result::Result<p::AssistantConfirmReplyResult, _> = bridge
            .v3(
                "assistant/confirm_reply",
                &json!({ "confirm_id": params.confirm_id.0, "approved": params.approved }),
            )
            .await;
        match result {
            Ok(_) => {
                bridge.settled().await;
                Ok(Empty {})
            }
            Err(error) if error.code == windagent_api_v4::error::ErrorCode::NotFound => {
                Err(windagent_api_v4::error::ApiError::new(
                    windagent_api_v4::error::ErrorCode::ApprovalExpired,
                    "Yêu cầu này không còn chờ xác nhận.",
                ))
            }
            Err(error) => Err(error),
        }
    });
    router.handle::<q::AssistantTranscribe, _, _>(|bridge, params| async move {
        let result: p::AssistantTranscribeResult = bridge
            .v3(
                "assistant/transcribe",
                &json!({ "pcm16k_base64": params.pcm16k_base64 }),
            )
            .await?;
        Ok(q::AssistantTranscript { text: result.text })
    });
    voice::register(router);
}

async fn status_of(bridge: &Bridge) -> Result<q::AssistantStatus> {
    let status: p::AssistantStatusResult = bridge.v3("assistant/status", &json!({})).await?;
    Ok(convert_status(status, bridge.assistant.pending()))
}

async fn sources(bridge: &Bridge) -> Result<q::AssistantSourceListResult> {
    let result: p::AssistantListSourcesResult =
        bridge.v3("assistant/list_sources", &json!({})).await?;
    let mut items = Vec::new();
    for screen in result.screens {
        items.push(q::AssistantSource {
            target_id: screen.id,
            kind: q::AssistantSourceKind::Screen,
            title: screen.title,
            width: u32::try_from(screen.width.get()).unwrap_or(u32::MAX),
            height: u32::try_from(screen.height.get()).unwrap_or(u32::MAX),
            is_primary: screen.is_primary,
        });
    }
    for window in result.windows {
        items.push(q::AssistantSource {
            target_id: window.id,
            kind: q::AssistantSourceKind::Window,
            title: window.title,
            width: u32::try_from(window.width.get()).unwrap_or(u32::MAX),
            height: u32::try_from(window.height.get()).unwrap_or(u32::MAX),
            is_primary: false,
        });
    }
    Ok(q::AssistantSourceListResult { items })
}

fn history(
    bridge: &Bridge,
    params: q::AssistantHistoryListParams,
) -> Result<q::AssistantHistoryListResult> {
    let watermark = bridge.hub.watermark::<q::AssistantTopic>(None);
    let cursor = params
        .cursor
        .as_ref()
        .map(|cursor| parse_history_cursor(cursor.as_str()))
        .transpose()?;
    let limit = super::session::page_size(params.limit);
    let inner = bridge.assistant.lock();
    let all: Vec<&q::AssistantHistoryEntry> = inner.history.iter().rev().collect();
    let mut items: Vec<q::AssistantHistoryEntry> = all
        .into_iter()
        .filter(|entry| {
            cursor.is_none_or(|(at, id)| {
                entry.at_ms.get() < at || (entry.at_ms.get() == at && entry.entry_id.get() < id)
            })
        })
        .take(limit + 1)
        .cloned()
        .collect();
    let has_more = items.len() > limit;
    items.truncate(limit);
    let next_cursor = if has_more {
        items
            .last()
            .map(|entry| Cursor::from(format!("{}|{:09}", entry.at_ms.get(), entry.entry_id.get())))
    } else {
        None
    };
    Ok(q::AssistantHistoryListResult {
        items,
        next_cursor,
        watermark,
    })
}

fn parse_history_cursor(cursor: &str) -> Result<(u64, u64)> {
    let bad = || error::invalid("cursor", "Vị trí trong danh sách không hợp lệ.");
    let (at, id) = cursor.split_once('|').ok_or_else(bad)?;
    Ok((
        at.parse::<u64>().map_err(|_| bad())?,
        id.parse::<u64>().map_err(|_| bad())?,
    ))
}

fn publish_status(bridge: &Bridge) {
    let status = convert_status(
        bridge.state.assistant.status(&bridge.state),
        bridge.assistant.pending(),
    );
    bridge
        .hub
        .publish::<q::AssistantTopic>(None, &q::AssistantEvent::StatusChanged(Box::new(status)));
}

/// Dịch thông báo v3 của trợ lý thành sự kiện v4.
pub async fn project(bridge: &Bridge, event: &HostEvent) {
    let HostEvent::Assistant(update) = event else {
        return;
    };
    match update {
        p::AssistantUpdate::StateChanged { .. } => publish_status(bridge),
        p::AssistantUpdate::Interrupted => bridge
            .hub
            .publish::<q::AssistantTopic>(None, &q::AssistantEvent::AudioInterrupted(Empty {})),
        p::AssistantUpdate::InputTranscript { text, finished } => {
            transcript(bridge, q::AssistantSpeaker::User, text, *finished);
            if *finished && !text.trim().is_empty() {
                bridge
                    .assistant
                    .add_history(bridge, q::AssistantSpeaker::User, text.clone(), true);
            }
        }
        p::AssistantUpdate::OutputTranscript { text, finished } => {
            transcript(bridge, q::AssistantSpeaker::Assistant, text, *finished);
            if *finished && !text.trim().is_empty() {
                bridge.assistant.add_history(
                    bridge,
                    q::AssistantSpeaker::Assistant,
                    text.clone(),
                    true,
                );
            }
        }
        p::AssistantUpdate::TurnComplete => bridge
            .hub
            .publish::<q::AssistantTopic>(None, &q::AssistantEvent::TurnCompleted(Empty {})),
        p::AssistantUpdate::ScreenFrame {
            mime_type,
            data_base64,
            width,
            height,
            source_title,
        } => {
            screen_frame(
                bridge,
                mime_type.clone(),
                data_base64.clone(),
                *width,
                *height,
                source_title.clone(),
            );
        }
        p::AssistantUpdate::ToolActivity {
            call_id,
            name,
            status,
            summary,
        } => activity(
            bridge,
            q::AssistantActivityKind::Tool,
            call_id,
            name,
            *status,
            summary,
        ),
        p::AssistantUpdate::CommandActivity {
            call_id,
            line,
            status,
            summary,
        } => activity(
            bridge,
            q::AssistantActivityKind::Command,
            call_id,
            line,
            *status,
            summary,
        ),
        p::AssistantUpdate::GroundingSources { sources } => {
            bridge.hub.publish::<q::AssistantTopic>(
                None,
                &q::AssistantEvent::SourcesFound {
                    items: sources
                        .iter()
                        .map(|source| q::AssistantLink {
                            title: source.title.clone(),
                            url: source.url.clone(),
                        })
                        .collect(),
                },
            )
        }
        p::AssistantUpdate::ModeChanged { .. }
        | p::AssistantUpdate::PlannerState { .. }
        | p::AssistantUpdate::TaskList { .. } => publish_status(bridge),
        p::AssistantUpdate::ConfirmRequest {
            confirm_id,
            line,
            reason,
            risk,
        } => {
            let confirm = q::AssistantConfirm {
                confirm_id: confirm_id.clone().into(),
                command: line.clone(),
                reason: reason.clone(),
                risk: u32::try_from(risk.get()).unwrap_or(u32::MAX),
            };
            bridge.assistant.lock().pending = Some(confirm.clone());
            bridge
                .hub
                .publish::<q::AssistantTopic>(None, &q::AssistantEvent::ConfirmRequested(confirm));
            publish_status(bridge);
        }
        p::AssistantUpdate::ConfirmResolved {
            confirm_id,
            approved,
        } => {
            {
                let mut inner = bridge.assistant.lock();
                if inner
                    .pending
                    .as_ref()
                    .is_some_and(|pending| pending.confirm_id.as_str() == confirm_id)
                {
                    inner.pending = None;
                }
            }
            bridge.hub.publish::<q::AssistantTopic>(
                None,
                &q::AssistantEvent::ConfirmResolved {
                    confirm_id: confirm_id.clone().into(),
                    approved: *approved,
                },
            );
            publish_status(bridge);
        }
        p::AssistantUpdate::AudioChunk { .. } => {}
    }
}

fn transcript(bridge: &Bridge, speaker: q::AssistantSpeaker, text: &str, finished: bool) {
    bridge.hub.publish::<q::AssistantTopic>(
        None,
        &q::AssistantEvent::TranscriptUpdated {
            speaker,
            text: text.to_owned(),
            finished,
        },
    );
}

fn activity(
    bridge: &Bridge,
    kind: q::AssistantActivityKind,
    call_id: &str,
    label: &str,
    status: p::AssistantToolStatus,
    summary: &str,
) {
    let status = match status {
        p::AssistantToolStatus::Running => q::AssistantActivityStatus::Running,
        p::AssistantToolStatus::Completed => q::AssistantActivityStatus::Completed,
        p::AssistantToolStatus::Failed => q::AssistantActivityStatus::Failed,
    };
    bridge.hub.publish::<q::AssistantTopic>(
        None,
        &q::AssistantEvent::ActivityUpdated(q::AssistantActivity {
            call_id: call_id.to_owned(),
            kind,
            label: label.to_owned(),
            status,
            summary: summary.to_owned(),
        }),
    );
}

fn screen_frame(
    bridge: &Bridge,
    mime_type: String,
    data_base64: String,
    width: p::SafeU64,
    height: p::SafeU64,
    source_title: String,
) {
    let Ok(bytes) = crate::rpc::handlers::decode_base64(&data_base64) else {
        return;
    };
    let objects = bridge.state.objects.clone();
    let hub = std::sync::Arc::clone(&bridge.hub);
    let event_width = u32::try_from(width.get()).unwrap_or(0);
    let event_height = u32::try_from(height.get()).unwrap_or(0);
    tokio::spawn(async move {
        let stored = tokio::task::spawn_blocking(move || objects.put_bytes(&bytes)).await;
        let Ok(Ok(hash)) = stored else {
            return;
        };
        hub.publish::<q::AssistantTopic>(
            None,
            &q::AssistantEvent::ScreenCaptured {
                blob_id: BlobId::from(hash.as_str().to_owned()),
                media_type: mime_type,
                width: event_width,
                height: event_height,
                source_title,
            },
        );
    });
}

pub fn convert_status(
    live: p::AssistantStatusResult,
    pending: Option<q::AssistantConfirm>,
) -> q::AssistantStatus {
    q::AssistantStatus {
        state: match live.state {
            p::AssistantState::Idle => q::AssistantState::Idle,
            p::AssistantState::Connecting => q::AssistantState::Connecting,
            p::AssistantState::Connected => q::AssistantState::Connected,
            p::AssistantState::Error => q::AssistantState::Error,
        },
        mode: match live.mode {
            p::AssistantMode::DryRun => q::AssistantMode::DryRun,
            p::AssistantMode::Background => q::AssistantMode::Background,
            p::AssistantMode::Drive => q::AssistantMode::Drive,
            p::AssistantMode::Guide => q::AssistantMode::Guide,
        },
        capture: q::AssistantCapture {
            mode: match live.capture_mode {
                p::AssistantCaptureMode::Off => q::AssistantCaptureMode::Off,
                p::AssistantCaptureMode::Screen => q::AssistantCaptureMode::Screen,
                p::AssistantCaptureMode::Window => q::AssistantCaptureMode::Window,
            },
            target_id: live.capture_target_id,
            target_title: live.capture_target_title,
            thumbnail: None,
        },
        model_id: live.model_id,
        voice_name: live.voice_name,
        planner_model: live.planner_model,
        decision_model: live.decision_model,
        stt_model: live.stt_model,
        has_gemini_key: live.has_gemini_key,
        planner_state: match live.planner_state {
            p::AssistantPlannerState::Idle => q::AssistantPlannerState::Idle,
            p::AssistantPlannerState::Planning => q::AssistantPlannerState::Planning,
            p::AssistantPlannerState::Acting => q::AssistantPlannerState::Acting,
            p::AssistantPlannerState::AwaitingConfirm => q::AssistantPlannerState::AwaitingConfirm,
            p::AssistantPlannerState::Done => q::AssistantPlannerState::Done,
            p::AssistantPlannerState::Stopped => q::AssistantPlannerState::Stopped,
            p::AssistantPlannerState::Error => q::AssistantPlannerState::Error,
        },
        planner_detail: live.planner_detail,
        tasks: live.tasks.into_iter().map(task).collect(),
        pending_confirm: pending,
        error: live.error,
    }
}

fn task(value: p::AssistantTask) -> q::AssistantTask {
    q::AssistantTask {
        task_id: convert::num(value.id),
        title: value.title,
        status: match value.status {
            p::AssistantTaskStatus::Active => q::AssistantTaskStatus::Active,
            p::AssistantTaskStatus::Queued => q::AssistantTaskStatus::Queued,
            p::AssistantTaskStatus::Done => q::AssistantTaskStatus::Done,
            p::AssistantTaskStatus::Stopped => q::AssistantTaskStatus::Stopped,
        },
        outcome: value.outcome,
    }
}

fn v3_mode(mode: q::AssistantMode) -> p::AssistantMode {
    match mode {
        q::AssistantMode::DryRun => p::AssistantMode::DryRun,
        q::AssistantMode::Background => p::AssistantMode::Background,
        q::AssistantMode::Drive => p::AssistantMode::Drive,
        q::AssistantMode::Guide => p::AssistantMode::Guide,
    }
}

fn v3_capture_mode(mode: q::AssistantCaptureMode) -> p::AssistantCaptureMode {
    match mode {
        q::AssistantCaptureMode::Off => p::AssistantCaptureMode::Off,
        q::AssistantCaptureMode::Screen => p::AssistantCaptureMode::Screen,
        q::AssistantCaptureMode::Window => p::AssistantCaptureMode::Window,
    }
}
