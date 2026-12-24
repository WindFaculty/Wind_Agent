//! Built-in and custom model providers (DES-G3-053) and their HTTP clients.

use std::time::Duration;

use reqwest::redirect::Policy;
use serde::{Deserialize, Serialize};
use windagent_gateway_api::{AuthKind, Protocol};
use windagent_types::ProviderId;

use crate::error::GatewayError;

/// Default idle timeout between stream chunks, including the first byte.
pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// User-Agent sent to OpenCode inference endpoints to identify coding-agent traffic.
pub const OPENCODE_USER_AGENT: &str = concat!("windagent/", env!("CARGO_PKG_VERSION"));
/// Built-in provider id for ChatGPT Codex app-server calls.
pub const CODEX_PROVIDER_ID: &str = "openai-codex";

/// Discovered local Ollama model metadata from `/api/tags` + `/api/show`.
#[derive(Debug, Clone, PartialEq, Eq)]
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

#[derive(Debug, Clone, PartialEq, Eq)]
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

    /// The effective replay field. Without it a model with hidden thinking
    /// starts over after every tool call. On by default only where it was
    /// tried: OpenRouter, except model families whose thinking needs a
    /// signature, which the Chat Completions stream does not keep.
    #[must_use]
    pub fn reasoning_replay(&self, model_id: &str) -> ReasoningReplay {
        self.reasoning_replay.unwrap_or_else(|| {
            let openrouter = reqwest::Url::parse(&self.base_url)
                .is_ok_and(|url| url.host_str() == Some("openrouter.ai"));
            let signed = ["anthropic/", "openai/", "google/"]
                .iter()
                .any(|family| model_id.trim_start_matches('~').starts_with(family));
            if openrouter && !signed {
                ReasoningReplay::Reasoning
            } else {
                ReasoningReplay::Off
            }
        })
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

    /// True for built-in OpenCode providers (`opencode-go`, `opencode-zen`) or
    /// custom providers targeting OpenCode's inference / Zen endpoints.
    #[must_use]
    pub fn is_opencode(&self) -> bool {
        matches!(self.id.as_str(), "opencode-go" | "opencode-zen")
            || is_opencode_host(&self.base_url)
            || self.opencode_inference_root().is_some()
            || self.opencode_zen_base().is_some()
    }

    /// Returns `{origin}/inference/go` or `{origin}/inference` when this
    /// provider uses OpenCode's per-protocol `/inference` path layout
    /// (`/openai/v1/...`, `/anthropic/v1/...`, `/google/v1beta/...`).
    #[must_use]
    pub fn opencode_inference_root(&self) -> Option<String> {
        let url = reqwest::Url::parse(self.base_url.trim()).ok()?;
        let origin = url_origin(&url)?;
        let path = url.path().trim_end_matches('/');
        if is_opencode_inference_subpath(path, "/inference/go") {
            return Some(format!("{origin}/inference/go"));
        }
        let opencode_hint =
            self.id.as_str().starts_with("opencode") || is_opencode_host(&self.base_url);
        if opencode_hint && is_opencode_inference_subpath(path, "/inference") {
            return Some(format!("{origin}/inference"));
        }
        None
    }

    /// Returns `{origin}/zen/v1` when this provider uses OpenCode Zen's
    /// unified `/zen/v1` path layout.
    #[must_use]
    pub fn opencode_zen_base(&self) -> Option<String> {
        let url = reqwest::Url::parse(self.base_url.trim()).ok()?;
        let origin = url_origin(&url)?;
        let path = url.path().trim_end_matches('/');
        let opencode_hint =
            self.id.as_str().starts_with("opencode") || is_opencode_host(&self.base_url);
        if opencode_hint && matches!(path, "/zen" | "/zen/v1") {
            return Some(format!("{origin}/zen/v1"));
        }
        None
    }

    /// True for the built-in Google Gemini provider or a custom provider
    /// targeting Google's Generative Language API (`generativelanguage.googleapis.com`).
    #[must_use]
    pub fn is_google(&self) -> bool {
        self.id.as_str() == "gemini"
            || is_google_genai_host(&self.base_url)
            || self.google_genai_root().is_some()
    }

    /// Returns `(origin, api_version)` (e.g. `("https://generativelanguage.googleapis.com", "v1beta")`)
    /// when this provider uses Google's Generative Language API layout so both
    /// native `/{ver}/models/{model}:streamGenerateContent` and OpenAI-compat
    /// `/{ver}/openai/chat/completions` resolve cleanly regardless of which
    /// base URL variant the user entered.
    #[must_use]
    pub fn google_genai_root(&self) -> Option<(String, &'static str)> {
        let url = reqwest::Url::parse(self.base_url.trim()).ok()?;
        let origin = url_origin(&url)?;
        let path = url.path().trim_end_matches('/');
        let google_hint = self.id.as_str() == "gemini"
            || self.id.as_str().starts_with("gemini-")
            || self.id.as_str().starts_with("google-")
            || self.id.as_str() == "google"
            || is_google_genai_host(&self.base_url);
        if !google_hint {
            return None;
        }
        match path {
            "" | "/v1beta" | "/v1beta/openai" => Some((origin, "v1beta")),
            "/v1" | "/v1/openai" => Some((origin, "v1")),
            _ => None,
        }
    }

    /// Effective auth scheme for `protocol`. Multi-protocol OpenCode and Google
    /// endpoints use each upstream SDK's native auth header (`Bearer` for OpenAI,
    /// `x-api-key` for Anthropic, `x-goog-api-key` for Gemini).
    #[must_use]
    pub fn auth_for(&self, protocol: Protocol) -> AuthKind {
        if self.auth == AuthKind::None {
            return AuthKind::None;
        }
        if self.is_opencode() || self.is_google() {
            return match protocol {
                Protocol::OpenaiChat | Protocol::OpenaiResponses => AuthKind::Bearer,
                Protocol::AnthropicMessages => AuthKind::XApiKey,
                Protocol::GeminiGenerateContent
                | Protocol::GeminiLive
                | Protocol::GeminiDecisions => AuthKind::XGoogApiKey,
                Protocol::Ollama => AuthKind::None,
            };
        }
        self.auth
    }

    /// Attaches authentication headers for `protocol`.
    pub fn apply_auth_headers(
        &self,
        builder: reqwest::RequestBuilder,
        protocol: Protocol,
        key: &str,
    ) -> reqwest::RequestBuilder {
        if key.is_empty() {
            return builder;
        }
        match self.auth_for(protocol) {
            AuthKind::Bearer => builder.bearer_auth(key),
            AuthKind::XApiKey => builder.header("x-api-key", key),
            AuthKind::XGoogApiKey => builder.header("x-goog-api-key", key),
            AuthKind::None => builder,
        }
    }

    /// Attaches authentication headers plus OpenCode session routing headers
    /// (`x-opencode-session`) for inference requests.
    pub fn apply_inference_headers(
        &self,
        mut builder: reqwest::RequestBuilder,
        protocol: Protocol,
        key: &str,
        opencode_session: Option<&str>,
    ) -> reqwest::RequestBuilder {
        builder = self.apply_auth_headers(builder, protocol, key);
        if self.is_opencode()
            && let Some(session) = opencode_session
            && !session.is_empty()
        {
            builder = builder.header("x-opencode-session", session);
        }
        builder
    }

    /// One pooled client per provider. Redirects are disabled so a request can
    /// only ever reach the configured base URL.
    pub fn http_client(&self) -> Result<reqwest::Client, GatewayError> {
        if !is_secure_base_url(&self.base_url) {
            return Err(GatewayError::Network(format!(
                "provider {} has an insecure base URL",
                self.id
            )));
        }
        self.http_client_unchecked()
    }

    /// Client HTTP cho kênh lease nội bộ trong máy ảo guest (vd. `http://10.0.0.1:<port>`).
    /// Vẫn tắt redirect để yêu cầu chỉ đi đúng `base_url` đã cấu hình.
    pub fn http_client_allowing_insecure(&self) -> Result<reqwest::Client, GatewayError> {
        self.http_client_unchecked()
    }

    fn http_client_unchecked(&self) -> Result<reqwest::Client, GatewayError> {
        let mut builder = reqwest::Client::builder().redirect(Policy::none());
        if self.is_opencode() {
            builder = builder.user_agent(OPENCODE_USER_AGENT);
        }
        builder
            .build()
            .map_err(|error| GatewayError::Network(error.to_string()))
    }

    #[must_use]
    pub fn chat_completions_url(&self) -> String {
        if let Some(root) = self.opencode_inference_root() {
            return format!("{root}/openai/v1/chat/completions");
        }
        if let Some(zen) = self.opencode_zen_base() {
            return format!("{zen}/chat/completions");
        }
        if let Some((origin, ver)) = self.google_genai_root() {
            return format!("{origin}/{ver}/openai/chat/completions");
        }
        format!("{}/chat/completions", self.base_url.trim_end_matches('/'))
    }

    #[must_use]
    pub fn responses_url(&self) -> String {
        if let Some(root) = self.opencode_inference_root() {
            return format!("{root}/openai/v1/responses");
        }
        if let Some(zen) = self.opencode_zen_base() {
            return format!("{zen}/responses");
        }
        if let Some((origin, ver)) = self.google_genai_root() {
            return format!("{origin}/{ver}/openai/responses");
        }
        format!("{}/responses", self.base_url.trim_end_matches('/'))
    }

    #[must_use]
    pub fn messages_url(&self) -> String {
        if let Some(root) = self.opencode_inference_root() {
            return format!("{root}/anthropic/v1/messages");
        }
        if let Some(zen) = self.opencode_zen_base() {
            return format!("{zen}/messages");
        }
        let base = self.base_url.trim_end_matches('/');
        if base.ends_with("/v1") {
            format!("{base}/messages")
        } else {
            format!("{base}/v1/messages")
        }
    }

    #[must_use]
    pub fn gemini_stream_url(&self, model_id: &str) -> String {
        let model = model_id
            .trim()
            .strip_prefix("models/")
            .unwrap_or(model_id.trim());
        if let Some(root) = self.opencode_inference_root() {
            return format!("{root}/google/v1beta/models/{model}:streamGenerateContent?alt=sse");
        }
        if let Some(zen) = self.opencode_zen_base() {
            return format!("{zen}/models/{model}:streamGenerateContent?alt=sse");
        }
        if let Some((origin, ver)) = self.google_genai_root() {
            return format!("{origin}/{ver}/models/{model}:streamGenerateContent?alt=sse");
        }
        let base = self.base_url.trim_end_matches('/');
        if base.ends_with("/v1beta") || base.ends_with("/v1") {
            format!("{base}/models/{model}:streamGenerateContent?alt=sse")
        } else {
            format!("{base}/v1beta/models/{model}:streamGenerateContent?alt=sse")
        }
    }

    /// WebSocket endpoint for the Google Gemini Live API (`BidiGenerateContent`).
    #[must_use]
    pub fn gemini_live_ws_url(&self) -> String {
        let to_ws = |url: &str| {
            if let Some(rest) = url.strip_prefix("https://") {
                format!("wss://{rest}")
            } else if let Some(rest) = url.strip_prefix("http://") {
                format!("ws://{rest}")
            } else {
                url.to_string()
            }
        };
        if let Some((origin, ver)) = self.google_genai_root() {
            let ws_origin = to_ws(&origin);
            return format!(
                "{ws_origin}/ws/google.ai.generativelanguage.{ver}.GenerativeService.BidiGenerateContent"
            );
        }
        let base = self.base_url.trim().trim_end_matches('/');
        if base.contains("/ws/") {
            return to_ws(base);
        }
        let (stripped, ver) = if let Some(prefix) = base.strip_suffix("/v1beta") {
            (prefix, "v1beta")
        } else if let Some(prefix) = base.strip_suffix("/v1") {
            (prefix, "v1")
        } else {
            (base, "v1beta")
        };
        let ws_base = to_ws(stripped);
        format!(
            "{ws_base}/ws/google.ai.generativelanguage.{ver}.GenerativeService.BidiGenerateContent"
        )
    }

    /// HTTP endpoint for the Google Gemini Decisions API (`POST /{ver}/decisions`).
    #[must_use]
    pub fn gemini_decisions_url(&self) -> String {
        if let Some((origin, ver)) = self.google_genai_root() {
            return format!("{origin}/{ver}/decisions");
        }
        let base = self.base_url.trim().trim_end_matches('/');
        if base.ends_with("/v1beta") || base.ends_with("/v1") {
            format!("{base}/decisions")
        } else {
            format!("{base}/v1beta/decisions")
        }
    }

    #[must_use]
    pub fn ollama_base_url(&self) -> &str {
        let base = self.base_url.trim_end_matches('/');
        base.strip_suffix("/v1").unwrap_or(base)
    }

    #[must_use]
    pub fn ollama_chat_url(&self) -> String {
        format!("{}/api/chat", self.ollama_base_url())
    }

    #[must_use]
    pub fn models_url_for(&self, protocol: Protocol) -> String {
        if let Some(root) = self.opencode_inference_root() {
            return match protocol {
                Protocol::OpenaiChat => format!("{root}/v1/models"),
                Protocol::OpenaiResponses => format!("{root}/openai/v1/models"),
                Protocol::AnthropicMessages => format!("{root}/anthropic/v1/models"),
                Protocol::GeminiGenerateContent
                | Protocol::GeminiLive
                | Protocol::GeminiDecisions => format!("{root}/google/v1beta/models"),
                Protocol::Ollama => format!("{}/api/tags", self.ollama_base_url()),
            };
        }
        if let Some(zen) = self.opencode_zen_base() {
            return match protocol {
                Protocol::Ollama => format!("{}/api/tags", self.ollama_base_url()),
                _ => format!("{zen}/models"),
            };
        }
        if let Some((origin, ver)) = self.google_genai_root() {
            return match protocol {
                Protocol::GeminiGenerateContent
                | Protocol::GeminiLive
                | Protocol::GeminiDecisions => format!("{origin}/{ver}/models"),
                Protocol::OpenaiChat | Protocol::OpenaiResponses => {
                    format!("{origin}/{ver}/openai/models")
                }
                Protocol::AnthropicMessages => format!("{origin}/{ver}/messages/models"),
                Protocol::Ollama => format!("{}/api/tags", self.ollama_base_url()),
            };
        }
        let base = self.base_url.trim_end_matches('/');
        match protocol {
            Protocol::OpenaiChat | Protocol::OpenaiResponses => format!("{base}/models"),
            Protocol::AnthropicMessages => {
                if base.ends_with("/v1") {
                    format!("{base}/models")
                } else {
                    format!("{base}/v1/models")
                }
            }
            Protocol::GeminiGenerateContent | Protocol::GeminiLive | Protocol::GeminiDecisions => {
                if base.ends_with("/v1beta") || base.ends_with("/v1") {
                    format!("{base}/models")
                } else {
                    format!("{base}/v1beta/models")
                }
            }
            Protocol::Ollama => format!("{}/api/tags", self.ollama_base_url()),
        }
    }

    #[must_use]
    pub fn models_url(&self) -> String {
        self.models_url_for(self.protocol)
    }

    /// Minimal authenticated endpoint used by `providers/test` for `protocol`.
    #[must_use]
    pub fn probe_url_for(&self, protocol: Protocol) -> String {
        match protocol {
            Protocol::Ollama => format!("{}/api/version", self.ollama_base_url()),
            Protocol::GeminiGenerateContent | Protocol::GeminiLive | Protocol::GeminiDecisions => {
                format!("{}?pageSize=1", self.models_url_for(protocol))
            }
            Protocol::OpenaiChat | Protocol::OpenaiResponses | Protocol::AnthropicMessages => {
                self.models_url_for(protocol)
            }
        }
    }

    /// Minimal authenticated endpoint used by `providers/test`.
    #[must_use]
    pub fn probe_url(&self) -> String {
        self.probe_url_for(self.protocol)
    }

    /// Local runtime models cost nothing and are marked `local` in the catalog.
    #[must_use]
    pub fn is_local(&self) -> bool {
        self.protocol == Protocol::Ollama
    }
}

fn is_google_genai_host(base_url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(base_url.trim()) else {
        return false;
    };
    url.host_str()
        .is_some_and(|host| host.eq_ignore_ascii_case("generativelanguage.googleapis.com"))
}

fn is_opencode_host(base_url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(base_url.trim()) else {
        return false;
    };
    url.host_str().is_some_and(|host| {
        host.eq_ignore_ascii_case("opencode.ai")
            || host.to_ascii_lowercase().ends_with(".opencode.ai")
    })
}

fn url_origin(url: &reqwest::Url) -> Option<String> {
    let host = url.host_str()?;
    let scheme = url.scheme();
    match url.port() {
        Some(port) => Some(format!("{scheme}://{host}:{port}")),
        None => Some(format!("{scheme}://{host}")),
    }
}

fn is_opencode_inference_subpath(path: &str, root: &str) -> bool {
    if path == root {
        return true;
    }
    let Some(rest) = path.strip_prefix(root).and_then(|s| s.strip_prefix('/')) else {
        return false;
    };
    matches!(
        rest,
        "v1" | "openai"
            | "openai/v1"
            | "anthropic"
            | "anthropic/v1"
            | "google"
            | "google/v1beta"
            | "google/v1"
    )
}

/// HTTPS everywhere; plain HTTP only for loopback custom providers. Rejects
/// embedded credentials (`https://user:pass@host`), fragments and empty hosts
/// so a configured base URL can never smuggle credentials or target anchors.
#[must_use]
pub fn is_secure_base_url(base_url: &str) -> bool {
    if base_url.chars().any(char::is_control) {
        return false;
    }
    let Ok(url) = reqwest::Url::parse(base_url) else {
        return false;
    };
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return false;
    }
    let Some(host) = url.host_str().filter(|host| !host.is_empty()) else {
        return false;
    };
    match url.scheme() {
        "https" | "wss" => true,
        "http" | "ws" => {
            let host = host
                .strip_prefix('[')
                .and_then(|host| host.strip_suffix(']'))
                .unwrap_or(host);
            host.eq_ignore_ascii_case("localhost")
                || host
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|address| address.is_loopback())
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_match_the_designed_protocols_and_urls() {
        let providers = Provider::builtins();
        let find = |id: &str| {
            providers
                .iter()
                .find(|provider| provider.id.as_str() == id)
                .expect("builtin provider")
        };
        assert_eq!(find("nvidia").protocol, Protocol::OpenaiChat);
        assert_eq!(
            find("nvidia").chat_completions_url(),
            "https://integrate.api.nvidia.com/v1/chat/completions"
        );
        assert_eq!(find("openrouter").base_url, "https://openrouter.ai/api/v1");
        assert_eq!(find("openai").protocol, Protocol::OpenaiResponses);
        assert_eq!(
            find("openai").responses_url(),
            "https://api.openai.com/v1/responses"
        );
        assert_eq!(find("anthropic").protocol, Protocol::AnthropicMessages);
        assert_eq!(
            find("anthropic").messages_url(),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(find("anthropic").auth, AuthKind::XApiKey);
        assert_eq!(find("gemini").protocol, Protocol::GeminiGenerateContent);
        assert_eq!(
            find("gemini").supported_protocols(),
            vec![
                Protocol::GeminiGenerateContent,
                Protocol::OpenaiChat,
                Protocol::GeminiLive,
                Protocol::GeminiDecisions,
            ]
        );
        assert_eq!(find("gemini").auth, AuthKind::XGoogApiKey);
        assert_eq!(
            find("gemini").auth_for(Protocol::GeminiGenerateContent),
            AuthKind::XGoogApiKey
        );
        assert_eq!(
            find("gemini").auth_for(Protocol::GeminiLive),
            AuthKind::XGoogApiKey
        );
        assert_eq!(
            find("gemini").auth_for(Protocol::GeminiDecisions),
            AuthKind::XGoogApiKey
        );
        assert_eq!(
            find("gemini").auth_for(Protocol::OpenaiChat),
            AuthKind::Bearer
        );
        assert_eq!(
            find("gemini").gemini_stream_url("gemini-2.5-flash"),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse"
        );
        assert_eq!(
            find("gemini").gemini_live_ws_url(),
            "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent"
        );
        assert_eq!(
            find("gemini").gemini_decisions_url(),
            "https://generativelanguage.googleapis.com/v1beta/decisions"
        );
        assert_eq!(
            find("gemini").chat_completions_url(),
            "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"
        );
        assert_eq!(
            find("gemini").models_url_for(Protocol::GeminiGenerateContent),
            "https://generativelanguage.googleapis.com/v1beta/models"
        );
        assert_eq!(
            find("gemini").models_url_for(Protocol::OpenaiChat),
            "https://generativelanguage.googleapis.com/v1beta/openai/models"
        );
        assert_eq!(find("ollama").protocol, Protocol::Ollama);
        assert_eq!(find("ollama").base_url, "http://127.0.0.1:11434");
        assert_eq!(find("ollama").auth, AuthKind::None);
        assert_eq!(
            find("openai").supported_protocols(),
            vec![Protocol::OpenaiResponses, Protocol::OpenaiChat]
        );
        let go = find("opencode-go");
        assert!(go.is_opencode());
        assert_eq!(
            go.supported_protocols(),
            vec![
                Protocol::OpenaiChat,
                Protocol::OpenaiResponses,
                Protocol::AnthropicMessages,
                Protocol::GeminiGenerateContent,
            ]
        );
        assert_eq!(
            go.chat_completions_url(),
            "https://opencode.ai/inference/go/openai/v1/chat/completions"
        );
        assert_eq!(
            go.responses_url(),
            "https://opencode.ai/inference/go/openai/v1/responses"
        );
        assert_eq!(
            go.messages_url(),
            "https://opencode.ai/inference/go/anthropic/v1/messages"
        );
        assert_eq!(
            go.gemini_stream_url("gemini-4-argon"),
            "https://opencode.ai/inference/go/google/v1beta/models/gemini-4-argon:streamGenerateContent?alt=sse"
        );
        assert_eq!(
            go.models_url_for(Protocol::OpenaiChat),
            "https://opencode.ai/inference/go/v1/models"
        );
        assert_eq!(
            go.models_url_for(Protocol::OpenaiResponses),
            "https://opencode.ai/inference/go/openai/v1/models"
        );
        assert_eq!(go.auth_for(Protocol::OpenaiChat), AuthKind::Bearer);
        assert_eq!(go.auth_for(Protocol::OpenaiResponses), AuthKind::Bearer);
        assert_eq!(go.auth_for(Protocol::AnthropicMessages), AuthKind::XApiKey);
        assert_eq!(
            go.auth_for(Protocol::GeminiGenerateContent),
            AuthKind::XGoogApiKey
        );

        let zen = find("opencode-zen");
        assert!(zen.is_opencode());
        assert_eq!(
            zen.chat_completions_url(),
            "https://opencode.ai/zen/v1/chat/completions"
        );
        assert_eq!(zen.responses_url(), "https://opencode.ai/zen/v1/responses");
        assert_eq!(zen.messages_url(), "https://opencode.ai/zen/v1/messages");
        assert_eq!(
            zen.gemini_stream_url("gemini-4-argon"),
            "https://opencode.ai/zen/v1/models/gemini-4-argon:streamGenerateContent?alt=sse"
        );
        assert_eq!(
            zen.models_url_for(Protocol::OpenaiChat),
            "https://opencode.ai/zen/v1/models"
        );
        assert!(providers.iter().all(|provider| provider.include_usage));
    }

    #[test]
    fn custom_opencode_subpaths_normalize_to_all_protocol_endpoints() {
        let custom_go = Provider {
            id: ProviderId::from("my-ocgo"),
            name: "My OpenCode Go".into(),
            protocol: Protocol::OpenaiChat,
            protocols: vec![
                Protocol::OpenaiChat,
                Protocol::OpenaiResponses,
                Protocol::AnthropicMessages,
                Protocol::GeminiGenerateContent,
            ],
            base_url: "https://opencode.ai/inference/go/openai/v1".into(),
            auth: AuthKind::Bearer,
            include_usage: true,
            reasoning_replay: None,
        };
        assert_eq!(
            custom_go.chat_completions_url(),
            "https://opencode.ai/inference/go/openai/v1/chat/completions"
        );
        assert_eq!(
            custom_go.responses_url(),
            "https://opencode.ai/inference/go/openai/v1/responses"
        );
        assert_eq!(
            custom_go.messages_url(),
            "https://opencode.ai/inference/go/anthropic/v1/messages"
        );
        assert_eq!(
            custom_go.gemini_stream_url("gemini-4-argon"),
            "https://opencode.ai/inference/go/google/v1beta/models/gemini-4-argon:streamGenerateContent?alt=sse"
        );

        let custom_inference = Provider {
            base_url: "https://opencode.ai/inference".into(),
            ..custom_go.clone()
        };
        assert_eq!(
            custom_inference.chat_completions_url(),
            "https://opencode.ai/inference/openai/v1/chat/completions"
        );
        assert_eq!(
            custom_inference.messages_url(),
            "https://opencode.ai/inference/anthropic/v1/messages"
        );
        assert_eq!(
            custom_inference.gemini_stream_url("gemini-4-argon"),
            "https://opencode.ai/inference/google/v1beta/models/gemini-4-argon:streamGenerateContent?alt=sse"
        );

        let custom_zen = Provider {
            base_url: "https://opencode.ai/zen".into(),
            ..custom_go
        };
        assert_eq!(
            custom_zen.chat_completions_url(),
            "https://opencode.ai/zen/v1/chat/completions"
        );
        assert_eq!(
            custom_zen.messages_url(),
            "https://opencode.ai/zen/v1/messages"
        );
        assert_eq!(
            custom_zen.gemini_stream_url("gemini-4-argon"),
            "https://opencode.ai/zen/v1/models/gemini-4-argon:streamGenerateContent?alt=sse"
        );
    }

    #[test]
    fn custom_google_subpaths_normalize_native_and_openai_compat_endpoints() {
        let custom_openai_url = Provider {
            id: ProviderId::from("my-google"),
            name: "Google OpenAI URL".into(),
            protocol: Protocol::OpenaiChat,
            protocols: vec![Protocol::OpenaiChat, Protocol::GeminiGenerateContent],
            base_url: "https://generativelanguage.googleapis.com/v1beta/openai/".into(),
            auth: AuthKind::Bearer,
            include_usage: true,
            reasoning_replay: None,
        };
        assert!(custom_openai_url.is_google());
        assert_eq!(
            custom_openai_url.chat_completions_url(),
            "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"
        );
        assert_eq!(
            custom_openai_url.gemini_stream_url("gemini-2.5-flash"),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse"
        );
        assert_eq!(
            custom_openai_url.models_url_for(Protocol::OpenaiChat),
            "https://generativelanguage.googleapis.com/v1beta/openai/models"
        );
        assert_eq!(
            custom_openai_url.models_url_for(Protocol::GeminiGenerateContent),
            "https://generativelanguage.googleapis.com/v1beta/models"
        );
        assert_eq!(
            custom_openai_url.auth_for(Protocol::OpenaiChat),
            AuthKind::Bearer
        );
        assert_eq!(
            custom_openai_url.auth_for(Protocol::GeminiGenerateContent),
            AuthKind::XGoogApiKey
        );

        let v1_google = Provider {
            base_url: "https://generativelanguage.googleapis.com/v1".into(),
            ..custom_openai_url
        };
        assert_eq!(
            v1_google.chat_completions_url(),
            "https://generativelanguage.googleapis.com/v1/openai/chat/completions"
        );
        assert_eq!(
            v1_google.gemini_stream_url("gemini-2.5-pro"),
            "https://generativelanguage.googleapis.com/v1/models/gemini-2.5-pro:streamGenerateContent?alt=sse"
        );
        assert_eq!(
            v1_google.gemini_live_ws_url(),
            "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1.GenerativeService.BidiGenerateContent"
        );
        assert_eq!(
            v1_google.gemini_decisions_url(),
            "https://generativelanguage.googleapis.com/v1/decisions"
        );
    }

    #[test]
    fn only_loopback_plain_http_is_allowed() {
        assert!(is_secure_base_url("https://api.example.com/v1"));
        assert!(is_secure_base_url("http://127.0.0.1:8080/v1"));
        assert!(is_secure_base_url("http://localhost:8080"));
        assert!(is_secure_base_url("http://[::1]:8080"));
        assert!(!is_secure_base_url("http://api.example.com/v1"));
        assert!(!is_secure_base_url("ftp://127.0.0.1/v1"));
        assert!(!is_secure_base_url("not a url"));
    }

    #[test]
    fn rejects_userinfo_fragments_odd_schemes_and_missing_hosts() {
        for bad in [
            "https://user:pass@api.example.com/v1",
            "https://user@api.example.com/v1",
            "https://api.example.com/v1#fragment",
            "https://",
            "ftp://api.example.com/v1",
            "file:///etc/passwd",
            "data:text/plain,hello",
            "javascript:alert(1)",
            "http://user:pass@127.0.0.1:8080/v1",
        ] {
            assert!(!is_secure_base_url(bad), "should reject {bad}");
        }
    }

    #[test]
    fn accepts_wss_and_loopback_ws_and_rejects_remote_ws() {
        assert!(is_secure_base_url("wss://api.example.com/ws"));
        assert!(is_secure_base_url("ws://127.0.0.1:8080/ws"));
        assert!(is_secure_base_url("ws://localhost:9000/ws"));
        assert!(is_secure_base_url("ws://[::1]:9000/ws"));
        assert!(!is_secure_base_url("ws://api.example.com/ws"));
    }

    #[test]
    fn rejects_empty_whitespace_and_control_char_urls() {
        for bad in [
            "",
            "   ",
            "https://api.example.com/\nfoo",
            "http://10.0.0.1/v1",
        ] {
            assert!(!is_secure_base_url(bad), "should reject {bad:?}");
        }
    }

    #[test]
    fn builtins_have_unique_ids_and_secure_base_urls() {
        let builtins = Provider::builtins();
        assert!(!builtins.is_empty());
        let mut seen = std::collections::HashSet::new();
        for provider in &builtins {
            assert!(
                seen.insert(provider.id.as_str().to_string()),
                "duplicate builtin id: {}",
                provider.id.as_str()
            );
            assert!(
                is_secure_base_url(&provider.base_url),
                "insecure builtin url for {}: {}",
                provider.id.as_str(),
                provider.base_url
            );
        }
    }

    #[test]
    fn supported_protocols_falls_back_to_primary_when_list_is_empty() {
        let provider = Provider {
            id: ProviderId::from("p"),
            name: "P".into(),
            protocol: Protocol::AnthropicMessages,
            protocols: Vec::new(),
            base_url: "https://api.example.com/v1".into(),
            auth: AuthKind::XApiKey,
            include_usage: true,
            reasoning_replay: None,
        };
        assert_eq!(
            provider.supported_protocols(),
            vec![Protocol::AnthropicMessages]
        );
    }

    #[test]
    fn chat_responses_and_messages_urls_strip_trailing_slashes() {
        let provider = Provider {
            id: ProviderId::from("p"),
            name: "P".into(),
            protocol: Protocol::OpenaiChat,
            protocols: vec![
                Protocol::OpenaiChat,
                Protocol::OpenaiResponses,
                Protocol::AnthropicMessages,
            ],
            base_url: "https://api.example.com/v1///".into(),
            auth: AuthKind::Bearer,
            include_usage: true,
            reasoning_replay: None,
        };
        assert_eq!(
            provider.chat_completions_url(),
            "https://api.example.com/v1/chat/completions"
        );
        assert_eq!(
            provider.responses_url(),
            "https://api.example.com/v1/responses"
        );
        assert_eq!(
            provider.messages_url(),
            "https://api.example.com/v1/messages"
        );
    }

    #[test]
    fn auth_for_respects_protocol_specific_headers_for_non_google() {
        let provider = Provider {
            id: ProviderId::from("custom"),
            name: "Custom".into(),
            protocol: Protocol::OpenaiChat,
            protocols: vec![Protocol::OpenaiChat, Protocol::AnthropicMessages],
            base_url: "https://api.example.com/v1".into(),
            auth: AuthKind::Bearer,
            include_usage: true,
            reasoning_replay: None,
        };
        assert_eq!(provider.auth_for(Protocol::OpenaiChat), AuthKind::Bearer);
        let no_auth = Provider {
            auth: AuthKind::None,
            ..provider
        };
        assert_eq!(no_auth.auth_for(Protocol::OpenaiChat), AuthKind::None);
    }
}
