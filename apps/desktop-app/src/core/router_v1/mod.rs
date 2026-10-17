//! Desktop V1 router provider administration (`desktop/06-router-provider`).
//!
//! Scope and source of truth, stated plainly because it decides what the Router
//! tab may show:
//!
//! - **The workspace `config/router.json` is the registry.** It is the
//!   production `WIND_ROUTER_CONFIG` file the router sidecar loads
//!   (`services/router/wind-router/src/production/schema.rs`): a `providers`
//!   array of instances and a `credentials` array of secret *references*.
//!   Writing it for the first time is the fix for the audit's first-run gap —
//!   before this module nothing in production wrote it and the workspace stayed
//!   on the single hardcoded `openrouter` onboarding profile.
//! - **Only `providers` and `credentials` are touched.** The file is read as a
//!   `serde_json::Value` and the operator's other sections (`service`, `quota`,
//!   `access`, `budget`, `quota_groups`) are written back untouched, because
//!   the desktop app has no business dropping configuration it does not model.
//! - **A secret value never enters this file, a DTO or a log.** Credentials are
//!   `secret://<alias>` references; the value goes one way into the OS
//!   credential store under `WindAgent/<alias>` — the same target
//!   `OsCredentialStore` and the host's `credential_put` use. The presence read
//!   is `CredReadW`, which returns the blob but the caller only ever asks
//!   `is_some()`.
//! - **Availability is honest.** Telemetry the branch cannot measure (request
//!   counts, cost, health) is `0`/`null`/`unknown` because branch 05 owns it,
//!   not invented. The probe is a TCP connect and its message says so — it
//!   proves nothing about the key, the model or the API.
//!
//! Errors are `AppError::State` with an `INVALID:` or `NOT_FOUND:` prefix. The
//! Tauri error channel is a string (`AppError -> String` in `commands/mod.rs`),
//! so the prefix is the typed-code seam the renderer would parse if it needed
//! one; the mock backend throws real `AppError` codes for the same two cases.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use wind_runtime::StaticModelCatalog;

use super::{AppCore, AppError};

/// Longest provider id accepted. The id becomes a credential `quota_group`,
/// and `QuotaScope::parse` (services/router/wind-router/src/quota_scope.rs:48)
/// caps each scope segment at 64.
const MAX_PROVIDER_ID: usize = 64;

/// Where the catalog says an `openrouter` instance lives when the user leaves
/// the endpoint blank (`builtin.rs:29-34`).
const DEFAULT_OPENROUTER_ENDPOINT: &str = "https://openrouter.ai/api/v1";

/// Default OS credential namespace. `OsCredentialStore::DEFAULT_PREFIX`
/// (infrastructure/adapters/wind-adapters/src/secrets/os_store.rs:13) and the
/// host's default; the env override only exists so an operator-run host and
/// this app agree when they set one.
const CREDENTIAL_NAMESPACE_DEFAULT: &str = "WindAgent";

// ---------------------------------------------------------------------------
// Request payloads (`CommandArgs` in `bindings.ts`; camelCase on the wire)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderIdQuery {
    pub provider_id: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderFilterQuery {
    pub provider_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSaveQuery {
    pub provider_id: String,
    pub label: String,
    /// One of the `ProviderKind` union in `shared/types/router.ts`.
    pub kind: String,
    pub endpoint: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialSaveQuery {
    pub provider_id: String,
    pub alias: String,
    pub secret: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialIdQuery {
    pub provider_id: String,
    pub credential_id: String,
}

// ---------------------------------------------------------------------------
// Response DTOs (`shared/types/router.ts`; camelCase, matching serde)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSummaryDto {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub enabled: bool,
    /// Always `unknown` here: health is branch 05's `router_health_get`.
    pub health: String,
    pub model_count: usize,
    /// Always `0`: durable request telemetry belongs to branch 05 and the
    /// frozen DTO has no nullable request counter.
    pub requests_24h: u64,
    pub cost_24h_usd: Option<f64>,
    pub last_used_at: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderModelDto {
    pub id: String,
    pub provider_id: String,
    pub label: String,
    pub context_window: Option<u64>,
    /// A declared instance is available by construction; health is not an
    /// availability input here.
    pub available: bool,
    /// All counters are `None` ("not measured"), never `0` for "unknown".
    pub requests: Option<u64>,
    pub tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub latency_p50_ms: Option<u64>,
    pub errors: Option<u64>,
    pub last_used_at: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialSummaryDto {
    /// The `credential_id` from the config; the alias is its only identity.
    pub id: String,
    pub provider_id: String,
    pub alias: String,
    /// `healthy` | `missing` | `disabled`. `rate_limited` is a router runtime
    /// state this branch cannot observe.
    pub state: String,
    /// Config-file mtime: the closest durable timestamp the reference has.
    pub created_at: u64,
    pub last_used_at: Option<u64>,
    /// Non-secret: `fp_` + the first 16 hex of sha256("secret://<provider>/<alias>").
    pub fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderHealthEntryDto {
    pub provider_id: String,
    pub label: String,
    pub health: String,
    pub checked_at: u64,
    pub latency_ms: Option<u64>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderDetailDto {
    pub provider: ProviderSummaryDto,
    pub models: Vec<ProviderModelDto>,
    pub credentials: Vec<CredentialSummaryDto>,
    /// Always `null` today: quota windows are runtime state (branch 05).
    pub quota: Option<Value>,
    pub health_entry: Option<ProviderHealthEntryDto>,
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

fn invalid(message: impl Into<String>) -> AppError {
    AppError::State(format!("INVALID: {}", message.into()))
}

fn not_found(what: &str) -> AppError {
    AppError::State(format!("NOT_FOUND: {what} does not exist"))
}

// ---------------------------------------------------------------------------
// Config helpers
// ---------------------------------------------------------------------------

/// The provider *identity* of a layer: `provider` when present, else `id`.
/// Both are required by `ProviderLayer`; a layer with neither is a config the
/// sidecar would refuse to start on, so it fails here too.
fn layer_identity(layer: &Value) -> Result<String, AppError> {
    layer
        .get("provider")
        .and_then(Value::as_str)
        .or_else(|| layer.get("id").and_then(Value::as_str))
        .map(str::to_string)
        .ok_or_else(|| invalid("a provider instance is missing both `id` and `provider`"))
}

fn identity_of(layer: &Value) -> Option<String> {
    layer_identity(layer).ok()
}

fn provider_layers(root: &Value) -> Result<Vec<Value>, AppError> {
    match root.get("providers") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(entries)) => Ok(entries.clone()),
        Some(_) => Err(invalid("\"providers\" must be an array")),
    }
}

fn credential_layers(root: &Value) -> Result<Vec<Value>, AppError> {
    match root.get("credentials") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(entries)) => Ok(entries.clone()),
        Some(_) => Err(invalid("\"credentials\" must be an array")),
    }
}

/// Upsert the keys this module owns, preserving every other key of an
/// operator-written layer (timeouts, `max_output_tokens`, `fallback_models`).
fn merge_owned_fields(existing: &mut Value, owned: &Value) {
    if let (Some(target), Some(source)) = (existing.as_object_mut(), owned.as_object()) {
        for (key, value) in source {
            target.insert(key.clone(), value.clone());
        }
    }
}

/// Map the renderer's `ProviderKind` onto a protocol the production router can
/// dispatch (`protocol_of`, production/schema.rs:280-291).
///
/// `openrouter` is the OpenAI-compatible Chat Completions wire, so every
/// HTTP provider (including a local OpenAI-compatible server) uses it and the
/// *endpoint* selects the real service. `google` is the one unmappable kind:
/// the schema parses it but `build_gateway` rejects it
/// (`production.rs:897-907`), so accepting a save would write a config the
/// sidecar refuses to boot with.
fn protocol_for_kind(kind: &str) -> Result<&'static str, AppError> {
    match kind {
        "openrouter" | "openai" | "anthropic" | "local" | "custom" => Ok("openrouter"),
        "google" => Err(invalid(
            "protocol \"google\" is a catalog identity only; its wire path is not implemented \
             (services/router/wind-router/src/production.rs:897-907)",
        )),
        other => Err(invalid(format!("unknown provider kind `{other}`"))),
    }
}

fn validate_provider_id(raw: &str) -> Result<String, AppError> {
    let id = raw.trim();
    if id.is_empty() {
        return Err(invalid("a provider id must not be blank"));
    }
    if id.len() > MAX_PROVIDER_ID {
        return Err(invalid(format!(
            "provider id must be at most {MAX_PROVIDER_ID} characters (got {})",
            id.len()
        )));
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        return Err(invalid(format!(
            "provider id must be lowercase alphanumeric with - or _ (got {id})"
        )));
    }
    Ok(id.to_string())
}

fn validate_alias(raw: &str) -> Result<String, AppError> {
    let alias = raw.trim();
    if alias.is_empty() {
        return Err(invalid("a credential alias must not be blank"));
    }
    // `SecretRef::new` (wind-adapters/src/secrets/reference.rs:33-45): non-empty,
    // <= 128, alphanumeric plus `_`, `-`, `.`.
    if alias.len() > 128
        || !alias
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Err(invalid(format!(
            "credential alias must be alphanumeric with _ - . (got {alias})"
        )));
    }
    Ok(alias.to_string())
}

fn provider_kind(provider_id: &str) -> &'static str {
    match provider_id {
        "openrouter" => "openrouter",
        "openai" => "openai",
        "anthropic" => "anthropic",
        "google" => "google",
        // The production layer does not persist the UI kind, so anything the
        // catalog does not name is the honest `custom`.
        _ => "custom",
    }
}

fn catalog_provider(provider_id: &str) -> Option<(String, Option<String>)> {
    StaticModelCatalog::builtin()
        .providers()
        .iter()
        .find(|provider| provider.provider_id == provider_id)
        .map(|provider| {
            (
                provider.display_name.clone(),
                provider.default_endpoint.clone(),
            )
        })
}

struct ResolvedModelView {
    id: String,
    label: String,
    context_window: Option<u64>,
}

fn resolve_model_view(id_or_alias: &str) -> Option<ResolvedModelView> {
    let record = StaticModelCatalog::builtin().resolve(id_or_alias).ok()?;
    Some(ResolvedModelView {
        id: record.model.model_id,
        label: record.model.display_name,
        context_window: record.model.context_limit,
    })
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

fn credential_target(name: &str) -> String {
    let namespace = std::env::var("WIND_CREDENTIAL_NAMESPACE")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| CREDENTIAL_NAMESPACE_DEFAULT.to_string());
    format!("{namespace}/{name}")
}

/// Presence only: the blob is read and dropped without ever being returned.
fn credential_present(name: &str) -> Option<bool> {
    #[cfg(windows)]
    {
        wind_platform::os::windows::credentials::read(&credential_target(name))
            .ok()
            .map(|blob| blob.is_some())
    }
    #[cfg(not(windows))]
    {
        let _ = name;
        None
    }
}

fn credential_put(name: &str, secret: &str) -> Result<(), AppError> {
    #[cfg(windows)]
    {
        wind_platform::os::windows::credentials::write(&credential_target(name), secret.as_bytes())
            .map_err(|error| {
                AppError::State(format!(
                    "the OS credential store rejected the value: {error}"
                ))
            })
    }
    #[cfg(not(windows))]
    {
        let _ = (name, secret);
        Err(AppError::State(
            "the OS credential store is only implemented on Windows".to_string(),
        ))
    }
}

fn credential_delete(name: &str) -> Result<(), AppError> {
    #[cfg(windows)]
    {
        // `CredDeleteW` maps ERROR_NOT_FOUND to Ok, so this is idempotent.
        wind_platform::os::windows::credentials::delete(&credential_target(name)).map_err(|error| {
            AppError::State(format!(
                "the OS credential store rejected the delete: {error}"
            ))
        })
    }
    #[cfg(not(windows))]
    {
        let _ = name;
        Ok(())
    }
}

/// `fp_` + the first 16 hex of sha256 over a non-secret string built from the
/// provider id and the alias. It identifies a credential without being one, so
/// it is safe for the renderer to display.
fn fingerprint(provider_id: &str, alias: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!("secret://{provider_id}/{alias}").as_bytes());
    let digest = hasher.finalize();
    let hex = super::settings_diagnostics::hex(&digest);
    format!("fp_{}", &hex[..16])
}

// ---------------------------------------------------------------------------
// AppCore
// ---------------------------------------------------------------------------

impl AppCore {
    /// `<workspace>/config/router.json`, where `AppCore::router_config_path`
    /// (host.rs:235-245) looks before it spawns the router sidecar.
    pub(super) fn router_config_path_v1(&self) -> Result<PathBuf, AppError> {
        let workspace = self
            .settings
            .workspace_root
            .as_ref()
            .ok_or_else(|| AppError::State("select a workspace first".to_string()))?;
        Ok(Path::new(workspace).join("config").join("router.json"))
    }

    fn read_router_config_value(&self) -> Result<Value, AppError> {
        let path = self.router_config_path_v1()?;
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(json!({})),
            Err(error) => return Err(AppError::Io(error)),
        };
        let value: Value = serde_json::from_str(&text)
            .map_err(|error| invalid(format!("{} is not valid JSON: {error}", path.display())))?;
        if !value.is_object() {
            return Err(invalid(format!(
                "{} must hold a JSON object",
                path.display()
            )));
        }
        Ok(value)
    }

    fn write_router_config_value(&self, root: &Value) -> Result<(), AppError> {
        let path = self.router_config_path_v1()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let encoded = serde_json::to_string_pretty(root)
            .map_err(|error| AppError::State(error.to_string()))?;
        fs::write(&path, encoded)?;
        Ok(())
    }

    fn router_config_mtime_millis(&self) -> u64 {
        self.router_config_path_v1()
            .ok()
            .and_then(|path| fs::metadata(path).ok())
            .and_then(|metadata| metadata.modified().ok())
            .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
            .map(|elapsed| elapsed.as_millis() as u64)
            .unwrap_or(0)
    }

    fn provider_summary(&self, provider_id: &str, model_count: usize) -> ProviderSummaryDto {
        let label = catalog_provider(provider_id)
            .map(|(display_name, _)| display_name)
            .unwrap_or_else(|| provider_id.to_string());
        ProviderSummaryDto {
            id: provider_id.to_string(),
            label,
            kind: provider_kind(provider_id).to_string(),
            enabled: true,
            health: "unknown".to_string(),
            model_count,
            requests_24h: 0,
            cost_24h_usd: None,
            last_used_at: None,
        }
    }

    fn model_view(provider_id: &str, layer: &Value) -> ProviderModelDto {
        let raw = layer
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let resolved = resolve_model_view(raw);
        let (id, label, context_window) = match resolved {
            Some(view) => (view.id, view.label, view.context_window),
            None => {
                let fallback = raw.to_string();
                (fallback.clone(), fallback, None)
            }
        };
        ProviderModelDto {
            id,
            provider_id: provider_id.to_string(),
            label,
            context_window,
            available: true,
            requests: None,
            tokens: None,
            cost_usd: None,
            latency_p50_ms: None,
            errors: None,
            last_used_at: None,
        }
    }

    fn credential_summaries(
        &self,
        root: &Value,
        provider_id: Option<&str>,
    ) -> Result<Vec<CredentialSummaryDto>, AppError> {
        let created_at = self.router_config_mtime_millis();
        let mut summaries = Vec::new();
        for layer in credential_layers(root)? {
            let provider = layer
                .get("provider_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if provider_id.is_some_and(|filter| filter != provider) {
                continue;
            }
            let alias = layer
                .get("credential_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if alias.is_empty() {
                return Err(invalid("a credential layer is missing `credential_id`"));
            }
            let enabled = layer
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let state = if !enabled {
                "disabled"
            } else if credential_present(alias) == Some(true) {
                "healthy"
            } else {
                "missing"
            };
            summaries.push(CredentialSummaryDto {
                id: alias.to_string(),
                provider_id: provider.to_string(),
                alias: alias.to_string(),
                state: state.to_string(),
                created_at,
                last_used_at: None,
                fingerprint: fingerprint(provider, alias),
            });
        }
        Ok(summaries)
    }

    /// Every provider identity declared in the workspace router config, in
    /// declaration order. Telemetry the branch cannot measure reads unknown/0
    /// (see the module docs); branch 05 owns the real numbers.
    pub fn router_providers_v1(&self) -> Result<Vec<ProviderSummaryDto>, AppError> {
        let root = self.read_router_config_value()?;
        let layers = provider_layers(&root)?;
        let mut identities: Vec<String> = Vec::new();
        let mut counts: Vec<(String, usize)> = Vec::new();
        for layer in &layers {
            let id = layer_identity(layer)?;
            match counts.iter_mut().find(|(candidate, _)| *candidate == id) {
                Some((_, count)) => *count += 1,
                None => {
                    identities.push(id.clone());
                    counts.push((id, 1));
                }
            }
        }
        Ok(identities
            .into_iter()
            .map(|id| {
                let count = counts
                    .iter()
                    .find(|(candidate, _)| *candidate == id)
                    .map(|(_, count)| *count)
                    .unwrap_or(0);
                self.provider_summary(&id, count)
            })
            .collect())
    }

    pub fn router_provider_v1(&self, provider_id: &str) -> Result<ProviderDetailDto, AppError> {
        let provider_id = provider_id.trim();
        let root = self.read_router_config_value()?;
        let layers = provider_layers(&root)?;
        let matching: Vec<&Value> = layers
            .iter()
            .filter(|layer| identity_of(layer).as_deref() == Some(provider_id))
            .collect();
        if matching.is_empty() {
            return Err(not_found(&format!("provider `{provider_id}`")));
        }
        let provider = self.provider_summary(provider_id, matching.len());
        let models = matching
            .iter()
            .map(|layer| Self::model_view(provider_id, layer))
            .collect();
        let credentials = self.credential_summaries(&root, Some(provider_id))?;
        Ok(ProviderDetailDto {
            provider,
            models,
            credentials,
            quota: None,
            health_entry: None,
        })
    }

    /// Every configured provider instance is one model (`ProviderLayer.model`).
    /// `providerId` filters; an unknown filter yields an empty list, matching
    /// the renderer's filter semantics.
    pub fn router_models_v1(
        &self,
        provider_id: Option<&str>,
    ) -> Result<Vec<ProviderModelDto>, AppError> {
        let root = self.read_router_config_value()?;
        let mut models = Vec::new();
        for layer in provider_layers(&root)? {
            let id = layer_identity(&layer)?;
            if provider_id.is_some_and(|filter| filter != id) {
                continue;
            }
            models.push(Self::model_view(&id, &layer));
        }
        Ok(models)
    }

    pub fn router_credentials_v1(
        &self,
        provider_id: Option<&str>,
    ) -> Result<Vec<CredentialSummaryDto>, AppError> {
        let root = self.read_router_config_value()?;
        self.credential_summaries(&root, provider_id)
    }

    /// Upsert one provider identity. The model comes from the catalog for a
    /// known provider, else from the app's selected model — the production
    /// `ProviderLayer.model` is required, so a provider with neither is
    /// rejected rather than saved as a config the sidecar cannot load.
    pub fn router_provider_save_v1(
        &mut self,
        request: &ProviderSaveQuery,
    ) -> Result<ProviderDetailDto, AppError> {
        let provider_id = validate_provider_id(&request.provider_id)?;
        if request.label.trim().is_empty() {
            return Err(invalid("a provider label must not be blank"));
        }
        let protocol = protocol_for_kind(request.kind.trim())?;
        if !request.enabled {
            return Err(invalid(
                "the router configuration has no disable switch; remove the provider instead \
                 of saving it disabled",
            ));
        }
        let endpoint = self.resolve_endpoint(request.kind.trim(), request.endpoint.trim())?;
        let model = self.resolve_provider_model(&provider_id)?;

        let mut root = self.read_router_config_value()?;
        let mut layers = provider_layers(&root)?;
        let reference = json!({ "credential_ref": format!("secret://{provider_id}") });
        let owned = json!({
            "id": provider_id.clone(),
            "provider": provider_id.clone(),
            "protocol": protocol,
            "endpoint": endpoint,
            "model": model,
        });
        match layers
            .iter_mut()
            .find(|layer| identity_of(layer).as_deref() == Some(provider_id.as_str()))
        {
            Some(existing) => {
                // Operator-declared reference (env://, a shared secret name) is
                // kept; only a layer without one gets the legacy default.
                if existing
                    .get("credential_ref")
                    .and_then(Value::as_str)
                    .is_none()
                {
                    merge_owned_fields(existing, &reference);
                }
                merge_owned_fields(existing, &owned);
            }
            None => {
                let mut layer = owned;
                merge_owned_fields(&mut layer, &reference);
                layers.push(layer);
            }
        }
        root["providers"] = Value::Array(layers);
        self.write_router_config_value(&root)?;
        self.router_provider_v1(&provider_id)
    }

    fn resolve_endpoint(&self, kind: &str, endpoint: &str) -> Result<String, AppError> {
        if !endpoint.is_empty() {
            if !(endpoint.starts_with("http://") || endpoint.starts_with("https://")) {
                return Err(invalid(format!(
                    "endpoint must be an http(s) URL (got {endpoint})"
                )));
            }
            return Ok(endpoint.to_string());
        }
        if kind == "openrouter" {
            return Ok(DEFAULT_OPENROUTER_ENDPOINT.to_string());
        }
        Err(invalid(format!(
            "kind `{kind}` needs an explicit endpoint; a blank one would silently point the \
             provider at the catalog default"
        )))
    }

    fn resolve_provider_model(&self, provider_id: &str) -> Result<String, AppError> {
        if let Some(record) = StaticModelCatalog::builtin()
            .models()
            .iter()
            .find(|model| model.provider_id == provider_id)
        {
            return Ok(record.model_id.clone());
        }
        let selected = self.settings.model.trim();
        if selected.is_empty() {
            return Err(invalid(format!(
                "provider `{provider_id}` has no model in the static catalog and the app has no \
                 selected model to fall back to"
            )));
        }
        Ok(selected.to_string())
    }

    /// Remove every instance and credential layer of one provider identity.
    /// The last provider cannot be removed: the sidecar requires at least one
    /// (`production.rs:219-223`). An unknown id is `Ok(false)`, not an error —
    /// the renderer treats removal as idempotent.
    pub fn router_provider_remove_v1(&mut self, provider_id: &str) -> Result<bool, AppError> {
        let provider_id = provider_id.trim();
        let mut root = self.read_router_config_value()?;
        let layers = provider_layers(&root)?;
        if !layers
            .iter()
            .any(|layer| identity_of(layer).as_deref() == Some(provider_id))
        {
            return Ok(false);
        }
        let remaining: Vec<Value> = layers
            .into_iter()
            .filter(|layer| identity_of(layer).as_deref() != Some(provider_id))
            .collect();
        if remaining.is_empty() {
            return Err(invalid(
                "cannot remove the only provider: the router requires at least one provider \
                 instance",
            ));
        }
        let mut credentials = credential_layers(&root)?;
        let removed: Vec<String> = credentials
            .iter()
            .filter(|layer| layer.get("provider_id").and_then(Value::as_str) == Some(provider_id))
            .filter_map(|layer| {
                layer
                    .get("credential_id")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .collect();
        credentials
            .retain(|layer| layer.get("provider_id").and_then(Value::as_str) != Some(provider_id));
        root["providers"] = Value::Array(remaining);
        if root.get("credentials").is_some() {
            root["credentials"] = Value::Array(credentials);
        }
        self.write_router_config_value(&root)?;
        // The references are gone; the orphaned OS values are best-effort
        // cleanup and never fail the removal that already landed.
        for alias in removed {
            let _ = credential_delete(&alias);
        }
        Ok(true)
    }

    /// Mark one provider as the dispatch target. The production schema has no
    /// "selected" key; the first instance *is* the default
    /// (`production.rs:913`), so selection is order.
    pub fn router_provider_select_v1(&mut self, provider_id: &str) -> Result<bool, AppError> {
        let provider_id = provider_id.trim();
        let mut root = self.read_router_config_value()?;
        let layers = provider_layers(&root)?;
        if !layers
            .iter()
            .any(|layer| identity_of(layer).as_deref() == Some(provider_id))
        {
            return Err(not_found(&format!("provider `{provider_id}`")));
        }
        let (chosen, rest): (Vec<Value>, Vec<Value>) = layers
            .into_iter()
            .partition(|layer| identity_of(layer).as_deref() == Some(provider_id));
        let mut ordered = chosen;
        ordered.extend(rest);
        root["providers"] = Value::Array(ordered);
        self.write_router_config_value(&root)?;
        Ok(true)
    }

    /// Time a TCP connect to the provider endpoint. This is the only "test
    /// connection" possible without a provider client: it proves the host is
    /// reachable and how far away it is, and proves nothing about the key, the
    /// model or the API. The message says so verbatim.
    pub fn router_provider_probe_v1(
        &self,
        provider_id: &str,
    ) -> Result<ProviderHealthEntryDto, AppError> {
        let provider_id = provider_id.trim();
        let root = self.read_router_config_value()?;
        let layers = provider_layers(&root)?;
        let layer = layers
            .iter()
            .find(|layer| identity_of(layer).as_deref() == Some(provider_id))
            .ok_or_else(|| not_found(&format!("provider `{provider_id}`")))?;
        let label = self.provider_summary(provider_id, 0).label;
        let endpoint = layer
            .get("endpoint")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| catalog_provider(provider_id).and_then(|(_, endpoint)| endpoint))
            .unwrap_or_default();
        let checked_at = now_millis();
        let entry = |health: &str, latency_ms: Option<u64>, message: Option<String>| {
            ProviderHealthEntryDto {
                provider_id: provider_id.to_string(),
                label: label.clone(),
                health: health.to_string(),
                checked_at,
                latency_ms,
                message,
            }
        };
        if endpoint.trim().is_empty() {
            return Ok(entry(
                "unknown",
                None,
                Some("no base URL configured for this provider".to_string()),
            ));
        }
        match super::settings_diagnostics::tcp_probe(&endpoint) {
            Ok(Some(latency_ms)) => Ok(entry(
                "healthy",
                Some(latency_ms),
                Some(format!(
                    "TCP connect to {endpoint} took {latency_ms}ms; this is not an API round trip \
                     and says nothing about the key"
                )),
            )),
            Ok(None) => Ok(entry(
                "offline",
                None,
                Some(format!(
                    "no TCP connection to {endpoint} within 250ms (DNS failure or refused)"
                )),
            )),
            Err(error) => Ok(entry(
                "offline",
                None,
                Some(format!("probe failed: {error}")),
            )),
        }
    }

    /// Store one credential value in the OS store and add/update its
    /// `secret://<alias>` reference. The value is written before the config so
    /// a reference can never claim a secret the store does not hold.
    pub fn router_credential_save_v1(
        &mut self,
        request: &CredentialSaveQuery,
    ) -> Result<CredentialSummaryDto, AppError> {
        let provider_id = validate_provider_id(&request.provider_id)?;
        let alias = validate_alias(&request.alias)?;
        if request.secret.trim().is_empty() {
            return Err(invalid("a credential must not be blank"));
        }
        let mut root = self.read_router_config_value()?;
        let layers = provider_layers(&root)?;
        if !layers
            .iter()
            .any(|layer| identity_of(layer).as_deref() == Some(provider_id.as_str()))
        {
            return Err(not_found(&format!("provider `{provider_id}`")));
        }
        let mut credentials = credential_layers(&root)?;
        // credential ids are globally unique in the production validator
        // (production.rs:267-275), so the same alias may not appear twice.
        if credentials.iter().any(|layer| {
            layer.get("credential_id").and_then(Value::as_str) == Some(alias.as_str())
                && layer.get("provider_id").and_then(Value::as_str) != Some(provider_id.as_str())
        }) {
            return Err(invalid(format!(
                "credential id `{alias}` is already used by another provider"
            )));
        }
        credential_put(&alias, &request.secret)?;
        let owned = json!({
            "credential_id": alias.clone(),
            "secret_ref": format!("secret://{alias}"),
            "provider_id": provider_id.clone(),
            "quota_group": provider_id.clone(),
            "enabled": true,
        });
        match credentials.iter_mut().find(|layer| {
            layer.get("credential_id").and_then(Value::as_str) == Some(alias.as_str())
                && layer.get("provider_id").and_then(Value::as_str) == Some(provider_id.as_str())
        }) {
            Some(existing) => merge_owned_fields(existing, &owned),
            None => credentials.push(owned),
        }
        root["credentials"] = Value::Array(credentials);
        self.write_router_config_value(&root)?;
        let summary = self
            .credential_summaries(&root, Some(&provider_id))?
            .into_iter()
            .find(|summary| summary.alias == alias)
            .ok_or_else(|| {
                AppError::State("the saved credential disappeared from the config".to_string())
            })?;
        Ok(summary)
    }

    /// Remove a credential reference and its OS value. Unknown ids are
    /// `Ok(false)`; the store delete is idempotent (`CredDeleteW` maps
    /// ERROR_NOT_FOUND to success). The value is deleted before the reference
    /// so a failed delete cannot leave a reference that still resolves.
    pub fn router_credential_delete_v1(
        &mut self,
        provider_id: &str,
        credential_id: &str,
    ) -> Result<bool, AppError> {
        let provider_id = provider_id.trim();
        let credential_id = credential_id.trim();
        let mut root = self.read_router_config_value()?;
        let mut credentials = credential_layers(&root)?;
        let found = credentials.iter().any(|layer| {
            layer.get("provider_id").and_then(Value::as_str) == Some(provider_id)
                && layer.get("credential_id").and_then(Value::as_str) == Some(credential_id)
        });
        if !found {
            return Ok(false);
        }
        credential_delete(credential_id)?;
        credentials.retain(|layer| {
            !(layer.get("provider_id").and_then(Value::as_str) == Some(provider_id)
                && layer.get("credential_id").and_then(Value::as_str) == Some(credential_id))
        });
        root["credentials"] = Value::Array(credentials);
        self.write_router_config_value(&root)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests;
