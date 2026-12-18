//! Model catalogue: the embedded static list merged with
//! `catalog/models.user.json`, provider resolution and provider refresh.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use windagent_protocol::v3::{
    AuthKind, ModelHealth, ModelId, ModelPrice, ModelRef, Protocol, ProviderId,
};

use crate::budget::{format_usd, parse_usd_micros, usd_per_token_to_micros_per_mtok};
use crate::credentials::CredentialSource;
use crate::error::GatewayError;
use crate::providers::Provider;

/// Context window assumed for threshold calculations until the user sets one.
/// "128K" in DES-G3-031 (TC-M1-008 uses 128,000).
pub const DEFAULT_CONTEXT_WINDOW: u64 = 128_000;

const STATIC_CATALOG: &str = include_str!("models.json");
const MAX_MODEL_LIST_BYTES: usize = 8 * 1024 * 1024;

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
    /// Per-model price override; absent means "use the bundled price table".
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_price::deserialize"
    )]
    pub price: Option<ModelPrice>,
}

mod optional_price {
    use serde::{Deserialize, Deserializer};
    use windagent_protocol::v3::ModelPrice;

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<ModelPrice>, D::Error> {
        Option::<ModelPrice>::deserialize(deserializer)
    }
}

impl CatalogModel {
    #[must_use]
    pub fn context_window_or_default(&self) -> u64 {
        self.context_window.unwrap_or(DEFAULT_CONTEXT_WINDOW)
    }
}

/// A catalogue row as the UI sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelCatalogEntry {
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
}

#[derive(Debug, Clone)]
pub struct ResolvedModel {
    pub provider: Provider,
    pub model: CatalogModel,
}

#[derive(Debug)]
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct UserProvider {
    id: ProviderId,
    name: String,
    protocol: Protocol,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    protocols: Vec<Protocol>,
    base_url: String,
    auth: AuthKind,
    #[serde(default = "default_true")]
    include_usage: bool,
}

impl UserProvider {
    fn into_provider(self) -> Provider {
        let protocols = Provider::normalize_protocols(self.protocol, &self.protocols);
        Provider {
            id: self.id,
            name: self.name,
            protocol: self.protocol,
            protocols,
            base_url: self.base_url,
            auth: self.auth,
            include_usage: self.include_usage,
        }
    }
}

impl From<&Provider> for UserProvider {
    fn from(provider: &Provider) -> Self {
        let protocols = provider.supported_protocols();
        Self {
            id: provider.id.clone(),
            name: provider.name.clone(),
            protocol: provider.protocol,
            protocols: if protocols.len() > 1 {
                protocols
            } else {
                Vec::new()
            },
            base_url: provider.base_url.clone(),
            auth: provider.auth,
            include_usage: provider.include_usage,
        }
    }
}

fn default_true() -> bool {
    true
}

mod optional_u64 {
    use serde::{Deserialize, Deserializer};

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<u64>, D::Error> {
        Option::<u64>::deserialize(deserializer)
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct UserCatalog {
    #[serde(default)]
    providers: Vec<UserProvider>,
    #[serde(default)]
    models: Vec<CatalogModel>,
}

pub struct ModelCatalog {
    providers: BTreeMap<ProviderId, Provider>,
    models: BTreeMap<(ProviderId, ModelId), CatalogModel>,
    user_models: BTreeMap<(ProviderId, ModelId), CatalogModel>,
    custom_providers: BTreeMap<ProviderId, Provider>,
    user_path: PathBuf,
}

impl ModelCatalog {
    /// Loads the static list merged with the user file. A missing user file is
    /// normal; a malformed one is reported instead of being silently erased.
    pub fn load(user_path: impl Into<PathBuf>) -> Result<Self, CatalogError> {
        let user_path = user_path.into();
        let static_catalog: UserCatalog = serde_json::from_str(STATIC_CATALOG)
            .map_err(|error| CatalogError::Invalid(error.to_string()))?;
        let user = match std::fs::read_to_string(&user_path) {
            Ok(raw) => serde_json::from_str::<UserCatalog>(&raw)
                .map_err(|error| CatalogError::Invalid(error.to_string()))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => UserCatalog::default(),
            Err(error) => return Err(CatalogError::Io(error.to_string())),
        };

        let mut providers = BTreeMap::new();
        for provider in Provider::builtins() {
            providers.insert(provider.id.clone(), provider);
        }
        let mut custom_providers = BTreeMap::new();
        for provider in user.providers {
            let provider = provider.into_provider();
            if providers.contains_key(&provider.id) {
                // Built-in providers are fixed.
                continue;
            }
            custom_providers.insert(provider.id.clone(), provider.clone());
            providers.insert(provider.id.clone(), provider);
        }

        let mut models = BTreeMap::new();
        for model in static_catalog.models {
            if providers.contains_key(&model.provider_id) {
                models.insert((model.provider_id.clone(), model.model_id.clone()), model);
            }
        }
        let mut user_models = BTreeMap::new();
        for model in user.models {
            if !providers.contains_key(&model.provider_id) {
                continue;
            }
            let key = (model.provider_id.clone(), model.model_id.clone());
            models.insert(key.clone(), model.clone());
            user_models.insert(key, model);
        }

        Ok(Self {
            providers,
            models,
            user_models,
            custom_providers,
            user_path,
        })
    }

    #[must_use]
    pub fn providers(&self) -> Vec<Provider> {
        self.providers.values().cloned().collect()
    }

    #[must_use]
    pub fn provider(&self, provider_id: &ProviderId) -> Option<&Provider> {
        self.providers.get(provider_id)
    }

    #[must_use]
    pub(crate) fn has_user_context_override(&self, reference: &ModelRef) -> bool {
        self.user_models
            .get(&(reference.provider_id.clone(), reference.model_id.clone()))
            .is_some_and(|model| model.context_window.is_some())
    }

    pub fn resolve(&self, reference: &ModelRef) -> Result<ResolvedModel, GatewayError> {
        let provider =
            self.providers
                .get(&reference.provider_id)
                .ok_or_else(|| GatewayError::Client {
                    status: 404,
                    body: format!("unknown provider {}", reference.provider_id),
                })?;
        let model = self
            .models
            .get(&(reference.provider_id.clone(), reference.model_id.clone()))
            .ok_or_else(|| GatewayError::Client {
                status: 404,
                body: format!(
                    "unknown model {} for provider {}",
                    reference.model_id, reference.provider_id
                ),
            })?;
        Ok(ResolvedModel {
            provider: provider.clone(),
            model: model.clone(),
        })
    }

    #[must_use]
    pub fn list(&self, credentials: &dyn CredentialSource) -> Vec<ModelCatalogEntry> {
        self.models
            .iter()
            .filter_map(|((provider_id, model_id), model)| {
                let provider = self.providers.get(provider_id)?;
                let has_zero_price = model.price.as_ref().is_some_and(|price| {
                    parse_usd_micros(&price.input_usd_per_mtok) == Some(0)
                        && parse_usd_micros(&price.output_usd_per_mtok) == Some(0)
                });
                let free = provider.protocol == Protocol::Ollama
                    || provider_id.as_str() == "nvidia"
                    || model.model_id.as_str().ends_with(":free")
                    || has_zero_price
                    || (model.price.is_none()
                        && is_free_model_hint(model.model_id.as_str(), &model.display_name));
                Some(ModelCatalogEntry {
                    provider_id: provider_id.clone(),
                    model_id: model_id.clone(),
                    display_name: model.display_name.clone(),
                    protocol: provider.protocol,
                    context_window: model.context_window,
                    max_output_tokens: model.max_output_tokens,
                    supports_tools: model.supports_tools,
                    supports_reasoning: model.supports_reasoning,
                    has_key: provider.auth == AuthKind::None || credentials.exists(provider_id),
                    free,
                    local: provider.protocol == Protocol::Ollama,
                    price: model.price.clone(),
                    health: None,
                    vram_mib: None,
                })
            })
            .collect()
    }

    /// Inserts or updates a custom provider and persists the user file.
    pub fn upsert_provider(&mut self, mut provider: Provider) -> Result<(), CatalogError> {
        if Provider::builtins()
            .iter()
            .any(|builtin| builtin.id == provider.id)
        {
            return Err(CatalogError::Invalid(format!(
                "provider {} is built in and cannot be replaced",
                provider.id
            )));
        }
        provider.protocols = Provider::normalize_protocols(provider.protocol, &provider.protocols);
        self.custom_providers
            .insert(provider.id.clone(), provider.clone());
        self.providers.insert(provider.id.clone(), provider);
        self.save()
    }

    /// Removes a custom provider together with its models and persists.
    pub fn remove_provider(&mut self, provider_id: &ProviderId) -> Result<(), CatalogError> {
        if self.custom_providers.remove(provider_id).is_none() {
            return Err(CatalogError::Invalid(format!(
                "unknown custom provider {provider_id}"
            )));
        }
        self.providers.remove(provider_id);
        self.models.retain(|(id, _), _| id != provider_id);
        self.user_models.retain(|(id, _), _| id != provider_id);
        self.save()
    }

    /// Refreshes one provider's model ids and readable context sizes. Only the
    /// user and UI trigger this; the gateway never refreshes at startup.
    pub(crate) fn merge_remote(
        &mut self,
        provider_id: &ProviderId,
        remote: &[RemoteModel],
    ) -> usize {
        let mut changed = 0usize;
        for model in remote {
            if !model.supports_generation() {
                continue;
            }
            let Some(raw_id) = model.effective_id() else {
                continue;
            };
            let model_id = ModelId::from(raw_id.as_str());
            let key = (provider_id.clone(), model_id.clone());
            let inferred_tools = model
                .explicit_supports_tools()
                .unwrap_or_else(|| !is_non_tool_model_id(model_id.as_str()));
            let explicit_tools = model.explicit_supports_tools();
            let explicit_reasoning = model.explicit_supports_reasoning();
            let mut entry = self
                .models
                .get(&key)
                .cloned()
                .unwrap_or_else(|| CatalogModel {
                    provider_id: provider_id.clone(),
                    model_id: model_id.clone(),
                    display_name: model.display_name().unwrap_or_else(|| raw_id.clone()),
                    context_window: None,
                    max_output_tokens: None,
                    supports_tools: inferred_tools,
                    supports_reasoning: explicit_reasoning.unwrap_or(false),
                    price: None,
                });
            if let Some(context) = model.context_window() {
                entry.context_window = Some(context);
            }
            if let Some(max_output) = model.max_output_tokens() {
                entry.max_output_tokens = Some(max_output);
            }
            if let Some(tools) = explicit_tools {
                entry.supports_tools = tools;
            } else if inferred_tools {
                entry.supports_tools = true;
            }
            if let Some(reasoning) = explicit_reasoning {
                entry.supports_reasoning = reasoning;
            }
            if let Some(price) = model.price() {
                entry.price = Some(price);
            }
            self.models.insert(key.clone(), entry.clone());
            self.user_models.insert(key, entry);
            changed += 1;
        }
        changed
    }

    pub(crate) fn save(&self) -> Result<(), CatalogError> {
        let catalog = UserCatalog {
            providers: self
                .custom_providers
                .values()
                .map(UserProvider::from)
                .collect(),
            models: self.user_models.values().cloned().collect(),
        };
        if let Some(parent) = self.user_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|error| CatalogError::Io(error.to_string()))?;
        }
        let encoded = serde_json::to_string_pretty(&catalog)
            .map_err(|error| CatalogError::Invalid(error.to_string()))?;
        std::fs::write(&self.user_path, encoded)
            .map_err(|error| CatalogError::Io(error.to_string()))
    }
}

#[derive(Debug, Deserialize)]
struct ModelsResponse {
    #[serde(default)]
    data: Vec<RemoteModel>,
    #[serde(default)]
    models: Vec<RemoteModel>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct RemoteModel {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default, alias = "displayName")]
    display_name: Option<String>,
    #[serde(default)]
    context_length: Option<u64>,
    #[serde(default)]
    context_window: Option<u64>,
    #[serde(default)]
    max_context_length: Option<u64>,
    #[serde(default, alias = "inputTokenLimit")]
    input_token_limit: Option<u64>,
    #[serde(default)]
    max_completion_tokens: Option<u64>,
    #[serde(default, alias = "outputTokenLimit")]
    max_output_tokens: Option<u64>,
    #[serde(default, alias = "supportedGenerationMethods")]
    supported_generation_methods: Option<Vec<String>>,
    #[serde(default)]
    top_provider: Option<TopProvider>,
    #[serde(default)]
    pricing: Option<serde_json::Value>,
    #[serde(default)]
    free: Option<bool>,
    #[serde(default)]
    is_free: Option<bool>,
    #[serde(default)]
    supports_tools: Option<bool>,
    #[serde(default)]
    supports_function_calling: Option<bool>,
    #[serde(default)]
    supports_reasoning: Option<bool>,
    #[serde(default)]
    reasoning: Option<bool>,
    #[serde(default)]
    supported_parameters: Option<serde_json::Value>,
    #[serde(default)]
    capabilities: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct TopProvider {
    #[serde(default)]
    context_length: Option<u64>,
    #[serde(default)]
    max_completion_tokens: Option<u64>,
}

/// Returns `true` when a model id or display name clearly denotes a free tier
/// (used only when no explicit non-zero price is known).
#[must_use]
pub(crate) fn is_free_model_hint(model_id: &str, display_name: &str) -> bool {
    fn has_free_suffix(raw: &str) -> bool {
        let lower = raw.trim().to_ascii_lowercase();
        lower == "free"
            || lower.ends_with(":free")
            || lower.ends_with("-free")
            || lower.ends_with("_free")
            || lower.ends_with("/free")
            || lower.ends_with(" free")
            || lower.ends_with("(free)")
            || lower.ends_with("[free]")
    }
    has_free_suffix(model_id) || has_free_suffix(display_name)
}

fn is_non_tool_model_id(model_id: &str) -> bool {
    let lower = model_id.trim().to_ascii_lowercase();
    const NON_TOOL_TOKENS: &[&str] = &[
        "embedding",
        "embed-",
        "-embed",
        "/embed",
        "rerank",
        "whisper",
        "moderation",
        "dall-e",
        "tts-",
        "bge-",
        "e5-",
    ];
    NON_TOOL_TOKENS.iter().any(|token| lower.contains(token))
}

fn value_as_string(value: Option<&serde_json::Value>) -> Option<String> {
    match value? {
        serde_json::Value::String(text) => Some(text.clone()),
        serde_json::Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn zero_model_price() -> ModelPrice {
    ModelPrice {
        input_usd_per_mtok: format_usd(0),
        output_usd_per_mtok: format_usd(0),
    }
}

impl RemoteModel {
    fn effective_id(&self) -> Option<String> {
        let direct = self.id.trim();
        if !direct.is_empty() {
            return Some(direct.to_string());
        }
        let name = self.name.as_deref()?.trim();
        if name.is_empty() {
            return None;
        }
        Some(name.strip_prefix("models/").unwrap_or(name).to_string())
    }

    fn supports_generation(&self) -> bool {
        match &self.supported_generation_methods {
            Some(methods) if !methods.is_empty() => methods
                .iter()
                .any(|method| method.eq_ignore_ascii_case("generateContent")),
            _ => true,
        }
    }

    fn display_name(&self) -> Option<String> {
        self.display_name
            .clone()
            .or_else(|| {
                if self.id.trim().is_empty() {
                    None
                } else {
                    self.name.clone()
                }
            })
            .filter(|name| !name.trim().is_empty())
    }

    fn context_window(&self) -> Option<u64> {
        self.context_length
            .or(self.context_window)
            .or(self.max_context_length)
            .or(self.input_token_limit)
            .or_else(|| {
                self.top_provider
                    .as_ref()
                    .and_then(|top| top.context_length)
            })
    }

    fn max_output_tokens(&self) -> Option<u64> {
        self.max_output_tokens
            .or(self.max_completion_tokens)
            .or_else(|| {
                self.top_provider
                    .as_ref()
                    .and_then(|top| top.max_completion_tokens)
            })
    }

    fn price(&self) -> Option<ModelPrice> {
        if let Some(pricing) = self.pricing.as_ref() {
            match pricing {
                serde_json::Value::String(text) if text.trim().eq_ignore_ascii_case("free") => {
                    return Some(zero_model_price());
                }
                serde_json::Value::Object(map) => {
                    if let (Some(input_raw), Some(output_raw)) = (
                        value_as_string(map.get("input_usd_per_mtok")),
                        value_as_string(map.get("output_usd_per_mtok")),
                    ) && let (Some(input), Some(output)) =
                        (parse_usd_micros(&input_raw), parse_usd_micros(&output_raw))
                    {
                        return Some(ModelPrice {
                            input_usd_per_mtok: format_usd(input),
                            output_usd_per_mtok: format_usd(output),
                        });
                    }
                    let (prompt_val, completion_val) =
                        if map.contains_key("prompt") || map.contains_key("completion") {
                            (map.get("prompt"), map.get("completion"))
                        } else {
                            (map.get("input"), map.get("output"))
                        };
                    if let (Some(prompt_raw), Some(completion_raw)) =
                        (value_as_string(prompt_val), value_as_string(completion_val))
                        && let (Some(input), Some(output)) = (
                            usd_per_token_to_micros_per_mtok(&prompt_raw),
                            usd_per_token_to_micros_per_mtok(&completion_raw),
                        )
                    {
                        return Some(ModelPrice {
                            input_usd_per_mtok: format_usd(input),
                            output_usd_per_mtok: format_usd(output),
                        });
                    }
                }
                _ => {}
            }
        }
        if self.free == Some(true) || self.is_free == Some(true) {
            return Some(zero_model_price());
        }
        None
    }

    fn capability_flag(&self, keys: &[&str]) -> Option<bool> {
        match self.capabilities.as_ref()? {
            serde_json::Value::Object(map) => {
                for key in keys {
                    if let Some(value) = map.get(*key).and_then(serde_json::Value::as_bool) {
                        return Some(value);
                    }
                }
                None
            }
            serde_json::Value::Array(items) => {
                let strings: Vec<&str> = items
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .collect();
                if strings.is_empty() {
                    return None;
                }
                Some(
                    strings
                        .iter()
                        .any(|item| keys.iter().any(|key| item.eq_ignore_ascii_case(key))),
                )
            }
            _ => None,
        }
    }

    fn supported_param_flag(&self, names: &[&str]) -> Option<bool> {
        let items = self.supported_parameters.as_ref()?.as_array()?;
        let strings: Vec<&str> = items
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect();
        if strings.is_empty() {
            return None;
        }
        Some(
            strings
                .iter()
                .any(|item| names.iter().any(|name| item.eq_ignore_ascii_case(name))),
        )
    }

    fn explicit_supports_tools(&self) -> Option<bool> {
        self.supports_tools
            .or(self.supports_function_calling)
            .or_else(|| self.capability_flag(&["tools", "tool_use", "function_calling"]))
            .or_else(|| self.supported_param_flag(&["tools", "tool_choice"]))
    }

    fn explicit_supports_reasoning(&self) -> Option<bool> {
        self.supports_reasoning
            .or(self.reasoning)
            .or_else(|| self.capability_flag(&["reasoning", "thinking"]))
            .or_else(|| self.supported_param_flag(&["reasoning", "include_reasoning"]))
    }
}

pub(crate) async fn fetch_remote_models_for_protocol(
    client: &reqwest::Client,
    provider: &Provider,
    protocol: Protocol,
    key: Option<&str>,
    timeout: Duration,
) -> Result<Vec<RemoteModel>, GatewayError> {
    let mut request = client.get(provider.models_url_for(protocol));
    if protocol == Protocol::AnthropicMessages {
        request = request.query(&[("limit", "1000")]);
        request = request.header("anthropic-version", "2023-06-01");
    }
    if let Some(key) = key {
        request = match provider.auth {
            AuthKind::Bearer => request.bearer_auth(key),
            AuthKind::XApiKey => request.header("x-api-key", key),
            AuthKind::XGoogApiKey => request.header("x-goog-api-key", key),
            AuthKind::None => request,
        };
    }

    let response = tokio::time::timeout(timeout, request.send())
        .await
        .map_err(|_| GatewayError::Timeout)?
        .map_err(|error| GatewayError::from_reqwest(&error))?;
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    let body = tokio::time::timeout(timeout, response.bytes())
        .await
        .map_err(|_| GatewayError::Timeout)?
        .map_err(|error| GatewayError::from_reqwest(&error))?;
    if body.len() > MAX_MODEL_LIST_BYTES {
        return Err(GatewayError::Network(
            "model list response is too large".into(),
        ));
    }
    if !(200..300).contains(&status) {
        return Err(GatewayError::from_response(
            status,
            &headers,
            &String::from_utf8_lossy(&body),
        ));
    }
    let parsed: ModelsResponse = serde_json::from_slice(&body)
        .map_err(|error| GatewayError::Network(format!("invalid model list: {error}")))?;
    if !parsed.data.is_empty() {
        Ok(parsed.data)
    } else {
        Ok(parsed.models)
    }
}

pub(crate) fn remote_from_ollama(models: &[crate::ollama::OllamaModelInfo]) -> Vec<RemoteModel> {
    models
        .iter()
        .map(|model| RemoteModel {
            id: model.name.clone(),
            name: Some(model.name.clone()),
            display_name: Some(model.name.clone()),
            context_length: model.context_length,
            context_window: None,
            max_context_length: None,
            input_token_limit: None,
            max_completion_tokens: None,
            max_output_tokens: None,
            supported_generation_methods: None,
            top_provider: None,
            pricing: None,
            free: Some(true),
            is_free: Some(true),
            supports_tools: Some(model.supports_tools),
            supports_function_calling: None,
            supports_reasoning: Some(model.supports_thinking),
            reasoning: None,
            supported_parameters: None,
            capabilities: None,
        })
        .collect()
}
