//! Provider catalogue metadata.

use crate::{AuthKind, Protocol};
use serde::{Deserialize, Serialize};
use windagent_types::ProviderId;

/// Built-in provider id for ChatGPT Codex app-server calls.
pub const CODEX_PROVIDER_ID: &str = "openai-codex";

/// Discovered local Ollama model metadata from `/api/tags` + `/api/show`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OllamaModelInfo {
    pub name: String,
    pub context_length: Option<u64>,
    pub supports_tools: bool,
    pub supports_vision: bool,
    pub supports_thinking: bool,
    pub vram_mib: Option<u64>,
    /// Capabilities named by `/api/show` (such as `completion`, `embedding`).
    pub capabilities: Vec<String>,
}

/// Chat Completions field that carries the model's earlier thinking back to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningReplay {
    /// Never sent: some upstreams reject the unknown field.
    Off,
    Reasoning,
    ReasoningContent,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Provider {
    pub id: ProviderId,
    pub name: String,
    pub protocol: Protocol,
    /// Ordered list of protocols supported by this provider (primary first).
    pub protocols: Vec<Protocol>,
    pub base_url: String,
    pub auth: AuthKind,
    /// Send `stream_options.include_usage` on Chat Completions.
    pub include_usage: bool,
    /// How thinking is sent back on Chat Completions; `None` picks the default
    /// for the host of `base_url` (see [`Provider::reasoning_replay`]).
    pub reasoning_replay: Option<ReasoningReplay>,
}

impl Provider {
    /// Normalizes a provider's protocol list so `primary` is always first and
    /// every entry is unique.
    #[must_use]
    pub fn normalize_protocols(primary: Protocol, extra: &[Protocol]) -> Vec<Protocol> {
        let mut list = Vec::with_capacity(1 + extra.len());
        list.push(primary);
        for &protocol in extra {
            if !list.contains(&protocol) {
                list.push(protocol);
            }
        }
        list
    }

    fn builtin(
        id: &str,
        name: &str,
        protocol: Protocol,
        extra_protocols: &[Protocol],
        base_url: &str,
        auth: AuthKind,
    ) -> Self {
        Self {
            id: ProviderId::from(id),
            name: name.to_string(),
            protocol,
            protocols: Self::normalize_protocols(protocol, extra_protocols),
            base_url: base_url.to_string(),
            auth,
            include_usage: true,
            reasoning_replay: None,
        }
    }

    #[must_use]
    pub fn supported_protocols(&self) -> Vec<Protocol> {
        Self::normalize_protocols(self.protocol, &self.protocols)
    }

    #[must_use]
    pub fn builtins() -> Vec<Self> {
        vec![
            Self::builtin(
                "nvidia",
                "NVIDIA",
                Protocol::OpenaiChat,
                &[],
                "https://integrate.api.nvidia.com/v1",
                AuthKind::Bearer,
            ),
            Self::builtin(
                "openrouter",
                "OpenRouter",
                Protocol::OpenaiChat,
                &[Protocol::OpenaiResponses, Protocol::AnthropicMessages],
                "https://openrouter.ai/api/v1",
                AuthKind::Bearer,
            ),
            Self::builtin(
                "openai",
                "OpenAI",
                Protocol::OpenaiResponses,
                &[Protocol::OpenaiChat],
                "https://api.openai.com/v1",
                AuthKind::Bearer,
            ),
            Self::builtin(
                CODEX_PROVIDER_ID,
                "OpenAI · Codex",
                Protocol::OpenaiResponses,
                &[],
                // Informational only. Codex owns transport and bearer authentication.
                "https://chatgpt.com",
                AuthKind::Bearer,
            ),
            Self::builtin(
                "anthropic",
                "Anthropic",
                Protocol::AnthropicMessages,
                &[],
                "https://api.anthropic.com",
                AuthKind::XApiKey,
            ),
            Self::builtin(
                "gemini",
                "Gemini",
                Protocol::GeminiGenerateContent,
                &[
                    Protocol::OpenaiChat,
                    Protocol::GeminiLive,
                    Protocol::GeminiDecisions,
                ],
                "https://generativelanguage.googleapis.com",
                AuthKind::XGoogApiKey,
            ),
            Self::builtin(
                "opencode-go",
                "OpenCode Go",
                Protocol::OpenaiChat,
                &[
                    Protocol::OpenaiResponses,
                    Protocol::AnthropicMessages,
                    Protocol::GeminiGenerateContent,
                ],
                "https://opencode.ai/inference/go",
                AuthKind::Bearer,
            ),
            Self::builtin(
                "opencode-zen",
                "OpenCode Zen",
                Protocol::OpenaiChat,
                &[
                    Protocol::OpenaiResponses,
                    Protocol::AnthropicMessages,
                    Protocol::GeminiGenerateContent,
                ],
                "https://opencode.ai/zen/v1",
                AuthKind::Bearer,
            ),
            // Local runtime; models arrive through discovery in a later phase.
            Self::builtin(
                "ollama",
                "Ollama",
                Protocol::Ollama,
                &[],
                "http://127.0.0.1:11434",
                AuthKind::None,
            ),
        ]
    }
}

impl AsRef<Protocol> for Provider {
    fn as_ref(&self) -> &Protocol {
        &self.protocol
    }
}
