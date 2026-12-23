use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    OpenaiChat,
    OpenaiResponses,
    AnthropicMessages,
    /// Google Gemini native `streamGenerateContent` API.
    GeminiGenerateContent,
    /// Google Gemini Live API (`BidiGenerateContent` over WebSocket).
    GeminiLive,
    /// Google Gemini Decisions API (`POST /v1beta/decisions`).
    GeminiDecisions,
    /// Local or remote Ollama runtime (`/api/chat`, `/api/tags`).
    Ollama,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AuthKind {
    Bearer,
    #[serde(rename = "x-api-key")]
    XApiKey,
    #[serde(rename = "x-goog-api-key")]
    XGoogApiKey,
    /// No key is read for this provider (local runtime).
    None,
}
