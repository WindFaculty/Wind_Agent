//! Catalogue snapshots and errors shared with the host.

use crate::{GatewayError, ModelHealth, ModelPrice, ModelRateLimit, Protocol};
use serde::{Deserialize, Serialize};
use windagent_types::{ModelId, ProviderId};

/// Context window assumed for threshold calculations until the user sets one.
/// "128K" in DES-G3-031 (TC-M1-008 uses 128,000).
pub const DEFAULT_CONTEXT_WINDOW: u64 = 128_000;

/// A catalogue row as the UI sees it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CatalogEntry {
    pub provider_id: ProviderId,
    pub model_id: ModelId,
    pub display_name: String,
    pub protocol: Protocol,
    pub context_window: Option<u64>,
    pub max_output_tokens: Option<u64>,
    pub supports_tools: bool,
    pub supports_reasoning: bool,
    pub has_key: bool,
    pub free: bool,
    pub local: bool,
    pub price: Option<ModelPrice>,
    pub health: Option<ModelHealth>,
    pub vram_mib: Option<u64>,
    pub rate_limit: Option<ModelRateLimit>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub enum CatalogError {
    Io(String),
    Invalid(String),
    Provider(GatewayError),
}

impl std::fmt::Display for CatalogError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(message) => write!(formatter, "catalog I/O error: {message}"),
            Self::Invalid(message) => write!(formatter, "catalog is invalid: {message}"),
            Self::Provider(error) => write!(formatter, "catalog provider error: {error}"),
        }
    }
}

impl std::error::Error for CatalogError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Provider(error) => Some(error),
            Self::Io(_) | Self::Invalid(_) => None,
        }
    }
}

/// What a model is for. Only a free [`ModelKind::Chat`] model needs no opt-in;
/// the other kinds wait for the user. A catalogue refresh turns nothing on:
/// the host switches off the free models it brings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelKind {
    Chat,
    Embedding,
    Moderation,
    Rerank,
    Vision,
    Voice,
    Decision,
}

impl ModelKind {
    #[must_use]
    pub fn is_chat(self) -> bool {
        matches!(self, Self::Chat)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogModel {
    pub provider_id: ProviderId,
    pub model_id: ModelId,
    pub display_name: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_u64::deserialize"
    )]
    pub context_window: Option<u64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_u64::deserialize"
    )]
    pub max_output_tokens: Option<u64>,
    #[serde(default)]
    pub supports_tools: bool,
    #[serde(default)]
    pub supports_reasoning: bool,
    /// Per-model protocol override for multi-protocol providers such as
    /// OpenCode Go / Zen; absent means "use the provider's primary protocol".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<Protocol>,
    /// Per-model price override; absent means "use the bundled price table".
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_price::deserialize"
    )]
    pub price: Option<ModelPrice>,
    /// Kind the provider declared (or, failing that, the name suggests).
    /// Absent falls back to the name when deciding whether the model chats.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ModelKind>,
}

mod optional_price {
    use crate::ModelPrice;
    use serde::{Deserialize, Deserializer};

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<ModelPrice>, D::Error> {
        Option::<ModelPrice>::deserialize(deserializer)
    }
}

impl CatalogModel {
    /// Whether this model is used for conversation. The protocol of the call
    /// wins (`gemini_live` and `gemini_decisions` never chat), then the kind
    /// the provider declared, then the model name.
    #[must_use]
    pub fn is_chat(&self, effective_protocol: Protocol) -> bool {
        if matches!(
            effective_protocol,
            Protocol::GeminiLive | Protocol::GeminiDecisions
        ) {
            return false;
        }
        match self.kind {
            Some(kind) => kind.is_chat(),
            None => !is_non_chat_model_name(self.model_id.as_str(), &self.display_name),
        }
    }

    #[must_use]
    pub fn context_window_or_default(&self) -> u64 {
        self.context_window.unwrap_or(DEFAULT_CONTEXT_WINDOW)
    }

    #[must_use]
    pub fn effective_protocol(&self, provider: &impl AsRef<Protocol>) -> Protocol {
        self.protocol.unwrap_or(*provider.as_ref())
    }
}

mod optional_u64 {
    use serde::{Deserialize, Deserializer};

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<u64>, D::Error> {
        Option::<u64>::deserialize(deserializer)
    }
}

/// Model-name fallback for kinds providers did not declare: embeddings,
/// guard/moderation, rerank, image/video and voice models never chat.
pub fn is_non_chat_model_name(model_id: &str, display_name: &str) -> bool {
    let haystack = format!("{model_id} {display_name}").to_ascii_lowercase();
    const TOKENS: &[&str] = &[
        "embedding",
        "embed-",
        "-embed",
        "/embed",
        "_embed",
        "embed_",
        "bge-",
        "e5-",
        "gte-",
        "voyage-",
        "moderation",
        "llama-guard",
        "guard-",
        "-guard",
        "shieldgemma",
        "rerank",
        "re-rank",
        "dall-e",
        "dall·e",
        "gpt-image",
        "imagen",
        "stable-diffusion",
        "sdxl",
        "veo-",
        "sora-",
        "whisper",
        "tts-",
        "-tts",
        "speech-",
        "transcribe",
        "transcription",
        "native-audio",
        "-audio",
        "audio-",
        "realtime",
        "-live",
        "voice-",
        "-voice",
        "stt-",
        "asr-",
        "-decision",
        "decision-",
        "clip-",
        "-clip",
        "video-",
        "-video",
        "image-",
        "-image",
    ];
    TOKENS.iter().any(|token| haystack.contains(token))
}
