//! Model catalogue: the embedded static list merged with
//! `catalog/models.user.json`, provider resolution and provider refresh.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use windagent_gateway_api::{AuthKind, ModelHealth, ModelPrice, ModelRateLimit, Protocol};
use windagent_types::{ModelId, ModelRef, ProviderId};

use crate::budget::{format_usd, parse_usd_micros, usd_per_token_to_micros_per_mtok};
use crate::credentials::CredentialSource;
use crate::error::GatewayError;
use crate::providers::Provider;

/// Context window assumed for threshold calculations until the user sets one.
/// "128K" in DES-G3-031 (TC-M1-008 uses 128,000).
pub const DEFAULT_CONTEXT_WINDOW: u64 = 128_000;

const STATIC_CATALOG: &str = include_str!("models.json");
const MAX_MODEL_LIST_BYTES: usize = 8 * 1024 * 1024;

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
    use serde::{Deserialize, Deserializer};
    use windagent_gateway_api::ModelPrice;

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
    pub fn effective_protocol(&self, provider: &Provider) -> Protocol {
        self.protocol.unwrap_or(provider.protocol)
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
    pub rate_limit: Option<ModelRateLimit>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reasoning_replay: Option<crate::ReasoningReplay>,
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
            reasoning_replay: self.reasoning_replay,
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
            reasoning_replay: provider.reasoning_replay,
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
    generation: u64,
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
            if !crate::providers::is_secure_base_url(&provider.base_url) {
                return Err(CatalogError::Invalid(format!(
                    "provider {} has an insecure base URL",
                    provider.id
                )));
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
            generation: 0,
        })
    }

    /// Dựng catalog chỉ nằm trong bộ nhớ với duy nhất một provider và một model
    /// (dùng cho `windagent-guest-runtime` trỏ tới cổng lease của host).
    #[must_use]
    pub fn single_provider(mut provider: Provider, model: CatalogModel) -> Self {
        provider.protocols = Provider::normalize_protocols(provider.protocol, &provider.protocols);
        let mut providers = BTreeMap::new();
        let mut custom_providers = BTreeMap::new();
        custom_providers.insert(provider.id.clone(), provider.clone());
        providers.insert(provider.id.clone(), provider);

        let key = (model.provider_id.clone(), model.model_id.clone());
        let mut models = BTreeMap::new();
        let mut user_models = BTreeMap::new();
        models.insert(key.clone(), model.clone());
        user_models.insert(key, model);

        Self {
            providers,
            models,
            user_models,
            custom_providers,
            user_path: PathBuf::new(),
            generation: 0,
        }
    }

    /// Số hiệu phiên bản tăng mỗi khi providers/models trong catalog thay đổi.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn bump_generation(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    /// Thêm hoặc cập nhật một model thuộc provider đã tồn tại trong catalog.
    pub fn upsert_model(&mut self, model: CatalogModel) -> Result<(), CatalogError> {
        if !self.providers.contains_key(&model.provider_id) {
            return Err(CatalogError::Invalid(format!(
                "unknown provider {}",
                model.provider_id
            )));
        }
        let key = (model.provider_id.clone(), model.model_id.clone());
        self.models.insert(key.clone(), model.clone());
        self.user_models.insert(key, model);
        self.bump_generation();
        self.save()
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
        // Probe the credential store once per provider, not once per model.
        let has_keys: std::collections::HashMap<&ProviderId, bool> = self
            .providers
            .iter()
            .map(|(provider_id, provider)| {
                let has_key = provider_id.as_str() == crate::CODEX_PROVIDER_ID
                    || provider.auth == AuthKind::None
                    || credentials.exists(provider_id);
                (provider_id, has_key)
            })
            .collect();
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
                    protocol: model.effective_protocol(provider),
                    context_window: model.context_window,
                    max_output_tokens: model.max_output_tokens,
                    supports_tools: model.supports_tools,
                    supports_reasoning: model.supports_reasoning,
                    has_key: has_keys.get(provider_id).copied().unwrap_or(false),
                    free,
                    local: provider.protocol == Protocol::Ollama,
                    price: model.price.clone(),
                    health: None,
                    vram_mib: None,
                    rate_limit: None,
                })
            })
            .collect()
    }

    /// Inserts or updates a custom provider and persists the user file.
    pub fn upsert_provider(&mut self, provider: Provider) -> Result<(), CatalogError> {
        if !crate::providers::is_secure_base_url(&provider.base_url) {
            return Err(CatalogError::Invalid(format!(
                "provider {} has an insecure base URL",
                provider.id
            )));
        }
        self.upsert_provider_unchecked(provider)
    }

    /// Same as [`Self::upsert_provider`] without the HTTPS/loopback check; only
    /// the gateway's explicit `allow_insecure_http` override (guest-runtime
    /// lease) may call this.
    pub(crate) fn upsert_provider_unchecked(
        &mut self,
        mut provider: Provider,
    ) -> Result<(), CatalogError> {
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
        self.bump_generation();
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
        self.bump_generation();
        self.save()
    }

    /// Codex models belong to the current signed-in account only.
    pub(crate) fn replace_codex(
        &mut self,
        models: Vec<CatalogModel>,
    ) -> Result<usize, CatalogError> {
        let count = models.len();
        for table in [&mut self.models, &mut self.user_models] {
            table.retain(|(id, _), _| id.as_str() != crate::CODEX_PROVIDER_ID);
            for model in &models {
                table.insert(
                    (model.provider_id.clone(), model.model_id.clone()),
                    model.clone(),
                );
            }
        }
        self.bump_generation();
        self.save()?;
        Ok(count)
    }

    /// Refreshes one provider's model ids and readable context sizes. Only the
    /// user and UI trigger this; the gateway never refreshes at startup.
    pub(crate) fn merge_remote(
        &mut self,
        provider_id: &ProviderId,
        remote: &[RemoteModel],
    ) -> usize {
        let is_opencode = self
            .providers
            .get(provider_id)
            .is_some_and(Provider::is_opencode);
        let is_google = self
            .providers
            .get(provider_id)
            .is_some_and(Provider::is_google);
        let mut changed = 0usize;
        for model in remote {
            if !model.supports_generation() {
                continue;
            }
            let Some(raw_id) = model.effective_id(is_google) else {
                continue;
            };
            let model_id = ModelId::from(raw_id.as_str());
            let key = (provider_id.clone(), model_id.clone());
            let inferred_tools = model
                .explicit_supports_tools()
                .unwrap_or_else(|| !is_non_tool_model_id(model_id.as_str()));
            let explicit_tools = model.explicit_supports_tools();
            let explicit_reasoning = model.explicit_supports_reasoning();
            let explicit_protocol = model.explicit_protocol();
            let inferred_google_protocol = if is_google {
                infer_google_protocol(
                    model_id.as_str(),
                    model.supported_generation_methods.as_deref(),
                )
            } else {
                None
            };
            let default_protocol = explicit_protocol
                .or(inferred_google_protocol)
                .or_else(|| is_opencode.then(|| infer_opencode_protocol(model_id.as_str())));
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
                    protocol: default_protocol,
                    price: None,
                    kind: None,
                });
            if let Some(protocol) = explicit_protocol {
                entry.protocol = Some(protocol);
            } else if let Some(protocol) = inferred_google_protocol {
                entry.protocol = Some(protocol);
            } else if entry.protocol.is_none() && is_opencode {
                entry.protocol = Some(infer_opencode_protocol(model_id.as_str()));
            }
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
            if entry.protocol == Some(Protocol::GeminiDecisions) {
                entry.supports_tools = false;
            }
            if let Some(reasoning) = explicit_reasoning {
                entry.supports_reasoning = reasoning;
            }
            if let Some(price) = model.price() {
                entry.price = Some(price);
            }
            entry.kind = model.declared_kind();
            self.models.insert(key.clone(), entry.clone());
            self.user_models.insert(key, entry);
            changed += 1;
        }
        if changed > 0 {
            self.bump_generation();
        }
        changed
    }

    pub(crate) fn save(&self) -> Result<(), CatalogError> {
        if self.user_path.as_os_str().is_empty() {
            return Ok(());
        }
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
    thinking: Option<bool>,
    #[serde(default)]
    supported_parameters: Option<serde_json::Value>,
    #[serde(default)]
    capabilities: Option<serde_json::Value>,
    #[serde(default)]
    protocol: Option<String>,
    #[serde(default)]
    api: Option<serde_json::Value>,
    #[serde(default)]
    sdk: Option<String>,
    #[serde(default)]
    npm: Option<String>,
    #[serde(default)]
    endpoint: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    architecture: Option<RemoteArchitecture>,
    #[serde(default, alias = "type")]
    model_type: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RemoteArchitecture {
    #[serde(default)]
    modality: Option<String>,
    #[serde(default)]
    input_modalities: Option<Vec<String>>,
    #[serde(default)]
    output_modalities: Option<Vec<String>>,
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
        "-decision",
    ];
    NON_TOOL_TOKENS.iter().any(|token| lower.contains(token))
}

/// Model-name fallback for kinds providers did not declare: embeddings,
/// guard/moderation, rerank, image/video and voice models never chat.
pub(crate) fn is_non_chat_model_name(model_id: &str, display_name: &str) -> bool {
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

/// Kind of a discovered Ollama model: its `/api/show` capabilities first,
/// then the name.
#[must_use]
pub(crate) fn ollama_model_kind(info: &crate::providers::OllamaModelInfo) -> ModelKind {
    if !info.capabilities.is_empty() {
        let has = |needle: &str| {
            info.capabilities
                .iter()
                .any(|capability| capability.eq_ignore_ascii_case(needle))
        };
        if has("embedding") || has("embed") {
            return ModelKind::Embedding;
        }
        if has("completion") || has("chat") || has("tools") || has("insert") {
            return ModelKind::Chat;
        }
        return ModelKind::Vision;
    }
    if is_non_chat_model_name(&info.name, &info.name) {
        ModelKind::Embedding
    } else {
        ModelKind::Chat
    }
}

fn kind_from_modality_part(part: &str) -> Option<ModelKind> {
    let lower = part.trim().to_ascii_lowercase();
    match lower.as_str() {
        "" => None,
        "text" | "chat" | "completion" | "language" => Some(ModelKind::Chat),
        "image" | "images" | "video" | "videos" => Some(ModelKind::Vision),
        "audio" | "voice" | "speech" | "sound" => Some(ModelKind::Voice),
        "embedding" | "embeddings" | "embed" => Some(ModelKind::Embedding),
        "moderation" | "guard" => Some(ModelKind::Moderation),
        "rerank" | "reranking" => Some(ModelKind::Rerank),
        "decision" | "decisions" => Some(ModelKind::Decision),
        _ => None,
    }
}

fn kind_from_capability_name(name: &str) -> Option<ModelKind> {
    let lower = name.trim().to_ascii_lowercase();
    match lower.as_str() {
        "completion" | "completions" | "completion_chat" | "chat_completion" | "chat"
        | "generate" | "text_generation" | "language" | "llm" | "tools" | "tool_use"
        | "function_calling" | "reasoning" | "thinking" | "vision" | "insert"
        | "vision_language" => Some(ModelKind::Chat),
        "embedding" | "embeddings" | "embed" | "embed_content" | "embed_text" => {
            Some(ModelKind::Embedding)
        }
        "moderation" | "guard" | "safety" => Some(ModelKind::Moderation),
        "rerank" | "reranking" => Some(ModelKind::Rerank),
        "image_generation" | "video_generation" | "image_gen" | "video_gen" | "images"
        | "videos" | "image_recognition" | "video_recognition" => Some(ModelKind::Vision),
        "tts" | "text_to_speech" | "speech" | "audio" | "transcription" | "transcribe" | "stt"
        | "asr" | "voice" | "realtime" | "live" | "audio_generation" => Some(ModelKind::Voice),
        "decision" | "decisions" => Some(ModelKind::Decision),
        _ => None,
    }
}

/// Kind named by a free-form type string, such as `embedding` or `chat`.
fn kind_from_type_text(text: &str) -> Option<ModelKind> {
    let lower = text.trim().to_ascii_lowercase();
    if lower.is_empty() || lower == "model" || lower == "object" {
        return None;
    }
    if let Some(kind) = kind_from_capability_name(&lower) {
        return Some(kind);
    }
    if lower.contains("embed") {
        Some(ModelKind::Embedding)
    } else if lower.contains("moderation") || lower.contains("guard") {
        Some(ModelKind::Moderation)
    } else if lower.contains("rerank") {
        Some(ModelKind::Rerank)
    } else if lower.contains("audio") || lower.contains("speech") || lower.contains("tts") {
        Some(ModelKind::Voice)
    } else {
        None
    }
}

fn split_modalities(text: &str) -> Vec<String> {
    text.split(['+', ','])
        .map(|part| part.trim().to_string())
        .filter(|part| !part.is_empty())
        .collect()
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
    fn effective_id(&self, strip_models_prefix: bool) -> Option<String> {
        let direct = self.id.trim();
        if !direct.is_empty() {
            if strip_models_prefix {
                return Some(direct.strip_prefix("models/").unwrap_or(direct).to_string());
            }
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
            Some(methods) if !methods.is_empty() => methods.iter().any(|method| {
                method.eq_ignore_ascii_case("generateContent")
                    || method.eq_ignore_ascii_case("bidiGenerateContent")
                    || method.eq_ignore_ascii_case("decide")
                    || method.eq_ignore_ascii_case("generateDecision")
                    || method.eq_ignore_ascii_case("decisions")
            }),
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
                let strings: Vec<&str> =
                    items.iter().filter_map(serde_json::Value::as_str).collect();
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
        let strings: Vec<&str> = items.iter().filter_map(serde_json::Value::as_str).collect();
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
            .or(self.thinking)
            .or_else(|| self.capability_flag(&["reasoning", "thinking"]))
            .or_else(|| self.supported_param_flag(&["reasoning", "include_reasoning"]))
    }

    /// Kind the provider declared: type first, then modalities, then
    /// capabilities and generation methods. `None` leaves it to the name.
    fn declared_kind(&self) -> Option<ModelKind> {
        if let Some(kind) = self.model_type.as_deref().and_then(kind_from_type_text) {
            return Some(kind);
        }
        if let Some(architecture) = &self.architecture {
            let (left, right) = architecture
                .modality
                .as_deref()
                .and_then(|text| text.split_once("->"))
                .map_or((None, None), |(left, right)| (Some(left), Some(right)));
            let outputs: Vec<String> = architecture
                .output_modalities
                .clone()
                .or_else(|| right.map(split_modalities))
                .unwrap_or_default();
            let inputs: Vec<String> = architecture
                .input_modalities
                .clone()
                .or_else(|| left.map(split_modalities))
                .unwrap_or_default();
            let output_kinds: Vec<ModelKind> = outputs
                .iter()
                .filter_map(|part| kind_from_modality_part(part))
                .collect();
            let output_has_text = output_kinds.iter().any(|kind| kind.is_chat());
            let output_other: Vec<ModelKind> = output_kinds
                .iter()
                .copied()
                .filter(|kind| !kind.is_chat())
                .collect();
            // Text + image stays a non-chat kind; text + audio is still chat.
            if let Some(kind) = output_other
                .iter()
                .copied()
                .find(|kind| *kind != ModelKind::Voice)
            {
                return Some(kind);
            }
            if !output_has_text && let Some(kind) = output_other.first().copied() {
                return Some(kind);
            }
            let input_kinds: Vec<ModelKind> = inputs
                .iter()
                .filter_map(|part| kind_from_modality_part(part))
                .collect();
            if let Some(kind) = input_kinds.iter().copied().find(|kind| !kind.is_chat())
                && !input_kinds.iter().any(|kind| kind.is_chat())
            {
                return Some(kind);
            }
            if output_has_text || !output_kinds.is_empty() || !input_kinds.is_empty() {
                return Some(ModelKind::Chat);
            }
        }
        if let Some(kind) = self.kind_from_capabilities() {
            return Some(kind);
        }
        if let Some(methods) = &self.supported_generation_methods {
            let has = |needle: &str| {
                methods
                    .iter()
                    .any(|method| method.eq_ignore_ascii_case(needle))
            };
            let generates = has("generateContent")
                || has("bidiGenerateContent")
                || has("decide")
                || has("generateDecision")
                || has("decisions");
            if !generates
                && methods
                    .iter()
                    .any(|method| method.to_ascii_lowercase().contains("embed"))
            {
                return Some(ModelKind::Embedding);
            }
        }
        None
    }

    fn kind_from_capabilities(&self) -> Option<ModelKind> {
        let names: Vec<String> = match self.capabilities.as_ref()? {
            serde_json::Value::Array(items) => items
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(|item| item.to_ascii_lowercase())
                .collect(),
            serde_json::Value::Object(map) => map
                .iter()
                .filter(|(_, value)| match value {
                    serde_json::Value::Bool(flag) => *flag,
                    serde_json::Value::Null => false,
                    _ => true,
                })
                .map(|(key, _)| key.to_ascii_lowercase())
                .collect(),
            _ => return None,
        };
        let mut chat = false;
        let mut other = None;
        for name in names {
            if let Some(kind) = kind_from_capability_name(&name) {
                if kind.is_chat() {
                    chat = true;
                } else if other.is_none() {
                    other = Some(kind);
                }
            }
        }
        // A chat capability wins: a chat model that can also hear audio is
        // still a chat model. Only when nothing chats does another kind apply.
        if chat { Some(ModelKind::Chat) } else { other }
    }

    fn explicit_protocol(&self) -> Option<Protocol> {
        let candidates = [
            self.protocol.as_deref(),
            self.sdk.as_deref(),
            self.npm.as_deref(),
            self.endpoint.as_deref(),
            self.path.as_deref(),
            self.api.as_ref().and_then(serde_json::Value::as_str),
            self.api
                .as_ref()
                .and_then(|v| v.get("npm"))
                .and_then(serde_json::Value::as_str),
            self.api
                .as_ref()
                .and_then(|v| v.get("url"))
                .and_then(serde_json::Value::as_str),
        ];
        for hint in candidates.into_iter().flatten() {
            if let Some(protocol) = parse_protocol_hint(hint) {
                return Some(protocol);
            }
        }
        None
    }
}

/// Parses an AI SDK package name, endpoint URL/path, or protocol identifier
/// into a WindAgent [`Protocol`].
#[must_use]
pub fn parse_protocol_hint(hint: &str) -> Option<Protocol> {
    let lower = hint.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    if lower == "openai_chat"
        || lower.contains("openai-compatible")
        || lower.contains("/chat/completions")
    {
        return Some(Protocol::OpenaiChat);
    }
    if lower == "openai_responses" || lower == "@ai-sdk/openai" || lower.contains("/responses") {
        return Some(Protocol::OpenaiResponses);
    }
    if lower == "anthropic_messages"
        || lower.contains("@ai-sdk/anthropic")
        || lower.contains("/anthropic/")
        || lower.ends_with("/messages")
    {
        return Some(Protocol::AnthropicMessages);
    }
    if lower == "gemini_live"
        || lower.contains("bidigeneratecontent")
        || lower.contains("live-api")
        || lower.contains("live_api")
    {
        return Some(Protocol::GeminiLive);
    }
    if lower == "gemini_decisions"
        || lower.contains("/decisions")
        || lower.contains("generatedecision")
    {
        return Some(Protocol::GeminiDecisions);
    }
    if lower == "gemini_generate_content"
        || lower.contains("@ai-sdk/google")
        || lower.contains("/google/")
        || lower.contains("generatecontent")
    {
        return Some(Protocol::GeminiGenerateContent);
    }
    if lower == "ollama" {
        return Some(Protocol::Ollama);
    }
    None
}

/// Infers the Google Generative Language protocol for a model from its
/// `supportedGenerationMethods` metadata and model ID.
///
/// - Models supporting `decide` / `generateDecision` / `decisions` (or with
///   `-decision` / `decision-` in the ID) route to [`Protocol::GeminiDecisions`].
/// - Models supporting `bidiGenerateContent` without standard `generateContent`
///   (or Live-only IDs containing `-live` / `native-audio`) route to
///   [`Protocol::GeminiLive`].
/// - Standard `generateContent` models route to [`Protocol::GeminiGenerateContent`].
#[must_use]
pub fn infer_google_protocol(model_id: &str, methods: Option<&[String]>) -> Option<Protocol> {
    let id = model_id
        .trim()
        .strip_prefix("models/")
        .unwrap_or(model_id.trim())
        .to_ascii_lowercase();
    let has_method = |needle: &str| {
        methods.is_some_and(|list| {
            list.iter()
                .any(|method| method.eq_ignore_ascii_case(needle))
        })
    };
    let is_decisions = has_method("decide")
        || has_method("generateDecision")
        || has_method("decisions")
        || id.contains("-decision")
        || id.starts_with("decision-");
    if is_decisions {
        return Some(Protocol::GeminiDecisions);
    }
    let has_bidi = has_method("bidiGenerateContent");
    let has_generate = has_method("generateContent");
    let is_live_id =
        id.contains("-live") || id.contains("native-audio") || id.starts_with("gemini-live");
    if (has_bidi && !has_generate) || is_live_id {
        return Some(Protocol::GeminiLive);
    }
    if has_generate {
        return Some(Protocol::GeminiGenerateContent);
    }
    None
}

/// Infers the native protocol for an OpenCode Go / Zen model ID when the
/// remote `/models` payload does not declare an SDK or endpoint path.
#[must_use]
pub fn infer_opencode_protocol(model_id: &str) -> Protocol {
    let id = model_id
        .trim()
        .strip_prefix("models/")
        .unwrap_or(model_id.trim())
        .to_ascii_lowercase();
    match id.as_str() {
        // Explicit OpenCode Go / Zen overrides where family alone is ambiguous.
        "minimax-m3" => return Protocol::AnthropicMessages,
        "minimax-m4" | "minimax-m3.1-flash" => return Protocol::OpenaiChat,
        "grok-4.7" | "muse-ember-1.1" | "subq-savant-1.4-free" => {
            return Protocol::OpenaiResponses;
        }
        _ => {}
    }
    if id.starts_with("gemini-") || id.starts_with("gemini/") {
        return Protocol::GeminiGenerateContent;
    }
    if id.starts_with("claude-")
        || id.starts_with("claude/")
        || id.starts_with("qwen3.7-")
        || id.starts_with("qwen3.8-")
        || id.starts_with("qwen4-")
    {
        return Protocol::AnthropicMessages;
    }
    if id.starts_with("gpt-")
        || id.starts_with("codex")
        || id.starts_with("o1-")
        || id.starts_with("o3-")
        || id.starts_with("o4-")
        || id.starts_with("muse-ember")
        || id.starts_with("subq-savant")
    {
        return Protocol::OpenaiResponses;
    }
    Protocol::OpenaiChat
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
    } else if matches!(
        protocol,
        Protocol::GeminiGenerateContent | Protocol::GeminiLive | Protocol::GeminiDecisions
    ) {
        request = request.query(&[("pageSize", "1000")]);
    }
    if let Some(key) = key {
        request = provider.apply_auth_headers(request, protocol, key);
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

pub(crate) fn remote_from_ollama(models: &[crate::providers::OllamaModelInfo]) -> Vec<RemoteModel> {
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
            thinking: None,
            supported_parameters: None,
            capabilities: (!model.capabilities.is_empty())
                .then(|| serde_json::json!(model.capabilities)),
            protocol: Some("ollama".to_string()),
            api: None,
            sdk: None,
            npm: None,
            endpoint: None,
            path: None,
            architecture: None,
            model_type: None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn custom_provider(id: &str, name: &str) -> Provider {
        Provider {
            id: ProviderId::from(id),
            name: name.to_string(),
            protocol: Protocol::OpenaiChat,
            protocols: vec![Protocol::OpenaiChat],
            base_url: "http://127.0.0.1:1/v1".to_string(),
            auth: AuthKind::Bearer,
            include_usage: true,
            reasoning_replay: None,
        }
    }

    fn model(provider_id: &str, model_id: &str) -> CatalogModel {
        CatalogModel {
            provider_id: ProviderId::from(provider_id),
            model_id: ModelId::from(model_id),
            display_name: model_id.to_string(),
            context_window: Some(100_000),
            max_output_tokens: None,
            supports_tools: true,
            supports_reasoning: false,
            protocol: None,
            price: None,
            kind: None,
        }
    }

    #[test]
    fn generation_bumps_on_provider_and_model_mutations() {
        let provider = custom_provider("custom-gen", "Custom");
        let mut catalog =
            ModelCatalog::single_provider(provider.clone(), model("custom-gen", "first"));
        let initial = catalog.generation();
        catalog
            .upsert_model(model("custom-gen", "second"))
            .expect("upsert model");
        let after_model = catalog.generation();
        assert!(after_model > initial);

        catalog
            .upsert_provider(custom_provider("custom-gen-2", "Second"))
            .expect("upsert provider");
        let after_provider = catalog.generation();
        assert!(after_provider > after_model);

        catalog
            .remove_provider(&ProviderId::from("custom-gen-2"))
            .expect("remove provider");
        assert!(catalog.generation() > after_provider);
    }

    #[test]
    fn parse_protocol_hint_maps_known_strings_and_ignores_unknown() {
        assert_eq!(
            parse_protocol_hint("openai_responses"),
            Some(Protocol::OpenaiResponses)
        );
        assert_eq!(
            parse_protocol_hint("/v1/responses"),
            Some(Protocol::OpenaiResponses)
        );
        assert_eq!(
            parse_protocol_hint("anthropic_messages"),
            Some(Protocol::AnthropicMessages)
        );
        assert_eq!(
            parse_protocol_hint("/v1/messages"),
            Some(Protocol::AnthropicMessages)
        );
        assert_eq!(
            parse_protocol_hint("openai_chat"),
            Some(Protocol::OpenaiChat)
        );
        assert_eq!(parse_protocol_hint("ollama"), Some(Protocol::Ollama));
        assert_eq!(parse_protocol_hint("totally-unknown-proto"), None);
    }

    #[test]
    fn infer_google_protocol_handles_gemini_models() {
        let methods = vec!["generateContent".to_string()];
        assert_eq!(
            infer_google_protocol("gemini-2.5-flash", Some(&methods)),
            Some(Protocol::GeminiGenerateContent)
        );
        assert_eq!(
            infer_google_protocol("gemini-decision-1", None),
            Some(Protocol::GeminiDecisions)
        );
    }

    #[test]
    fn infer_opencode_protocol_maps_claude_gpt_and_default_models() {
        assert_eq!(
            infer_opencode_protocol("claude-sonnet-4-5"),
            Protocol::AnthropicMessages
        );
        assert_eq!(
            infer_opencode_protocol("gpt-5.4"),
            Protocol::OpenaiResponses
        );
        assert_eq!(
            infer_opencode_protocol("deepseek-v4.1-flash"),
            Protocol::OpenaiChat
        );
    }

    #[test]
    fn is_free_model_hint_detects_free_suffix_and_local_providers() {
        assert!(is_free_model_hint("google/gemma-4:free", "Gemma 4"));
        assert!(is_free_model_hint("qwen3", "Qwen 3 (free)"));
        assert!(is_free_model_hint("deepseek-free", "DeepSeek"));
        assert!(!is_free_model_hint("gpt-5", "GPT-5"));
        assert!(!is_free_model_hint("claude-sonnet-4-5", "Claude Sonnet"));
    }

    #[test]
    fn upsert_provider_rejects_insecure_remote_http_url() {
        let provider = custom_provider("p1", "P1");
        let mut catalog = ModelCatalog::single_provider(provider, model("p1", "m1"));
        let bad = Provider {
            id: ProviderId::from("evil"),
            name: "Evil".into(),
            protocol: Protocol::OpenaiChat,
            protocols: vec![Protocol::OpenaiChat],
            base_url: "http://evil.example.com/v1".into(),
            auth: AuthKind::Bearer,
            include_usage: true,
            reasoning_replay: None,
        };
        assert!(catalog.upsert_provider(bad).is_err());
    }

    #[test]
    fn upsert_model_replaces_existing_entry_and_preserves_count() {
        let provider = custom_provider("p1", "P1");
        let mut catalog = ModelCatalog::single_provider(provider, model("p1", "m1"));
        let mut updated = model("p1", "m1");
        updated.display_name = "Renamed".to_string();
        catalog.upsert_model(updated).expect("upsert");
        let keys = crate::credentials::MemoryCredentials::new();
        let entries = catalog.list(&keys);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].display_name, "Renamed");
    }

    #[test]
    fn remote_from_ollama_marks_models_free_with_ollama_protocol() {
        let remote = remote_from_ollama(&[crate::providers::OllamaModelInfo {
            name: "qwen3:8b".to_string(),
            context_length: Some(32_768),
            supports_tools: true,
            supports_vision: false,
            supports_thinking: true,
            vram_mib: Some(4096),
            capabilities: vec!["completion".to_string(), "tools".to_string()],
        }]);
        assert_eq!(remote.len(), 1);
        assert_eq!(remote[0].id, "qwen3:8b");
        assert_eq!(remote[0].free, Some(true));
        assert_eq!(remote[0].protocol.as_deref(), Some("ollama"));
        assert_eq!(remote[0].supports_tools, Some(true));
        assert_eq!(remote[0].supports_reasoning, Some(true));
    }

    #[test]
    fn declared_kind_table_prefers_chat_and_keeps_text_image_out() {
        let kind = |value: serde_json::Value| {
            serde_json::from_value::<RemoteModel>(value)
                .expect("remote model json")
                .declared_kind()
        };
        let cases = [
            (
                serde_json::json!({"architecture": {"modality": "text->text+audio"}}),
                Some(ModelKind::Chat),
            ),
            (
                serde_json::json!({"architecture": {"output_modalities": ["text", "audio"]}}),
                Some(ModelKind::Chat),
            ),
            (
                serde_json::json!({"architecture": {"output_modalities": ["text", "image"]}}),
                Some(ModelKind::Vision),
            ),
            (
                serde_json::json!({"architecture": {"output_modalities": ["audio"]}}),
                Some(ModelKind::Voice),
            ),
            (
                serde_json::json!({"architecture": {"output_modalities": ["text"], "input_modalities": ["image"]}}),
                Some(ModelKind::Vision),
            ),
            (
                serde_json::json!({"capabilities": ["chat", "audio"]}),
                Some(ModelKind::Chat),
            ),
            (
                serde_json::json!({"capabilities": {"completion": true, "audio": true}}),
                Some(ModelKind::Chat),
            ),
            (
                serde_json::json!({"capabilities": {"audio": true}}),
                Some(ModelKind::Voice),
            ),
            (
                serde_json::json!({"capabilities": {"embedding": true}}),
                Some(ModelKind::Embedding),
            ),
            (
                serde_json::json!({"capabilities": ["completion_chat", "tts"]}),
                Some(ModelKind::Chat),
            ),
            (
                serde_json::json!({"type": "embedding"}),
                Some(ModelKind::Embedding),
            ),
            (serde_json::json!({}), None),
        ];
        for (input, expected) in cases {
            assert_eq!(kind(input.clone()), expected, "{input}");
        }
    }
}
