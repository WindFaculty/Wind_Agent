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
use tokio::sync::Notify;
use windagent_api_v4::error::{ApiError, ErrorCode};
use windagent_api_v4::ns::assistant as q;
use windagent_api_v4::value::{BlobId, Cursor, Empty, SafeU64};
use windagent_disk::Sha256Hex;
use windagent_events::AnyEvent;
use windagent_rpc::Router;
use windagent_types::Failure;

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
        let status = status_of(&bridge);
        Ok(q::AssistantStatusResult { status, watermark })
    });
    router.handle::<q::AssistantHistoryList, _, _>(|bridge, params| async move {
        history(&bridge, params)
    });
    router.handle::<q::AssistantSourceList, _, _>(|_, _| async move { Ok(sources().await) });
    router.handle::<q::AssistantAudioSend, _, _>(|bridge, params| async move {
        bridge
            .state
            .assistant
            .send_audio(params.pcm16k_base64)
            .await
            .map_err(told)?;
        Ok(Empty {})
    });
    router.handle::<q::AssistantTextSend, _, _>(|bridge, params| async move {
        let text = params.text.clone();
        bridge
            .state
            .assistant
            .send_text(text.clone())
            .await
            .map_err(told)?;
        if !text.trim().is_empty() {
            bridge
                .assistant
                .add_history(&bridge, q::AssistantSpeaker::User, text, false);
        }
        Ok(Empty {})
    });
    router.handle::<q::AssistantCaptureSet, _, _>(|bridge, params| async move {
        let mode = domain_capture_mode(params.mode);
        bridge
            .state
            .assistant
            .set_capture(mode, params.target_id)
            .await
            .map_err(told)?;
        bridge.settled().await;
        Ok(status_of(&bridge))
    });
    router.handle::<q::AssistantContextSet, _, _>(|bridge, params| async move {
        bridge.state.assistant.set_context(
            params.workspace_id.map(|id| id.0.into()),
            params.session_id.map(|id| id.0.into()),
        );
        bridge.settled().await;
        Ok(status_of(&bridge))
    });
    router.handle::<q::AssistantModeSet, _, _>(|bridge, params| async move {
        bridge
            .state
            .assistant
            .set_mode(domain_mode(params.mode))
            .await;
        bridge.settled().await;
        Ok(status_of(&bridge))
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
            .state
            .assistant
            .set_config(windagent_assistant_api::AssistantSetConfigParams {
                planner_model: params.planner_model,
                decision_model: params.decision_model,
                stt_model: params.stt_model,
            });
        bridge.settled().await;
        Ok(status_of(&bridge))
    });
    router.handle::<q::AssistantTaskRun, _, _>(|bridge, params| async move {
        let result = bridge
            .state
            .assistant
            .run_task(windagent_assistant_api::AssistantRunTaskParams {
                text: params.text,
                mode: params.mode.map(domain_mode),
            })
            .await
            .map_err(told)?;
        Ok(task(result.task))
    });
    router.handle::<q::AssistantTaskStop, _, _>(|bridge, _| async move {
        bridge.state.assistant.stop_task().await;
        bridge.settled().await;
        Ok(status_of(&bridge))
    });
    router.handle::<q::AssistantConfirmReply, _, _>(|bridge, params| async move {
        if !bridge
            .state
            .assistant
            .confirm_reply(&params.confirm_id.0, params.approved)
        {
            return Err(ApiError::new(
                ErrorCode::ApprovalExpired,
                "Yêu cầu này không còn chờ xác nhận.",
            ));
        }
        bridge.settled().await;
        Ok(Empty {})
    });
    router.handle::<q::AssistantTranscribe, _, _>(|bridge, params| async move {
        let text = bridge
            .state
            .assistant
            .transcribe(params.pcm16k_base64)
            .await
            .map_err(told)?;
        Ok(q::AssistantTranscript { text })
    });
    voice::register(router);
}

async fn start_service(bridge: &Bridge) -> Result<()> {
    let params = serde_json::from_value(serde_json::json!({})).map_err(error::internal)?;
    let started = bridge.state.assistant.start(params).await;
    started.map(drop).map_err(|message| {
        if message.contains("API key") {
            return error::from_failure(Failure::new(
                windagent_types::ErrorCode::ProviderAuth,
                message,
            ));
        }
        told(message)
    })
}

/// The assistant explains its own failures to the user.
fn told(message: String) -> ApiError {
    error::from_failure(Failure::new(windagent_types::ErrorCode::Internal, message))
}

fn status_of(bridge: &Bridge) -> q::AssistantStatus {
    convert_status(bridge.state.assistant.status(), bridge.assistant.pending())
}

async fn sources() -> q::AssistantSourceListResult {
    let result = windagent_assistant::Assistant::list_sources().await;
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
    q::AssistantSourceListResult { items }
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
    let status = convert_status(bridge.state.assistant.status(), pending);
    bridge
        .hub
        .publish::<q::AssistantTopic>(None, &q::AssistantEvent::StatusChanged(Box::new(status)));
}

/// Dịch thông báo v3 của trợ lý thành sự kiện v4.
pub async fn project(bridge: &Bridge, event: &AnyEvent) {
    let Some(update) = event.get::<windagent_assistant_api::AssistantUpdate>() else {
        return;
    };
    match update {
        windagent_assistant_api::AssistantUpdate::StateChanged { state, .. } => {
            let stopped = matches!(
                state,
                windagent_assistant_api::AssistantState::Idle
                    | windagent_assistant_api::AssistantState::Error
            );
            if stopped {
                bridge.assistant.flush_transcript(bridge);
            }
            publish_status(bridge, stopped);
        }
        windagent_assistant_api::AssistantUpdate::Interrupted => {
            bridge.assistant.flush_transcript(bridge);
            bridge
                .hub
                .publish::<q::AssistantTopic>(None, &q::AssistantEvent::AudioInterrupted(Empty {}));
        }
        windagent_assistant_api::AssistantUpdate::InputTranscript { text, finished } => {
            transcript(bridge, q::AssistantSpeaker::User, text, *finished);
            bridge
                .assistant
                .record_transcript(bridge, q::AssistantSpeaker::User, text, *finished);
        }
        windagent_assistant_api::AssistantUpdate::OutputTranscript { text, finished } => {
            transcript(bridge, q::AssistantSpeaker::Assistant, text, *finished);
            bridge.assistant.record_transcript(
                bridge,
                q::AssistantSpeaker::Assistant,
                text,
                *finished,
            );
        }
        windagent_assistant_api::AssistantUpdate::TurnComplete => {
            bridge.assistant.flush_transcript(bridge);
            bridge
                .hub
                .publish::<q::AssistantTopic>(None, &q::AssistantEvent::TurnCompleted(Empty {}));
        }
        windagent_assistant_api::AssistantUpdate::ScreenFrame {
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
        windagent_assistant_api::AssistantUpdate::ToolActivity {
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
        windagent_assistant_api::AssistantUpdate::CommandActivity {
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
        windagent_assistant_api::AssistantUpdate::GroundingSources { sources } => {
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
        windagent_assistant_api::AssistantUpdate::ModeChanged { .. }
        | windagent_assistant_api::AssistantUpdate::PlannerState { .. }
        | windagent_assistant_api::AssistantUpdate::TaskList { .. } => {
            publish_status(bridge, false)
        }
        windagent_assistant_api::AssistantUpdate::ConfirmRequest {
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
        windagent_assistant_api::AssistantUpdate::ConfirmResolved {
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
        windagent_assistant_api::AssistantUpdate::AudioChunk { .. } => {}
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
    status: windagent_assistant_api::AssistantToolStatus,
    summary: &str,
) {
    let status = match status {
        windagent_assistant_api::AssistantToolStatus::Running => {
            q::AssistantActivityStatus::Running
        }
        windagent_assistant_api::AssistantToolStatus::Completed => {
            q::AssistantActivityStatus::Completed
        }
        windagent_assistant_api::AssistantToolStatus::Failed => q::AssistantActivityStatus::Failed,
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
    width: windagent_types::SafeU64,
    height: windagent_types::SafeU64,
    source_title: String,
) {
    let Ok(bytes) = windagent_text::decode_base64(&data_base64) else {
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
    live: windagent_assistant_api::AssistantStatusResult,
    pending: Option<q::AssistantConfirm>,
) -> q::AssistantStatus {
    q::AssistantStatus {
        state: match live.state {
            windagent_assistant_api::AssistantState::Idle => q::AssistantState::Idle,
            windagent_assistant_api::AssistantState::Connecting => q::AssistantState::Connecting,
            windagent_assistant_api::AssistantState::Connected => q::AssistantState::Connected,
            windagent_assistant_api::AssistantState::Error => q::AssistantState::Error,
        },
        mode: match live.mode {
            windagent_assistant_api::AssistantMode::DryRun => q::AssistantMode::DryRun,
            windagent_assistant_api::AssistantMode::Background => q::AssistantMode::Background,
            windagent_assistant_api::AssistantMode::Drive => q::AssistantMode::Drive,
            windagent_assistant_api::AssistantMode::Guide => q::AssistantMode::Guide,
        },
        capture: q::AssistantCapture {
            mode: match live.capture_mode {
                windagent_assistant_api::AssistantCaptureMode::Off => q::AssistantCaptureMode::Off,
                windagent_assistant_api::AssistantCaptureMode::Screen => {
                    q::AssistantCaptureMode::Screen
                }
                windagent_assistant_api::AssistantCaptureMode::Window => {
                    q::AssistantCaptureMode::Window
                }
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
            windagent_assistant_api::AssistantPlannerState::Idle => q::AssistantPlannerState::Idle,
            windagent_assistant_api::AssistantPlannerState::Planning => {
                q::AssistantPlannerState::Planning
            }
            windagent_assistant_api::AssistantPlannerState::Acting => {
                q::AssistantPlannerState::Acting
            }
            windagent_assistant_api::AssistantPlannerState::AwaitingConfirm => {
                q::AssistantPlannerState::AwaitingConfirm
            }
            windagent_assistant_api::AssistantPlannerState::Done => q::AssistantPlannerState::Done,
            windagent_assistant_api::AssistantPlannerState::Stopped => {
                q::AssistantPlannerState::Stopped
            }
            windagent_assistant_api::AssistantPlannerState::Error => {
                q::AssistantPlannerState::Error
            }
        },
        planner_detail: live.planner_detail,
        tasks: live.tasks.into_iter().map(task).collect(),
        pending_confirm: pending,
        error: live.error,
    }
}

fn task(value: windagent_assistant_api::AssistantTask) -> q::AssistantTask {
    q::AssistantTask {
        task_id: convert::num(value.id),
        title: value.title,
        status: match value.status {
            windagent_assistant_api::AssistantTaskStatus::Active => q::AssistantTaskStatus::Active,
            windagent_assistant_api::AssistantTaskStatus::Queued => q::AssistantTaskStatus::Queued,
            windagent_assistant_api::AssistantTaskStatus::Done => q::AssistantTaskStatus::Done,
            windagent_assistant_api::AssistantTaskStatus::Stopped => {
                q::AssistantTaskStatus::Stopped
            }
        },
        outcome: value.outcome,
    }
}

fn domain_mode(mode: q::AssistantMode) -> windagent_assistant_api::AssistantMode {
    match mode {
        q::AssistantMode::DryRun => windagent_assistant_api::AssistantMode::DryRun,
        q::AssistantMode::Background => windagent_assistant_api::AssistantMode::Background,
        q::AssistantMode::Drive => windagent_assistant_api::AssistantMode::Drive,
        q::AssistantMode::Guide => windagent_assistant_api::AssistantMode::Guide,
    }
}

fn domain_capture_mode(
    mode: q::AssistantCaptureMode,
) -> windagent_assistant_api::AssistantCaptureMode {
    match mode {
        q::AssistantCaptureMode::Off => windagent_assistant_api::AssistantCaptureMode::Off,
        q::AssistantCaptureMode::Screen => windagent_assistant_api::AssistantCaptureMode::Screen,
        q::AssistantCaptureMode::Window => windagent_assistant_api::AssistantCaptureMode::Window,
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
