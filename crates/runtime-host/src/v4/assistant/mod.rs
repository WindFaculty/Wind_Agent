//! `assistant.*`: trợ lý ảo trên màn hình và lịch sử hội thoại của nó.

mod spoken;
mod voice;
mod voice_audio;
mod voice_live;

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use rusqlite::{Connection, params};
use serde_json::json;
use tokio::sync::Notify;
use windagent_api_v4::ns::assistant as q;
use windagent_api_v4::value::{BlobId, Cursor, Empty, SafeU64};
use windagent_events::AnyEvent;
use windagent_protocol::v3 as p;
use windagent_rpc::Router;
use windagent_store::Sha256Hex;

pub(super) use self::spoken::Spoken;
use self::voice_live::merge_transcript;
use super::{Bridge, Result, convert, error};

pub use self::voice::Voice;

pub fn voice_project(bridge: &Arc<Bridge>, event: &AnyEvent) {
    voice::project(bridge, event);
}

const MAX_HISTORY: usize = 2000;

/// Lịch sử nói/nghe của trợ lý và câu hỏi đang chờ xác nhận. Không nằm
/// trong phiên chat nào; lịch sử lưu trong SQLite của hồ sơ host.
pub struct Assistant {
    inner: Mutex<Inner>,
    screen: Arc<ScreenFrames>,
    /// Tin nhắn của các phiên trò chuyện đã đi qua cuộc gọi thoại.
    pub(super) spoken: Spoken,
}

struct Inner {
    conn: Connection,
    history: VecDeque<q::AssistantHistoryEntry>,
    next_id: u64,
    pending: Option<q::AssistantConfirm>,
    pending_transcript: Option<PendingTranscript>,
}

struct PendingTranscript {
    speaker: q::AssistantSpeaker,
    text: String,
}

struct FrameJob {
    bytes: Vec<u8>,
    mime_type: String,
    width: u32,
    height: u32,
    source_title: String,
}

#[derive(Default)]
struct ScreenFrames {
    latest: Mutex<Option<FrameJob>>,
    notify: Notify,
}

impl ScreenFrames {
    fn offer(&self, job: FrameJob) {
        *self.latest.lock().unwrap_or_else(PoisonError::into_inner) = Some(job);
        self.notify.notify_one();
    }

    fn take(&self) -> Option<FrameJob> {
        self.latest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

impl Assistant {
    pub fn open(profile: &Path) -> std::io::Result<Self> {
        let conn = Connection::open(profile.join("assistant-history.sqlite"))
            .map_err(std::io::Error::other)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS assistant_history (
                entry_id INTEGER PRIMARY KEY,
                at_ms INTEGER NOT NULL,
                speaker TEXT NOT NULL,
                text TEXT NOT NULL,
                spoken INTEGER NOT NULL
            );",
        )
        .map_err(std::io::Error::other)?;
        let spoken = Spoken::open(profile)?;
        let mut history = VecDeque::new();
        let mut next_id = 0u64;
        {
            let mut statement = conn
                .prepare(
                    "SELECT entry_id, at_ms, speaker, text, spoken
                     FROM assistant_history ORDER BY entry_id ASC",
                )
                .map_err(std::io::Error::other)?;
            let rows = statement
                .query_map([], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, i64>(4)?,
                    ))
                })
                .map_err(std::io::Error::other)?;
            for row in rows {
                let (entry_id, at_ms, speaker, text, spoken) =
                    row.map_err(std::io::Error::other)?;
                let speaker = match speaker.as_str() {
                    "assistant" => q::AssistantSpeaker::Assistant,
                    _ => q::AssistantSpeaker::User,
                };
                let id = u64::try_from(entry_id).unwrap_or(0);
                next_id = next_id.max(id);
                history.push_back(q::AssistantHistoryEntry {
                    entry_id: SafeU64::new(id),
                    at_ms: SafeU64::new(u64::try_from(at_ms).unwrap_or(0)),
                    speaker,
                    text,
                    spoken: spoken != 0,
                });
            }
        }
        while history.len() > MAX_HISTORY {
            history.pop_front();
        }
        if let Some(oldest) = history.front().map(|entry| entry.entry_id.get()) {
            let _ = conn.execute(
                "DELETE FROM assistant_history WHERE entry_id < ?1",
                params![i64::try_from(oldest).unwrap_or(0)],
            );
        }
        Ok(Self {
            inner: Mutex::new(Inner {
                conn,
                history,
                next_id,
                pending: None,
                pending_transcript: None,
            }),
            screen: Arc::new(ScreenFrames::default()),
            spoken,
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn pending(&self) -> Option<q::AssistantConfirm> {
        self.lock().pending.clone()
    }

    fn append_locked(
        inner: &mut Inner,
        speaker: q::AssistantSpeaker,
        text: String,
        spoken: bool,
    ) -> q::AssistantHistoryEntry {
        inner.next_id += 1;
        let entry = q::AssistantHistoryEntry {
            entry_id: SafeU64::new(inner.next_id),
            at_ms: SafeU64::new(store_now()),
            speaker,
            text: text.clone(),
            spoken,
        };
        let speaker_name = match speaker {
            q::AssistantSpeaker::User => "user",
            q::AssistantSpeaker::Assistant => "assistant",
        };
        if let Err(error) = inner.conn.execute(
            "INSERT OR REPLACE INTO assistant_history (entry_id, at_ms, speaker, text, spoken)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                i64::try_from(entry.entry_id.get()).unwrap_or(i64::MAX),
                i64::try_from(entry.at_ms.get()).unwrap_or(i64::MAX),
                speaker_name,
                entry.text,
                i64::from(spoken),
            ],
        ) {
            eprintln!("windagent-runtime-host: api v4: assistant history: {error}");
        }
        inner.history.push_back(entry.clone());
        while inner.history.len() > MAX_HISTORY {
            if let Some(old) = inner.history.pop_front() {
                let _ = inner.conn.execute(
                    "DELETE FROM assistant_history WHERE entry_id <= ?1",
                    params![i64::try_from(old.entry_id.get()).unwrap_or(0)],
                );
            }
        }
        entry
    }

    fn add_history(
        &self,
        bridge: &Bridge,
        speaker: q::AssistantSpeaker,
        text: String,
        spoken: bool,
    ) {
        let mut inner = self.lock();
        let entry = Self::append_locked(&mut inner, speaker, text, spoken);
        // Phát dưới cùng khóa với việc thêm để danh sách khớp watermark.
        bridge
            .hub
            .publish::<q::AssistantTopic>(None, &q::AssistantEvent::HistoryAdded(entry));
    }

    fn flush_transcript_locked(bridge: &Bridge, inner: &mut Inner) {
        let Some(pending) = inner.pending_transcript.take() else {
            return;
        };
        let text = pending.text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        let entry = Self::append_locked(inner, pending.speaker, text, true);
        bridge
            .hub
            .publish::<q::AssistantTopic>(None, &q::AssistantEvent::HistoryAdded(entry));
    }

    fn record_transcript(
        &self,
        bridge: &Bridge,
        speaker: q::AssistantSpeaker,
        text: &str,
        finished: bool,
    ) {
        let mut inner = self.lock();
        if inner
            .pending_transcript
            .as_ref()
            .is_some_and(|pending| pending.speaker != speaker)
        {
            Self::flush_transcript_locked(bridge, &mut inner);
        }
        if !text.is_empty() {
            match &mut inner.pending_transcript {
                Some(pending) if pending.speaker == speaker => {
                    merge_transcript(&mut pending.text, text);
                }
                _ => {
                    inner.pending_transcript = Some(PendingTranscript {
                        speaker,
                        text: text.to_owned(),
                    });
                }
            }
        }
        if finished {
            Self::flush_transcript_locked(bridge, &mut inner);
        }
    }

    fn flush_transcript(&self, bridge: &Bridge) {
        let mut inner = self.lock();
        Self::flush_transcript_locked(bridge, &mut inner);
    }
}

/// Ghi nốt các mảnh chép lời đang gom khi cuộc gọi/trợ lý dừng.
pub(super) fn flush_pending_transcript(bridge: &Bridge) {
    bridge.assistant.flush_transcript(bridge);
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
    let cursor = params
        .cursor
        .as_ref()
        .map(|cursor| parse_history_cursor(cursor.as_str()))
        .transpose()?;
    let limit = super::session::page_size(params.limit);
    let inner = bridge.assistant.lock();
    let watermark = bridge.hub.watermark::<q::AssistantTopic>(None);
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

fn publish_status(bridge: &Bridge, clear_pending: bool) {
    let mut inner = bridge.assistant.lock();
    if clear_pending {
        inner.pending = None;
    }
    let pending = inner.pending.clone();
    let status = convert_status(bridge.state.assistant.status(&bridge.state), pending);
    bridge
        .hub
        .publish::<q::AssistantTopic>(None, &q::AssistantEvent::StatusChanged(Box::new(status)));
}

/// Dịch thông báo v3 của trợ lý thành sự kiện v4.
pub async fn project(bridge: &Bridge, event: &AnyEvent) {
    let Some(update) = event.get::<p::AssistantUpdate>() else {
        return;
    };
    match update {
        p::AssistantUpdate::StateChanged { state, .. } => {
            let stopped = matches!(state, p::AssistantState::Idle | p::AssistantState::Error);
            if stopped {
                bridge.assistant.flush_transcript(bridge);
            }
            publish_status(bridge, stopped);
        }
        p::AssistantUpdate::Interrupted => {
            bridge.assistant.flush_transcript(bridge);
            bridge
                .hub
                .publish::<q::AssistantTopic>(None, &q::AssistantEvent::AudioInterrupted(Empty {}));
        }
        p::AssistantUpdate::InputTranscript { text, finished } => {
            transcript(bridge, q::AssistantSpeaker::User, text, *finished);
            bridge
                .assistant
                .record_transcript(bridge, q::AssistantSpeaker::User, text, *finished);
        }
        p::AssistantUpdate::OutputTranscript { text, finished } => {
            transcript(bridge, q::AssistantSpeaker::Assistant, text, *finished);
            bridge.assistant.record_transcript(
                bridge,
                q::AssistantSpeaker::Assistant,
                text,
                *finished,
            );
        }
        p::AssistantUpdate::TurnComplete => {
            bridge.assistant.flush_transcript(bridge);
            bridge
                .hub
                .publish::<q::AssistantTopic>(None, &q::AssistantEvent::TurnCompleted(Empty {}));
        }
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
        | p::AssistantUpdate::TaskList { .. } => publish_status(bridge, false),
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
            publish_status(bridge, false);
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
            publish_status(bridge, false);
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
    bridge.assistant.screen.offer(FrameJob {
        bytes,
        mime_type,
        width: u32::try_from(width.get()).unwrap_or(0),
        height: u32::try_from(height.get()).unwrap_or(0),
        source_title,
    });
}

/// Xử lý tuần tự khung màn hình: tối đa 1 khung/giây, luôn lấy khung mới
/// nhất, và xóa blob của khung trước khi khung mới khác nội dung.
pub fn spawn(bridge: Arc<Bridge>) {
    tokio::spawn(screen_worker(bridge));
}

async fn screen_worker(bridge: Arc<Bridge>) {
    let screen = Arc::clone(&bridge.assistant.screen);
    let mut last: Option<Sha256Hex> = None;
    let mut next_allowed = Instant::now();
    loop {
        let Some(mut job) = next_job(&screen, &bridge).await else {
            break;
        };
        let now = Instant::now();
        if now < next_allowed {
            tokio::select! {
                () = bridge.stop.cancelled() => break,
                () = tokio::time::sleep_until(tokio::time::Instant::from_std(next_allowed)) => {}
            }
            if let Some(newer) = screen.take() {
                job = newer;
            }
        }
        next_allowed = Instant::now() + Duration::from_secs(1);
        let FrameJob {
            bytes,
            mime_type,
            width,
            height,
            source_title,
        } = job;
        let objects = bridge.state.objects.clone();
        let previous = last.clone();
        let stored =
            tokio::task::spawn_blocking(move || -> std::result::Result<Sha256Hex, String> {
                let hash = objects
                    .put_bytes(&bytes)
                    .map_err(|error| error.to_string())?;
                if let Some(previous) = previous
                    && previous != hash
                {
                    let _ = objects.remove(&previous);
                }
                Ok(hash)
            })
            .await;
        let Ok(Ok(hash)) = stored else {
            continue;
        };
        last = Some(hash.clone());
        bridge.hub.publish::<q::AssistantTopic>(
            None,
            &q::AssistantEvent::ScreenCaptured {
                blob_id: BlobId::from(hash.as_str().to_owned()),
                media_type: mime_type,
                width,
                height,
                source_title,
            },
        );
    }
}

async fn next_job(screen: &ScreenFrames, bridge: &Arc<Bridge>) -> Option<FrameJob> {
    loop {
        if let Some(job) = screen.take() {
            return Some(job);
        }
        tokio::select! {
            () = bridge.stop.cancelled() => return None,
            () = screen.notify.notified() => {}
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assistant_history_survives_restart_and_continues_ids() {
        let tmp = tempfile::tempdir().expect("temp");
        let profile = tmp.path();
        let first = Assistant::open(profile).expect("open");
        {
            let mut inner = first.lock();
            Assistant::append_locked(
                &mut inner,
                q::AssistantSpeaker::User,
                "xin chào".to_owned(),
                true,
            );
            Assistant::append_locked(
                &mut inner,
                q::AssistantSpeaker::Assistant,
                "chào bạn".to_owned(),
                true,
            );
            assert_eq!(inner.history.len(), 2);
            assert_eq!(inner.next_id, 2);
        }
        drop(first);

        let second = Assistant::open(profile).expect("reopen");
        {
            let mut inner = second.lock();
            assert_eq!(inner.history.len(), 2);
            assert_eq!(inner.history[0].text, "xin chào");
            assert_eq!(inner.history[1].text, "chào bạn");
            assert_eq!(inner.next_id, 2);
            let entry = Assistant::append_locked(
                &mut inner,
                q::AssistantSpeaker::User,
                "lần ba".to_owned(),
                false,
            );
            assert_eq!(entry.entry_id.get(), 3);
        }
    }

    #[test]
    fn assistant_history_keeps_only_the_latest_2000() {
        let tmp = tempfile::tempdir().expect("temp");
        let assistant = Assistant::open(tmp.path()).expect("open");
        {
            let mut inner = assistant.lock();
            for index in 1..=2005u64 {
                Assistant::append_locked(
                    &mut inner,
                    q::AssistantSpeaker::User,
                    format!("m{index}"),
                    false,
                );
            }
            assert_eq!(inner.history.len(), MAX_HISTORY);
            assert_eq!(
                inner.history.front().map(|entry| entry.entry_id.get()),
                Some(6)
            );
            assert_eq!(
                inner.history.back().map(|entry| entry.entry_id.get()),
                Some(2005)
            );
        }
        drop(assistant);
        let reopened = Assistant::open(tmp.path()).expect("reopen");
        let inner = reopened.lock();
        assert_eq!(inner.history.len(), MAX_HISTORY);
        assert_eq!(
            inner.history.front().map(|entry| entry.entry_id.get()),
            Some(6)
        );
    }
}
