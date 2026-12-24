//! Live Virtual Assistant (`assistant/*`) protocol v3 contract (Gemini 4 Live API).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::v3::common::*;
pub use windagent_assistant_api::{
    AssistantCaptureMode, AssistantListSourcesResult, AssistantMode, AssistantPlannerState,
    AssistantRunTaskParams, AssistantRunTaskResult, AssistantScreenSource,
    AssistantSetConfigParams, AssistantSetConfigResult, AssistantSource, AssistantStartParams,
    AssistantStartResult, AssistantState, AssistantStatusResult, AssistantTask,
    AssistantTaskStatus, AssistantToolStatus, AssistantUpdate, AssistantWindowSource,
    DEFAULT_ASSISTANT_MODEL, DEFAULT_ASSISTANT_STT_MODEL,
};

pub const ASSISTANT_STATUS: &str = "assistant/status";
pub const ASSISTANT_LIST_SOURCES: &str = "assistant/list_sources";
pub const ASSISTANT_START: &str = "assistant/start";
pub const ASSISTANT_STOP: &str = "assistant/stop";
pub const ASSISTANT_SEND_AUDIO: &str = "assistant/send_audio";
pub const ASSISTANT_SEND_TEXT: &str = "assistant/send_text";
pub const ASSISTANT_SET_CAPTURE: &str = "assistant/set_capture";
pub const ASSISTANT_SET_CONTEXT: &str = "assistant/set_context";
pub const ASSISTANT_SET_MODE: &str = "assistant/set_mode";
pub const ASSISTANT_RUN_TASK: &str = "assistant/run_task";
pub const ASSISTANT_STOP_TASK: &str = "assistant/stop_task";
pub const ASSISTANT_CONFIRM_REPLY: &str = "assistant/confirm_reply";
pub const ASSISTANT_TRANSCRIBE: &str = "assistant/transcribe";
pub const ASSISTANT_SET_CONFIG: &str = "assistant/set_config";
pub const ASSISTANT_UPDATE: &str = "assistant/update";

pub use windagent_assistant_api::DEFAULT_ASSISTANT_VOICE;
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantStatusParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantListSourcesParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantStopParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantStopResult {
    pub state: AssistantState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantSendAudioParams {
    /// Base64-encoded 16-bit signed little-endian mono PCM at 16 kHz.
    pub pcm16k_base64: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantSendAudioResult {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantSendTextParams {
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantSendTextResult {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantSetCaptureParams {
    pub mode: AssistantCaptureMode,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub target_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantSetCaptureResult {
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantSetContextParams {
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantSetContextResult {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantSetModeParams {
    pub mode: AssistantMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantSetModeResult {
    pub mode: AssistantMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantStopTaskParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantStopTaskResult {
    pub state: AssistantPlannerState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantConfirmReplyParams {
    pub confirm_id: String,
    pub approved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantConfirmReplyResult {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantTranscribeParams {
    /// Base64-encoded 16-bit signed little-endian mono PCM at 16 kHz.
    pub pcm16k_base64: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantTranscribeResult {
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssistantUpdateNotification {
    pub seq: SafeU64,
    pub update: AssistantUpdate,
}
