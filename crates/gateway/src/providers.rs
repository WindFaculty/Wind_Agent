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
    pub base_url: String,
    pub auth: AuthKind,
    /// Send `stream_options.include_usage` on Chat Completions.
    pub include_usage: bool,
}

impl Provider {
    fn builtin(id: &str, name: &str, protocol: Protocol, base_url: &str, auth: AuthKind) -> Self {
        Self {
            id: ProviderId::from(id),
            name: name.to_string(),
            protocol,
            base_url: base_url.to_string(),
            auth,
            include_usage: true,
        }
    }

    #[must_use]
    pub fn builtins() -> Vec<Self> {
        vec![
            Self::builtin(
                "nvidia",
                "NVIDIA",
                Protocol::OpenaiChat,
                "https://integrate.api.nvidia.com/v1",
                AuthKind::Bearer,
            ),
            Self::builtin(
                "openrouter",
                "OpenRouter",
                Protocol::OpenaiChat,
                "https://openrouter.ai/api/v1",
                AuthKind::Bearer,
            ),
            Self::builtin(
                "openai",
                "OpenAI",
                Protocol::OpenaiResponses,
                "https://api.openai.com/v1",
                AuthKind::Bearer,
            ),
            Self::builtin(
                "anthropic",
                "Anthropic",
                Protocol::AnthropicMessages,
                "https://api.anthropic.com",
                AuthKind::XApiKey,
            ),
            // Local runtime; models arrive through discovery in a later phase.
            Self::builtin(
                "ollama",
                "Ollama",
                Protocol::Ollama,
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
        format!("{}/v1/messages", self.base_url.trim_end_matches('/'))
    }

    #[must_use]
    pub fn models_url(&self) -> String {
        let base = self.base_url.trim_end_matches('/');
        match self.protocol {
            Protocol::OpenaiChat | Protocol::OpenaiResponses => format!("{base}/models"),
            Protocol::AnthropicMessages => format!("{base}/v1/models"),
            Protocol::Ollama => format!("{base}/api/tags"),
        }
    }

    /// Minimal authenticated endpoint used by `providers/test`.
    #[must_use]
    pub fn probe_url(&self) -> String {
        match self.protocol {
            Protocol::Ollama => format!("{}/api/version", self.base_url.trim_end_matches('/')),
            Protocol::OpenaiChat | Protocol::OpenaiResponses | Protocol::AnthropicMessages => {
                self.models_url()
            }
        }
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
        assert_eq!(find("ollama").protocol, Protocol::Ollama);
        assert_eq!(find("ollama").base_url, "http://127.0.0.1:11434");
        assert_eq!(find("ollama").auth, AuthKind::None);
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
