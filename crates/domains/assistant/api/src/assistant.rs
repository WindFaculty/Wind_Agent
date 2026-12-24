use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_types::{SafeU64, optional};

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
