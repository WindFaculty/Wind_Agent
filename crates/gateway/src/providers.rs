//! Built-in and custom model providers (DES-G3-053) and their HTTP clients.

use std::time::Duration;

use reqwest::redirect::Policy;
use windagent_protocol::v3::{AuthKind, Protocol, ProviderId};

use crate::error::GatewayError;

/// Default idle timeout between stream chunks, including the first byte.
pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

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
                &[],
                "https://generativelanguage.googleapis.com",
                AuthKind::XGoogApiKey,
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

    /// One pooled client per provider. Redirects are disabled so a request can
    /// only ever reach the configured base URL.
    pub fn http_client(&self) -> Result<reqwest::Client, GatewayError> {
        if !is_secure_base_url(&self.base_url) {
            return Err(GatewayError::Network(format!(
                "provider {} has an insecure base URL",
                self.id
            )));
        }
        reqwest::Client::builder()
            .redirect(Policy::none())
            .build()
            .map_err(|error| GatewayError::Network(error.to_string()))
    }

    #[must_use]
    pub fn chat_completions_url(&self) -> String {
        format!("{}/chat/completions", self.base_url.trim_end_matches('/'))
    }

    #[must_use]
    pub fn responses_url(&self) -> String {
        format!("{}/responses", self.base_url.trim_end_matches('/'))
    }

    #[must_use]
    pub fn messages_url(&self) -> String {
        let base = self.base_url.trim_end_matches('/');
        if base.ends_with("/v1") {
            format!("{base}/messages")
        } else {
            format!("{base}/v1/messages")
        }
    }

    #[must_use]
    pub fn gemini_stream_url(&self, model_id: &str) -> String {
        let base = self.base_url.trim_end_matches('/');
        let model = model_id
            .trim()
            .strip_prefix("models/")
            .unwrap_or(model_id.trim());
        if base.ends_with("/v1beta") || base.ends_with("/v1") {
            format!("{base}/models/{model}:streamGenerateContent?alt=sse")
        } else {
            format!("{base}/v1beta/models/{model}:streamGenerateContent?alt=sse")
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
            Protocol::GeminiGenerateContent => {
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
            Protocol::GeminiGenerateContent => {
                format!(
                    "{}?pageSize=1",
                    self.models_url_for(Protocol::GeminiGenerateContent)
                )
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

/// HTTPS everywhere; plain HTTP only for loopback custom providers.
#[must_use]
pub fn is_secure_base_url(base_url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(base_url) else {
        return false;
    };
    match url.scheme() {
        "https" => true,
        "http" => url.host_str().is_some_and(|host| {
            let host = host
                .strip_prefix('[')
                .and_then(|host| host.strip_suffix(']'))
                .unwrap_or(host);
            host.eq_ignore_ascii_case("localhost")
                || host
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|address| address.is_loopback())
        }),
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
        assert_eq!(find("gemini").auth, AuthKind::XGoogApiKey);
        assert_eq!(
            find("gemini").gemini_stream_url("gemini-2.5-flash"),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse"
        );
        assert_eq!(find("ollama").protocol, Protocol::Ollama);
        assert_eq!(find("ollama").base_url, "http://127.0.0.1:11434");
        assert_eq!(find("ollama").auth, AuthKind::None);
        assert_eq!(
            find("openai").supported_protocols(),
            vec![Protocol::OpenaiResponses, Protocol::OpenaiChat]
        );
        assert!(providers.iter().all(|provider| provider.include_usage));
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
}
