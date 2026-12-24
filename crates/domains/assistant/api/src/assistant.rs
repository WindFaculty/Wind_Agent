use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_types::{Event, SafeU64, SessionId, WorkspaceId, optional};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AssistantState {
    Idle,
    Connecting,
    Connected,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AssistantCaptureMode {
    Off,
    Screen,
    Window,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AssistantToolStatus {
    Running,
    Completed,
    Failed,
}

/// How the assistant may act on the desktop (Freefall-style modes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AssistantMode {
    /// Plan only: commands are recorded and never posted.
    DryRun,
    /// Use UI Automation patterns without moving the pointer or taking focus.
    Background,
    /// Use real `SendInput` mouse/keyboard events.
    Drive,
    /// Never act on the computer; only answer/explain.
    Guide,
}

/// Planner loop lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AssistantPlannerState {
    Idle,
    Planning,
    Acting,
    AwaitingConfirm,
    Done,
    Stopped,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AssistantTaskStatus {
    Active,
    Queued,
    Done,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantTask {
    pub id: SafeU64,
    pub title: String,
    pub status: AssistantTaskStatus,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub outcome: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantScreenSource {
    pub id: String,
    pub title: String,
    pub width: SafeU64,
    pub height: SafeU64,
    pub is_primary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantWindowSource {
    pub id: String,
    pub title: String,
    pub width: SafeU64,
    pub height: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantSource {
    pub title: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum AssistantUpdate {
    StateChanged {
        state: AssistantState,
        model_id: String,
        voice_name: String,
        capture_mode: AssistantCaptureMode,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        capture_target_id: Option<String>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        capture_target_title: Option<String>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        error: Option<String>,
    },
    AudioChunk {
        /// Base64-encoded 16-bit signed little-endian mono PCM at 24 kHz.
        pcm24k_base64: String,
    },
    Interrupted,
    InputTranscript {
        text: String,
        finished: bool,
    },
    OutputTranscript {
        text: String,
        finished: bool,
    },
    TurnComplete,
    ScreenFrame {
        mime_type: String,
        data_base64: String,
        width: SafeU64,
        height: SafeU64,
        source_title: String,
    },
    ToolActivity {
        call_id: String,
        name: String,
        status: AssistantToolStatus,
        summary: String,
    },
    GroundingSources {
        sources: Vec<AssistantSource>,
    },
    ModeChanged {
        mode: AssistantMode,
    },
    PlannerState {
        state: AssistantPlannerState,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        detail: Option<String>,
    },
    ConfirmRequest {
        confirm_id: String,
        line: String,
        reason: String,
        risk: SafeU64,
    },
    ConfirmResolved {
        confirm_id: String,
        approved: bool,
    },
    CommandActivity {
        call_id: String,
        line: String,
        status: AssistantToolStatus,
        summary: String,
    },
    TaskList {
        tasks: Vec<AssistantTask>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantStatusResult {
    pub state: AssistantState,
    pub model_id: String,
    pub voice_name: String,
    pub capture_mode: AssistantCaptureMode,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub capture_target_id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub capture_target_title: Option<String>,
    pub has_gemini_key: bool,
    pub mode: AssistantMode,
    pub planner_state: AssistantPlannerState,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub planner_detail: Option<String>,
    pub planner_model: String,
    pub decision_model: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub stt_model: Option<String>,
    pub tasks: Vec<AssistantTask>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantListSourcesResult {
    pub screens: Vec<AssistantScreenSource>,
    pub windows: Vec<AssistantWindowSource>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantStartParams {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub model_id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub voice_name: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub capture_mode: Option<AssistantCaptureMode>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub capture_target_id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub workspace_id: Option<WorkspaceId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub session_id: Option<SessionId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub system_prompt: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantStartResult {
    pub state: AssistantState,
    pub model_id: String,
    pub voice_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantRunTaskParams {
    pub text: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub mode: Option<AssistantMode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantRunTaskResult {
    pub task: AssistantTask,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantSetConfigParams {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub planner_model: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub decision_model: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub stt_model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantSetConfigResult {
    pub planner_model: String,
    pub decision_model: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub stt_model: Option<String>,
}

pub const DEFAULT_ASSISTANT_MODEL: &str = "gemini-4-live";

pub const DEFAULT_ASSISTANT_STT_MODEL: &str = "gemini-3.1-flash-lite";

impl Event for AssistantUpdate {}
