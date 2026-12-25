//! [`ModelService`]: what the rest of the app asks of the gateway.

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use windagent_gateway_api::{
    AuthKind, AutoResolution, AutoResolveInput, BoxFuture, DecisionBackendRef, DecisionClient,
    GatewayError, LiveError, LiveSocket, ModelRequest, ModelService, ModelStream, Protocol,
};
use windagent_types::{ModelRef, ProviderId};
use zeroize::Zeroizing;

use crate::Gateway;
use crate::decision::HttpDecisionClient;
use crate::live;
use crate::providers::{Provider, is_secure_base_url};

const TRANSCRIBE_TIMEOUT: Duration = Duration::from_secs(30);
const TRANSCRIBE_PROMPT: &str = "Transcribe the speech in this audio clip verbatim in its \
    original language. Output only the transcript text, without quotes or commentary.";

impl ModelService for Gateway {
    fn has_key(&self, provider: &ProviderId) -> bool {
        self.credentials().exists(provider)
    }

    fn max_output_tokens(&self, model: &ModelRef) -> Option<u64> {
        let entry = self.list().into_iter().find(|entry| {
            entry.provider_id == model.provider_id && entry.model_id == model.model_id
        });
        entry?.max_output_tokens
    }

    fn call(&self, request: ModelRequest, cancel: CancellationToken) -> ModelStream {
        self.stream(request, cancel).boxed()
    }

    fn choose(
        &self,
        input: AutoResolveInput,
    ) -> BoxFuture<'_, Result<AutoResolution, GatewayError>> {
        Box::pin(self.resolve_auto(input))
    }

    fn decider(&self, spec: &str) -> Result<Arc<dyn DecisionClient>, String> {
        let (backend, model) = spec
            .split_once(':')
            .ok_or_else(|| format!("decision model '{spec}' không đúng định dạng backend:model"))?;
        let backend = backend.trim().to_ascii_lowercase();
        let model = model.trim();
        if model.is_empty() {
            return Err("decision model thiếu tên model".to_string());
        }
        let keyed = |provider: &str, name: &str| {
            if self.has_key(&ProviderId::from(provider)) {
                Ok(self.credentials())
            } else {
                Err(format!("chưa có {name} API key cho decision model"))
            }
        };
        let client = match backend.as_str() {
            "gemini" => HttpDecisionClient::gemini(model, keyed("gemini", "Gemini")?),
            "openrouter" => {
                HttpDecisionClient::openrouter(model, keyed("openrouter", "OpenRouter")?)
            }
            "ollama" => {
                let base = self.provider_or_builtin("ollama").map(|it| it.base_url);
                HttpDecisionClient::ollama(model, base.as_deref())
            }
            other => return Err(format!("decision backend không hỗ trợ '{other}'")),
        };
        match client {
            Ok(client) => Ok(Arc::new(client)),
            Err(error) => Err(format!("không tạo được decision client {backend}: {error}")),
        }
    }

    fn browser_decider<'a>(
        &'a self,
        configured: Option<&'a DecisionBackendRef>,
    ) -> BoxFuture<'a, Result<Arc<dyn DecisionClient>, String>> {
        Box::pin(self.resolve_browser_decision(configured))
    }

    fn open_live(&self, setup: Value) -> BoxFuture<'_, Result<LiveSocket, LiveError>> {
        Box::pin(async move {
            #[cfg(debug_assertions)]
            let base = std::env::var("WINDAGENT_TEST_GEMINI_BASE_URL").ok();
            #[cfg(not(debug_assertions))]
            let base: Option<String> = None;
            self.open_live_at(setup, base.as_deref().map(str::trim))
                .await
        })
    }

    fn transcribe(&self, model: String, wav: Vec<u8>) -> BoxFuture<'_, Result<String, String>> {
        Box::pin(async move {
            #[cfg(debug_assertions)]
            let base = std::env::var("WINDAGENT_TEST_GEMINI_BASE_URL").ok();
            #[cfg(not(debug_assertions))]
            let base: Option<String> = None;
            self.transcribe_at(model, wav, base.as_deref().map(str::trim))
                .await
        })
    }
}

impl Gateway {
    pub(crate) async fn open_live_at(
        &self,
        setup: Value,
        base: Option<&str>,
    ) -> Result<LiveSocket, LiveError> {
        let provider = self.gemini(base).ok_or(LiveError::InsecureUrl)?;
        if !is_secure_base_url(&provider.base_url) {
            return Err(LiveError::InsecureUrl);
        }
        let key = if provider.auth_for(Protocol::GeminiLive) == AuthKind::None {
            Zeroizing::new(String::new())
        } else {
            self.gemini_key().map_err(LiveError::Key)?
        };
        live::open(&provider, key, setup).await
    }

    pub(crate) async fn transcribe_at(
        &self,
        model: String,
        wav: Vec<u8>,
        base: Option<&str>,
    ) -> Result<String, String> {
        let provider = self
            .gemini(base)
            .ok_or_else(|| "không có nhà cung cấp Gemini".to_string())?;
        transcribe(&provider, &self.gemini_key()?, &model, &wav).await
    }

    fn provider_or_builtin(&self, id: &str) -> Option<Provider> {
        self.providers()
            .into_iter()
            .chain(Provider::builtins())
            .find(|provider| provider.id.as_str() == id)
    }

    fn gemini(&self, base: Option<&str>) -> Option<Provider> {
        let provider = self.provider_or_builtin("gemini")?;
        if let Some(base) = base.filter(|base| is_secure_base_url(base)) {
            return Some(Provider {
                base_url: base.to_owned(),
                auth: AuthKind::None,
                ..provider
            });
        }
        Some(provider)
    }

    fn gemini_key(&self) -> Result<Zeroizing<String>, String> {
        let key = self
            .credentials()
            .read(&ProviderId::from("gemini"))
            .map_err(|_| "Không đọc được API key Gemini từ kho bảo mật.".to_string())?
            .ok_or_else(|| "Chưa cấu hình API key cho nhà cung cấp Gemini.".to_string())?;
        if key.trim().is_empty() {
            return Err("Gemini API key đang trống.".to_string());
        }
        Ok(key)
    }
}

async fn transcribe(
    provider: &Provider,
    key: &str,
    model: &str,
    wav: &[u8],
) -> Result<String, String> {
    let (origin, version) = provider.google_genai_root().unwrap_or_else(|| {
        let base = provider.base_url.trim_end_matches('/').to_string();
        (base, "v1beta")
    });
    let model = model.strip_prefix("models/").unwrap_or(model);
    let url = format!("{origin}/{version}/models/{model}:generateContent");
    let body = json!({
        "contents": [{
            "role": "user",
            "parts": [
                { "text": TRANSCRIBE_PROMPT },
                { "inline_data": {
                    "mime_type": "audio/wav",
                    "data": windagent_text::encode_base64(wav),
                } }
            ]
        }],
        "generationConfig": { "temperature": 0 }
    });
    let request = provider
        .http_client()
        .map_err(|error| format!("Không tạo được HTTP client: {error}"))?
        .post(&url)
        .timeout(TRANSCRIBE_TIMEOUT)
        .json(&body);
    let response = provider
        .apply_auth_headers(request, Protocol::GeminiGenerateContent, key)
        .send()
        .await
        .map_err(|error| format!("lỗi mạng: {}", error.without_url()))?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
        let (clean, _) = windagent_redaction::redact_secrets(text.trim());
        let short = windagent_text::clip_chars(&clean, 240);
        return Err(format!("HTTP {}: {short}", status.as_u16()));
    }
    let value: Value = serde_json::from_str(&text)
        .map_err(|error| format!("phản hồi không phải JSON: {error}"))?;
    let words: Vec<&str> = value["candidates"][0]["content"]["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|part| part["text"].as_str())
        .collect();
    let words = words.join(" ").trim().to_string();
    if words.is_empty() {
        return Err("phản hồi không có văn bản.".to_string());
    }
    Ok(words)
}
