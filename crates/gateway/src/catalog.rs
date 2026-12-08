//! Model catalogue: the embedded static list merged with
//! `catalog/models.user.json`, provider resolution and provider refresh.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use windagent_protocol::v3::{
    AuthKind, ModelHealth, ModelId, ModelPrice, ModelRef, Protocol, ProviderId,
};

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
    base_url: String,
    auth: AuthKind,
    #[serde(default = "default_true")]
    include_usage: bool,
}

impl UserProvider {
    fn into_provider(self) -> Provider {
        Provider {
            id: self.id,
            name: self.name,
            protocol: self.protocol,
            base_url: self.base_url,
            auth: self.auth,
            include_usage: self.include_usage,
        }
    }
}

impl From<&Provider> for UserProvider {
    fn from(provider: &Provider) -> Self {
        Self {
            id: provider.id.clone(),
            name: provider.name.clone(),
            protocol: provider.protocol,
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
                    free: provider.protocol == Protocol::Ollama
                        || provider_id.as_str() == "nvidia"
                        || model.model_id.as_str().ends_with(":free"),
                    local: provider.protocol == Protocol::Ollama,
                    price: model.price.clone(),
                    health: None,
                    vram_mib: None,
                })
            })
            .collect()
    }

    /// Inserts or updates a custom provider and persists the user file.
    pub fn upsert_provider(&mut self, provider: Provider) -> Result<(), CatalogError> {
        if Provider::builtins()
            .iter()
            .any(|builtin| builtin.id == provider.id)
        {
            return Err(CatalogError::Invalid(format!(
                "provider {} is built in and cannot be replaced",
                provider.id
            )));
        }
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
            let model_id = ModelId::from(model.id.trim());
            if model_id.as_str().is_empty() {
                continue;
            }
            let key = (provider_id.clone(), model_id.clone());
            let mut entry = self
                .models
                .get(&key)
                .cloned()
                .unwrap_or_else(|| CatalogModel {
                    provider_id: provider_id.clone(),
                    model_id,
                    display_name: model.display_name().unwrap_or_else(|| model.id.clone()),
                    context_window: None,
                    max_output_tokens: None,
                    supports_tools: false,
                    supports_reasoning: false,
                    price: None,
                });
            if let Some(context) = model.context_window() {
                entry.context_window = Some(context);
            }
            if let Some(max_output) = model.max_output_tokens() {
                entry.max_output_tokens = Some(max_output);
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
}

#[derive(Debug, Deserialize)]
pub(crate) struct RemoteModel {
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    context_length: Option<u64>,
    #[serde(default)]
    context_window: Option<u64>,
    #[serde(default)]
    max_context_length: Option<u64>,
    #[serde(default)]
    max_completion_tokens: Option<u64>,
    #[serde(default)]
    top_provider: Option<TopProvider>,
}

#[derive(Debug, Deserialize)]
struct TopProvider {
    #[serde(default)]
    context_length: Option<u64>,
    #[serde(default)]
    max_completion_tokens: Option<u64>,
}

impl RemoteModel {
    fn display_name(&self) -> Option<String> {
        self.display_name
            .clone()
            .or_else(|| self.name.clone())
            .filter(|name| !name.trim().is_empty())
    }

    fn context_window(&self) -> Option<u64> {
        self.context_length
            .or(self.context_window)
            .or(self.max_context_length)
            .or_else(|| {
                self.top_provider
                    .as_ref()
                    .and_then(|top| top.context_length)
            })
    }

    fn max_output_tokens(&self) -> Option<u64> {
        self.max_completion_tokens.or_else(|| {
            self.top_provider
                .as_ref()
                .and_then(|top| top.max_completion_tokens)
        })
    }
}

pub(crate) async fn fetch_remote_models(
    client: &reqwest::Client,
    provider: &Provider,
    key: Option<&str>,
    timeout: Duration,
) -> Result<Vec<RemoteModel>, GatewayError> {
    let mut request = client.get(provider.models_url());
    if provider.protocol == Protocol::AnthropicMessages {
        request = request.query(&[("limit", "1000")]);
        request = request.header("anthropic-version", "2023-06-01");
    }
    if let Some(key) = key {
        request = match provider.auth {
            AuthKind::Bearer => request.bearer_auth(key),
            AuthKind::XApiKey => request.header("x-api-key", key),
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
    Ok(parsed.data)
}
