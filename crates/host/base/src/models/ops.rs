//! Nghiệp vụ `models/*`, `providers/*`, `credentials/*` và `ollama/*`.
//! Handler v3 và v4 cùng gọi các hàm này; lớp thấp nhất cần là [`Models`].

use std::collections::HashSet;

use futures_util::StreamExt;
use serde_json::json;
use windagent_agent_api::wire::WireCode as _;
use windagent_audit::{AuditKind, AuditRecord};
use windagent_gateway_api::{
    ApiCallLogEntry, ApiCallSource, AuthKind, CatalogChanged, CredentialChanged, CredentialStatus,
    ModelCatalogEntry, Protocol, ProviderInfo, ProvidersTestResult, UsageRecorded,
};
use windagent_gateway_api::{
    CODEX_PROVIDER_ID, CatalogError, CredentialPromptState, OllamaPull, Provider,
};
pub use windagent_gateway_api::{KEY_ONLY_CREDENTIALS, PromptOutcome};
use windagent_types::{CallId, ErrorCode, ModelId, ModelRef, ProviderId};

use super::Models;

fn safe(value: u64) -> windagent_types::SafeU64 {
    windagent_types::SafeU64::saturating(value)
}

pub fn catalog_error(error: CatalogError) -> ErrorCode {
    match error {
        CatalogError::Provider(windagent_gateway_api::GatewayError::Service(_)) => {
            ErrorCode::ServiceUnavailable
        }
        CatalogError::Provider(error) => error.error_code(),
        CatalogError::Invalid(_) => ErrorCode::InvalidParams,
        CatalogError::Io(_) => ErrorCode::Internal,
    }
}

/// Provider fields accepted by `providers/upsert`, independent of wire types.
pub struct UpsertProvider {
    pub id: ProviderId,
    pub name: String,
    pub protocol: Protocol,
    pub protocols: Vec<Protocol>,
    pub base_url: String,
    pub auth: AuthKind,
}

pub async fn list(models: &Models) -> Vec<ModelCatalogEntry> {
    models
        .gateway
        .list_async()
        .await
        .into_iter()
        .map(|entry| ModelCatalogEntry {
            provider_id: entry.provider_id,
            model_id: entry.model_id,
            display_name: entry.display_name,
            protocol: entry.protocol,
            context_window: entry.context_window.map(safe),
            max_output_tokens: entry.max_output_tokens.map(safe),
            supports_tools: entry.supports_tools,
            supports_reasoning: entry.supports_reasoning,
            has_key: entry.has_key,
            free: entry.free,
            local: entry.local,
            price: entry.price,
            health: entry.health,
            vram_mib: entry.vram_mib.map(safe),
            rate_limit: entry.rate_limit,
        })
        .collect()
}

/// Fetches the catalogue of one provider or of all. Models that were on stay
/// on; free models that the refresh would turn on start switched off.
pub async fn refresh(models: &Models, provider_id: Option<&ProviderId>) -> Result<u64, ErrorCode> {
    let before = switched_on_free(models);
    let outcome = fetch_catalog(models, provider_id).await;
    let found: Vec<ModelRef> = switched_on_free(models)
        .difference(&before)
        .map(|(provider_id, model_id)| ModelRef {
            provider_id: provider_id.clone(),
            model_id: model_id.clone(),
        })
        .collect();
    if !found.is_empty() {
        models
            .update_model_settings(|settings| settings.disabled_models.extend(found))
            .await?;
    }
    let refreshed_count = outcome?;
    models.events.emit(CatalogChanged).await;
    Ok(refreshed_count)
}

/// Free remote models whose own switch is on. Local models and those of a
/// signed-in subscription are not part of the rule above.
fn switched_on_free(models: &Models) -> HashSet<(ProviderId, ModelId)> {
    models
        .gateway
        .list()
        .into_iter()
        .filter(|entry| {
            entry.free
                && !entry.local
                && entry.provider_id.as_str() != CODEX_PROVIDER_ID
                && models
                    .gateway
                    .is_model_switched_on(&entry.provider_id, &entry.model_id)
        })
        .map(|entry| (entry.provider_id, entry.model_id))
        .collect()
}

async fn fetch_catalog(
    models: &Models,
    provider_id: Option<&ProviderId>,
) -> Result<u64, ErrorCode> {
    let refreshed_count = match provider_id {
        Some(provider_id) => {
            let protocol = provider_primary_protocol(models, provider_id);
            let started_ms = windagent_clock::now_ms().max(0) as u64;
            let outcome = models.gateway.refresh(provider_id).await;
            let ended_ms = windagent_clock::now_ms().max(0) as u64;
            record_catalog_call(
                models,
                provider_id,
                protocol,
                started_ms,
                ended_ms,
                &outcome,
            )
            .await;
            outcome.map_err(catalog_error)?
        }
        None => {
            let mut total = 0u64;
            for provider in models.gateway.providers() {
                // A general catalog refresh must not initialize a new Codex
                // profile or report an auth failure for an unused subscription.
                if provider.id.as_str() == CODEX_PROVIDER_ID
                    && !models.gateway.codex_signed_in().await
                {
                    continue;
                }
                let started_ms = windagent_clock::now_ms().max(0) as u64;
                let outcome = models.gateway.refresh(&provider.id).await;
                let ended_ms = windagent_clock::now_ms().max(0) as u64;
                record_catalog_call(
                    models,
                    &provider.id,
                    Some(provider.protocol),
                    started_ms,
                    ended_ms,
                    &outcome,
                )
                .await;
                match outcome {
                    Ok(count) => total = total.saturating_add(count),
                    Err(error) => {
                        models.log.log(
                            "models_refresh_failed",
                            json!({ "provider": provider.id.as_str(), "error": error.to_string() }),
                        );
                    }
                }
            }
            total
        }
    };
    Ok(refreshed_count)
}

fn provider_primary_protocol(models: &Models, provider_id: &ProviderId) -> Option<Protocol> {
    models
        .gateway
        .providers()
        .into_iter()
        .find(|entry| &entry.id == provider_id)
        .map(|entry| entry.protocol)
}

async fn record_catalog_call(
    models: &Models,
    provider_id: &ProviderId,
    protocol: Option<Protocol>,
    started_ms: u64,
    ended_ms: u64,
    outcome: &Result<u64, CatalogError>,
) {
    let call_id = CallId::from(format!("catalog-{}", uuid::Uuid::new_v4()));
    let (ok, error_code, error) = match outcome {
        Ok(_) => (true, None, None),
        Err(CatalogError::Provider(err)) => (
            false,
            Some(err.error_code().as_str().to_string()),
            Some(err.detailed_message_vi()),
        ),
        Err(CatalogError::Invalid(msg)) => {
            (false, Some("invalid_params".to_string()), Some(msg.clone()))
        }
        Err(CatalogError::Io(msg)) => (false, Some("internal".to_string()), Some(msg.clone())),
    };
    let entry = ApiCallLogEntry {
        call_id: call_id.clone(),
        provider_id: provider_id.clone(),
        model_id: ModelId::from(""),
        protocol,
        source: ApiCallSource::Catalog,
        session_id: None,
        turn_id: None,
        started_ms: safe(started_ms),
        ended_ms: Some(safe(ended_ms)),
        duration_ms: Some(safe(ended_ms.saturating_sub(started_ms))),
        first_byte_ms: None,
        input_tokens: None,
        output_tokens: None,
        reasoning_tokens: None,
        cache_tokens: None,
        cost_usd: None,
        ok,
        error_code,
        error,
    };
    models.record_api_call(entry.clone());
    models.persist_host_call(&entry).await;
    models
        .events
        .emit(UsageRecorded {
            call_id,
            is_final: true,
        })
        .await;
}

pub fn providers_list(models: &Models) -> Vec<ProviderInfo> {
    let builtins: std::collections::HashSet<String> = Provider::builtins()
        .into_iter()
        .map(|provider| provider.id.as_str().to_string())
        .collect();
    models
        .gateway
        .providers()
        .into_iter()
        .map(|provider| {
            let protocols = provider.supported_protocols();
            ProviderInfo {
                builtin: builtins.contains(provider.id.as_str()),
                id: provider.id,
                name: provider.name,
                protocol: provider.protocol,
                protocols,
                base_url: provider.base_url,
                auth: provider.auth,
            }
        })
        .collect()
}

pub async fn upsert_provider(models: &Models, input: UpsertProvider) -> Result<(), ErrorCode> {
    if input.name.trim().is_empty() || input.base_url.trim().is_empty() {
        return Err(ErrorCode::InvalidParams);
    }
    let protocols = Provider::normalize_protocols(input.protocol, &input.protocols);
    models
        .gateway
        .upsert_provider(Provider {
            id: input.id,
            name: input.name,
            protocol: input.protocol,
            protocols,
            base_url: input.base_url,
            auth: input.auth,
            include_usage: true,
            reasoning_replay: None,
        })
        .await
        .map_err(catalog_error)?;
    models.events.emit(CatalogChanged).await;
    Ok(())
}

pub async fn remove_provider(models: &Models, provider_id: &ProviderId) -> Result<(), ErrorCode> {
    let (key_cleaned, cleanup_error, snapshot) = models
        .gateway
        .service
        .remove_provider(provider_id.clone())
        .await
        .map_err(catalog_error)?;
    models.gateway.accept(snapshot);
    models.provider_probes.remove(provider_id);
    if let Some(error) = cleanup_error {
        models.log.log(
            "provider_remove_credential_cleanup_failed",
            json!({ "provider": provider_id.as_str(), "error": error }),
        );
    }
    if key_cleaned {
        let _ = models.audit.append(AuditRecord::new(
            AuditKind::Credential,
            json!({
                "provider_id": provider_id.as_str(),
                "action": "delete",
                "result": "deleted_with_provider",
            }),
        ));
    }
    if key_cleaned {
        notify_credential(models, provider_id, false).await;
    }
    models.events.emit(CatalogChanged).await;
    Ok(())
}

pub async fn test_provider(
    models: &Models,
    provider_id: &ProviderId,
) -> Result<ProvidersTestResult, ErrorCode> {
    if !credential_known(models, provider_id) {
        return Err(ErrorCode::NotFound);
    }
    let started_ms = windagent_clock::now_ms().max(0) as u64;
    let protocol = provider_primary_protocol(models, provider_id);
    let (result, error_detail) = models
        .gateway
        .service
        .test_provider(provider_id.clone())
        .await
        .map_err(|error| error.code)?;
    models.record_provider_probe(provider_id, &result, error_detail.as_deref());
    let ended_ms = windagent_clock::now_ms().max(0) as u64;
    let call_id = CallId::from(format!("probe-{}", uuid::Uuid::new_v4()));
    let entry = ApiCallLogEntry {
        call_id: call_id.clone(),
        provider_id: provider_id.clone(),
        model_id: ModelId::from(""),
        protocol,
        source: ApiCallSource::Probe,
        session_id: None,
        turn_id: None,
        started_ms: safe(started_ms),
        ended_ms: Some(safe(ended_ms)),
        duration_ms: result
            .latency_ms
            .or_else(|| Some(safe(ended_ms.saturating_sub(started_ms)))),
        first_byte_ms: None,
        input_tokens: None,
        output_tokens: None,
        reasoning_tokens: None,
        cache_tokens: None,
        cost_usd: None,
        ok: result.ok,
        error_code: result.error_code.clone(),
        error: error_detail,
    };
    models.record_api_call(entry.clone());
    models.persist_host_call(&entry).await;
    models
        .events
        .emit(UsageRecorded {
            call_id,
            is_final: true,
        })
        .await;
    Ok(result)
}

/// `pulled` hears how far the download is.
pub async fn pull_ollama(
    models: &Models,
    model: &str,
    pulled: impl Fn(&OllamaPull) + Send,
) -> Result<(), ErrorCode> {
    let model = model.trim();
    if model.is_empty() {
        return Err(ErrorCode::InvalidParams);
    }
    let mut progress = models.gateway.service.ollama_pull(model.to_owned());
    loop {
        tokio::select! {
            () = models.shutdown.cancelled() => return Err(ErrorCode::Cancelled),
            item = progress.next() => match item {
                None => break,
                Some(Ok(item)) => {
                    pulled(&item);
                    models.events.emit(item).await;
                }
                Some(Err(error)) => return Err(error.error_code()),
            }
        }
    }
    models.events.emit(CatalogChanged).await;
    Ok(())
}

fn provider_known(models: &Models, provider: &ProviderId) -> bool {
    models
        .gateway
        .providers()
        .into_iter()
        .any(|entry| &entry.id == provider)
}

fn credential_known(models: &Models, provider: &ProviderId) -> bool {
    provider_known(models, provider)
        || KEY_ONLY_CREDENTIALS
            .iter()
            .any(|name| provider.as_str() == *name)
}

fn audit_credential_prompt(
    models: &Models,
    provider_id: &ProviderId,
    result: &str,
    error_code: Option<&str>,
) -> Result<(), ErrorCode> {
    models
        .audit
        .append(AuditRecord::new(
            AuditKind::Credential,
            json!({
                "provider_id": provider_id.as_str(),
                "action": "prompt",
                "result": result,
                "error_code": error_code,
            }),
        ))
        .map_err(|_| ErrorCode::Internal)
}

async fn notify_credential(models: &Models, provider_id: &ProviderId, has_key: bool) {
    models
        .events
        .emit(CredentialChanged {
            provider_id: provider_id.clone(),
            has_key,
        })
        .await;
}

pub async fn prompt_credential(
    models: &Models,
    provider_id: &ProviderId,
    parent_hwnd: u64,
) -> Result<PromptOutcome, ErrorCode> {
    #[cfg(debug_assertions)]
    type_test_key(models, provider_id).await?;
    let (result, snapshot) = tokio::select! {
        () = models.shutdown.cancelled(), if provider_id.as_str() == CODEX_PROVIDER_ID => return Err(ErrorCode::Cancelled),
        result = models.gateway.service.prompt_credential(provider_id.clone(), parent_hwnd) =>
            result.map_err(|error| error.code)?,
    };
    models.gateway.accept(snapshot);
    let label = match result.state {
        CredentialPromptState::Stored => "stored",
        CredentialPromptState::Cancelled => "cancelled",
        CredentialPromptState::Rejected => "rejected",
    };
    audit_credential_prompt(
        models,
        provider_id,
        label,
        result.outcome.error_code.as_deref(),
    )?;
    if provider_id.as_str() != CODEX_PROVIDER_ID || result.outcome.stored {
        notify_credential(models, provider_id, result.outcome.stored).await;
    }
    if provider_id.as_str() == CODEX_PROVIDER_ID && result.outcome.stored {
        models.events.emit(CatalogChanged).await;
    }
    Ok(result.outcome)
}

/// Tests cannot type into the Windows dialog: the file named by
/// `WINDAGENT_TEST_TYPED_KEY` holds what they would have typed.
#[cfg(debug_assertions)]
async fn type_test_key(models: &Models, provider_id: &ProviderId) -> Result<(), ErrorCode> {
    let typed = std::env::var_os("WINDAGENT_TEST_TYPED_KEY")
        .filter(|_| super::test_credentials_enabled())
        .and_then(|path| std::fs::read_to_string(path).ok());
    if let Some(typed) = typed {
        models
            .gateway
            .set_credential(provider_id.clone(), typed, true)
            .await
            .map_err(|error| error.code)?;
    }
    Ok(())
}

pub async fn delete_credential(models: &Models, provider_id: &ProviderId) -> Result<(), ErrorCode> {
    let snapshot = models
        .gateway
        .service
        .delete_credential(provider_id.clone())
        .await
        .map_err(|error| error.code)?;
    models.gateway.accept(snapshot);
    if provider_id.as_str() == CODEX_PROVIDER_ID {
        models.events.emit(CatalogChanged).await;
    }
    models
        .audit
        .append(AuditRecord::new(
            AuditKind::Credential,
            json!({ "provider_id": provider_id.as_str(), "action": "delete", "result": "deleted" }),
        ))
        .map_err(|_| ErrorCode::Internal)?;
    notify_credential(models, provider_id, false).await;
    Ok(())
}

pub async fn credentials_status(models: &Models) -> Vec<CredentialStatus> {
    models.gateway.codex_signed_in().await;
    models.gateway.credentials()
}
