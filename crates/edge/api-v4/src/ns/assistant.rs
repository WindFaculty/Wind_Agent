//! The desktop assistant, and the voice call with the main agent.
//!
//! Audio does not travel in these messages: the method that starts a
//! conversation returns a [`StreamTicket`] for it.

use windagent_api_macros::dto;

use crate::ns::vm::StreamTicket;
use crate::value::{
    BlobId, ConfirmId, Cursor, Empty, SafeU64, SessionId, VoiceCallId, Watermark, WorkspaceId,
};

crate::methods! {
    group D;
    /// State, settings and task queue of the assistant.
    query "assistant.status" AssistantStatusGet(Empty) -> AssistantStatusResult, v3 ["assistant/status"];
    /// What was said to and by the assistant, newest first. Kept apart from sessions.
    query "assistant.history.list" AssistantHistoryList(AssistantHistoryListParams)
        -> AssistantHistoryListResult, v3 [];
    /// Screens and windows the assistant can watch.
    query "assistant.source.list" AssistantSourceList(Empty) -> AssistantSourceListResult,
        v3 ["assistant/list_sources"];
    /// Sends a short piece of audio, for push-to-talk without an audio stream.
    command "assistant.audio.send" AssistantAudioSend(AssistantAudioParams) -> Empty,
        v3 ["assistant/send_audio"];
    /// Types a message. Works with and without a call.
    command "assistant.text.send" AssistantTextSend(AssistantTextParams) -> Empty,
        v3 ["assistant/send_text"];
    /// Chooses what the assistant watches.
    command "assistant.capture.set" AssistantCaptureSet(AssistantCaptureParams) -> AssistantStatus,
        v3 ["assistant/set_capture"];
    /// Tells the assistant which workspace and session the user is looking at.
    command "assistant.context.set" AssistantContextSet(AssistantContextParams) -> AssistantStatus,
        v3 ["assistant/set_context"];
    /// Sets how much the assistant may do on the desktop.
    command "assistant.mode.set" AssistantModeSet(AssistantModeParams) -> AssistantStatus,
        v3 ["assistant/set_mode"];
    /// Changes the models and the voice of the assistant. Omitted ones stay.
    command "assistant.config.set" AssistantConfigSet(AssistantConfigParams) -> AssistantStatus,
        v3 ["assistant/set_config"];
    /// Queues a desktop task.
    command "assistant.task.run" AssistantTaskRun(AssistantTaskRunParams) -> AssistantTask,
        v3 ["assistant/run_task"];
    /// Stops the task that is running.
    command "assistant.task.stop" AssistantTaskStop(Empty) -> AssistantStatus, v3 ["assistant/stop_task"];
    /// Answers a question the assistant asked before acting.
    command "assistant.confirm" AssistantConfirmReply(AssistantConfirmParams) -> Empty,
        v3 ["assistant/confirm_reply"];
    /// Turns recorded audio into text, without a conversation.
    command "assistant.transcribe" AssistantTranscribe(AssistantAudioParams) -> AssistantTranscript,
        v3 ["assistant/transcribe"], timeout_ms 120_000;
    /// Starts a voice call with an agent or the assistant. The app has one microphone: a call that is running is paused and resumes when this one ends or stops. A paused call keeps its audio WebSocket; the host sends nothing and ignores its audio while paused, `call.updated` reports the pause and the resume, and if the WebSocket dropped while paused, call `voice.call.start` for the paused target to open a new one.
    command "voice.call.start" VoiceCallStart(VoiceCallStartParams) -> VoiceCallStartResult,
        v3 ["assistant/start"];
    /// Ends the voice call; the paused call, if any, resumes. Succeeds when it already ended.
    command "voice.call.stop" VoiceCallStop(VoiceCallStopParams) -> Empty, v3 ["assistant/stop"];
    /// Which call holds the microphone, and which one waits paused.
    query "voice.call.get" VoiceCallGet(Empty) -> VoiceCallGetResult, v3 [];
}

crate::topics! {
    /// Everything the desktop assistant does.
    single "assistant" AssistantTopic => AssistantEvent;
    /// The voice call: who is listening.
    single "voice" VoiceTopic => VoiceEvent;
}

#[dto]
pub enum AssistantState {
    Idle,
    Connecting,
    Connected,
    Error,
}

#[dto]
pub enum AssistantCaptureMode {
    Off,
    Screen,
    Window,
}

/// How much the assistant may do on the desktop.
#[dto]
pub enum AssistantMode {
    /// Commands are recorded and never carried out.
    DryRun,
    /// Acts without moving the pointer or taking focus.
    Background,
    /// Uses the real mouse and keyboard.
    Drive,
    /// Only answers and explains.
    Guide,
}

#[dto]
pub enum AssistantPlannerState {
    Idle,
    Planning,
    Acting,
    AwaitingConfirm,
    Done,
    Stopped,
    Error,
}

#[dto]
pub enum AssistantTaskStatus {
    Active,
    Queued,
    Done,
    Stopped,
}

#[dto]
pub struct AssistantTask {
    pub task_id: SafeU64,
    pub title: String,
    pub status: AssistantTaskStatus,
    /// In Vietnamese, once the task ended.
    pub outcome: Option<String>,
}

#[dto]
pub struct AssistantConfirm {
    pub confirm_id: ConfirmId,
    /// The command that would run.
    pub command: String,
    /// In Vietnamese.
    pub reason: String,
    /// Higher is riskier.
    pub risk: u32,
}

#[dto]
pub struct AssistantCapture {
    pub mode: AssistantCaptureMode,
    pub target_id: Option<String>,
    pub target_title: Option<String>,
    /// Small picture of what is shared.
    pub thumbnail: Option<BlobId>,
}

#[dto]
pub struct AssistantStatus {
    pub state: AssistantState,
    pub mode: AssistantMode,
    pub capture: AssistantCapture,
    pub model_id: String,
    pub voice_name: String,
    pub planner_model: String,
    pub decision_model: String,
    pub stt_model: Option<String>,
    pub has_gemini_key: bool,
    pub planner_state: AssistantPlannerState,
    /// What the planner is doing, in Vietnamese.
    pub planner_detail: Option<String>,
    pub tasks: Vec<AssistantTask>,
    /// Set while the assistant waits for `assistant.confirm`.
    pub pending_confirm: Option<AssistantConfirm>,
    /// Why `state` is `error`, in Vietnamese.
    pub error: Option<String>,
}

#[dto]
pub struct AssistantStatusResult {
    pub status: AssistantStatus,
    /// Position in topic `assistant`.
    pub watermark: Watermark,
}

#[dto]
pub enum AssistantSourceKind {
    Screen,
    Window,
}

#[dto]
pub struct AssistantSource {
    pub target_id: String,
    pub kind: AssistantSourceKind,
    pub title: String,
    pub width: u32,
    pub height: u32,
    /// The main screen.
    pub is_primary: bool,
}

#[dto]
pub struct AssistantSourceListResult {
    pub items: Vec<AssistantSource>,
}

#[dto]
pub struct AssistantAudioParams {
    /// Base64 of 16-bit little-endian mono PCM at 16 kHz.
    pub pcm16k_base64: String,
}

#[dto]
pub struct AssistantTextParams {
    pub text: String,
}

#[dto]
pub struct AssistantCaptureParams {
    pub mode: AssistantCaptureMode,
    pub target_id: Option<String>,
}

#[dto]
pub struct AssistantContextParams {
    pub workspace_id: Option<WorkspaceId>,
    pub session_id: Option<SessionId>,
}

#[dto]
pub struct AssistantModeParams {
    pub mode: AssistantMode,
}

#[dto]
pub struct AssistantConfigParams {
    pub model_id: Option<String>,
    pub voice_name: Option<String>,
    pub planner_model: Option<String>,
    pub decision_model: Option<String>,
    pub stt_model: Option<String>,
}

#[dto]
pub struct AssistantTaskRunParams {
    pub text: String,
    /// The current mode when omitted.
    pub mode: Option<AssistantMode>,
}

#[dto]
pub struct AssistantConfirmParams {
    pub confirm_id: ConfirmId,
    pub approved: bool,
}

#[dto]
pub struct AssistantTranscript {
    pub text: String,
}

#[dto]
pub enum AssistantSpeaker {
    User,
    Assistant,
}

#[dto]
pub enum AssistantActivityKind {
    Tool,
    Command,
}

#[dto]
pub enum AssistantActivityStatus {
    Running,
    Completed,
    Failed,
}

/// A tool call or desktop command of the assistant.
#[dto]
pub struct AssistantActivity {
    pub call_id: String,
    pub kind: AssistantActivityKind,
    /// Tool name, or the command line.
    pub label: String,
    pub status: AssistantActivityStatus,
    /// In Vietnamese.
    pub summary: String,
}

#[dto]
pub struct AssistantLink {
    pub title: String,
    pub url: String,
}

#[dto]
pub struct AssistantHistoryEntry {
    pub entry_id: SafeU64,
    pub at_ms: SafeU64,
    pub speaker: AssistantSpeaker,
    pub text: String,
    /// Said in a call rather than typed.
    pub spoken: bool,
}

#[dto]
pub struct AssistantHistoryListParams {
    pub cursor: Option<Cursor>,
    pub limit: Option<u32>,
}

#[dto]
pub struct AssistantHistoryListResult {
    pub items: Vec<AssistantHistoryEntry>,
    pub next_cursor: Option<Cursor>,
    /// Position in topic `assistant`.
    pub watermark: Watermark,
}

#[dto(tag = "type", content = "data")]
pub enum AssistantEvent {
    /// A finished utterance or typed message.
    #[serde(rename = "history.added")]
    HistoryAdded(AssistantHistoryEntry),
    #[serde(rename = "status.changed")]
    StatusChanged(Box<AssistantStatus>),
    /// Stop playing the audio that is queued: the user interrupted.
    #[serde(rename = "audio.interrupted")]
    AudioInterrupted(Empty),
    /// The words so far of one utterance; replaces the previous text until `finished`.
    #[serde(rename = "transcript.updated")]
    TranscriptUpdated {
        speaker: AssistantSpeaker,
        text: String,
        finished: bool,
    },
    #[serde(rename = "turn.completed")]
    TurnCompleted(Empty),
    /// What the assistant sees now.
    #[serde(rename = "screen.captured")]
    ScreenCaptured {
        blob_id: BlobId,
        media_type: String,
        width: u32,
        height: u32,
        source_title: String,
    },
    #[serde(rename = "activity.updated")]
    ActivityUpdated(AssistantActivity),
    /// Web pages the answer is based on.
    #[serde(rename = "sources.found")]
    SourcesFound { items: Vec<AssistantLink> },
    #[serde(rename = "confirm.requested")]
    ConfirmRequested(AssistantConfirm),
    #[serde(rename = "confirm.resolved")]
    ConfirmResolved { confirm_id: ConfirmId, approved: bool },
}

/// Who a voice call talks to.
#[dto(tag = "kind")]
pub enum VoiceTarget {
    /// The agent of a session.
    Session { session_id: SessionId },
    Assistant,
}

#[dto]
pub enum VoiceCallState {
    Connecting,
    Listening,
    Speaking,
    /// Another voice conversation took over.
    Paused,
    Ended,
}

#[dto]
pub struct VoiceCall {
    pub call_id: VoiceCallId,
    pub target: VoiceTarget,
    pub state: VoiceCallState,
    pub started_ms: SafeU64,
    /// Why it is paused or ended, in Vietnamese.
    pub reason: Option<String>,
}

#[dto]
pub struct VoiceCallStartParams {
    pub target: VoiceTarget,
}

#[dto]
pub struct VoiceCallStartResult {
    pub call: VoiceCall,
    /// Microphone in, speech out: 16-bit mono PCM, 16 kHz in and 24 kHz out.
    pub audio: StreamTicket,
}

#[dto]
pub struct VoiceCallStopParams {
    pub call_id: VoiceCallId,
}

#[dto]
pub struct VoiceCallGetResult {
    /// The call that holds the microphone.
    pub active: Option<VoiceCall>,
    pub paused: Option<VoiceCall>,
    /// Position in topic `voice`.
    pub watermark: Watermark,
}

#[dto(tag = "type", content = "data")]
pub enum VoiceEvent {
    #[serde(rename = "call.updated")]
    CallUpdated(VoiceCall),
}
