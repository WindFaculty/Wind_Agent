//! Nghiệp vụ `models/*`, `providers/*`, `credentials/*` và `ollama/*`.
//! Handler v3 và v4 cùng gọi các hàm này; lớp thấp nhất cần là [`Models`].

use std::collections::HashSet;
use std::sync::Arc;

use serde_json::json;
use windagent_agent_api::wire::WireCode as _;
use windagent_audit::{AuditKind, AuditRecord};
use windagent_gateway::{CODEX_PROVIDER_ID, CredentialSource, Provider};
use windagent_gateway_api::{
    ApiCallLogEntry, ApiCallSource, AuthKind, CatalogChanged, CredentialChanged, CredentialStatus,
    ModelCatalogEntry, OllamaPull, Protocol, ProviderInfo, ProvidersTestResult, UsageRecorded,
};
use windagent_types::{CallId, ErrorCode, ModelId, ModelRef, ProviderId};

use super::Models;

/// Keys that belong to search-only backends, not model providers.
/// (`gemini` is a built-in AI provider whose key also powers Gemini search.)
pub(crate) const KEY_ONLY_CREDENTIALS: [&str; 1] = ["exa"];

fn safe(value: u64) -> windagent_types::SafeU64 {
    windagent_types::SafeU64::saturating(value)
}

pub(crate) fn catalog_error(error: windagent_gateway::CatalogError) -> ErrorCode {
    match error {
        windagent_gateway::CatalogError::Provider(error) => error.error_code(),
        windagent_gateway::CatalogError::Invalid(_) => ErrorCode::InvalidParams,
        windagent_gateway::CatalogError::Io(_) => ErrorCode::Internal,
    }
}

/// Provider fields accepted by `providers/upsert`, independent of wire types.
pub(crate) struct UpsertProvider {
    pub id: ProviderId,
    pub name: String,
    pub protocol: Protocol,
    pub protocols: Vec<Protocol>,
    pub base_url: String,
    pub auth: AuthKind,
}

/// Result of `credentials/prompt` in the domain.
pub(crate) struct PromptOutcome {
    pub stored: bool,
    pub error_code: Option<String>,
}

pub(crate) async fn list(models: &Models) -> Vec<ModelCatalogEntry> {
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
pub(crate) async fn refresh(
    models: &Models,
    provider_id: Option<&ProviderId>,
) -> Result<u64, ErrorCode> {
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
            outcome.map_err(catalog_error)? as u64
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
                    Ok(count) => total = total.saturating_add(count as u64),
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
    outcome: &Result<usize, windagent_gateway::CatalogError>,
) {
    let call_id = CallId::from(format!("catalog-{}", uuid::Uuid::new_v4()));
    let (ok, error_code, error) = match outcome {
        Ok(_) => (true, None, None),
        Err(windagent_gateway::CatalogError::Provider(err)) => (
            false,
            Some(err.error_code().as_str().to_string()),
            Some(err.detailed_message_vi()),
        ),
        Err(windagent_gateway::CatalogError::Invalid(msg)) => {
            (false, Some("invalid_params".to_string()), Some(msg.clone()))
        }
        Err(windagent_gateway::CatalogError::Io(msg)) => {
            (false, Some("internal".to_string()), Some(msg.clone()))
        }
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

pub(crate) fn providers_list(models: &Models) -> Vec<ProviderInfo> {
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

pub(crate) async fn upsert_provider(
    models: &Models,
    input: UpsertProvider,
) -> Result<(), ErrorCode> {
    if input.name.trim().is_empty() || input.base_url.trim().is_empty() {
        return Err(ErrorCode::InvalidParams);
    }
    if !crate::models::secure_base_url(&input.base_url) {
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
        .map_err(catalog_error)?;
    models.events.emit(CatalogChanged).await;
    Ok(())
}

pub(crate) async fn remove_provider(
    models: &Models,
    provider_id: &ProviderId,
) -> Result<(), ErrorCode> {
    let had_key = models.credentials.exists(provider_id);
    models
        .gateway
        .remove_provider(provider_id)
        .map_err(catalog_error)?;
    models.provider_probes.remove(provider_id);
    // Clean up any credential stored for the removed custom provider so stale
    // secrets are not left behind in Windows Credential Manager.
    let key_cleaned = if let Some(memory) = &models.test_credentials {
        memory.remove(provider_id);
        had_key
    } else if had_key {
        let target = windagent_platform::cred::target(models.profile, provider_id.as_str());
        match tokio::task::spawn_blocking(move || windagent_platform::cred::delete(&target)).await {
            Ok(Ok(())) => true,
            Ok(Err(error)) => {
                models.log.log(
                    "provider_remove_credential_cleanup_failed",
                    json!({ "provider": provider_id.as_str(), "error": error.to_string() }),
                );
                false
            }
            Err(error) => {
                models.log.log(
                    "provider_remove_credential_cleanup_failed",
                    json!({ "provider": provider_id.as_str(), "error": error.to_string() }),
                );
                false
            }
        }
    } else {
        false
    };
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

pub(crate) async fn test_provider(
    models: &Models,
    provider_id: &ProviderId,
) -> Result<ProvidersTestResult, ErrorCode> {
    if !credential_known(models, provider_id) {
        return Err(ErrorCode::NotFound);
    }
    let started_ms = windagent_clock::now_ms().max(0) as u64;
    let protocol = provider_primary_protocol(models, provider_id);
    let (result, error_detail) = models.gateway.test_provider_detailed(provider_id).await;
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

pub(crate) async fn pull_ollama(models: &Models, model: &str) -> Result<(), ErrorCode> {
    let model = model.trim();
    if model.is_empty() {
        return Err(ErrorCode::InvalidParams);
    }
    models
        .gateway
        .ollama_pull(
            model,
            models.shutdown.child_token(),
            |progress| async move {
                models
                    .events
                    .emit(OllamaPull {
                        model: progress.model,
                        completed: progress.completed,
                        total: progress.total,
                        status: progress.status,
                    })
                    .await;
            },
        )
        .await
        .map_err(|error| error.error_code())?;
    models.events.emit(CatalogChanged).await;
    Ok(())
}

fn provider_display(models: &Models, provider: &ProviderId) -> String {
    models
        .gateway
        .providers()
        .into_iter()
        .find(|entry| &entry.id == provider)
        .map(|entry| entry.name)
        .unwrap_or_else(|| provider.as_str().to_string())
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

fn provider_needs_no_key(models: &Models, provider: &ProviderId) -> bool {
    models
        .gateway
        .providers()
        .into_iter()
        .any(|entry| &entry.id == provider && entry.auth == AuthKind::None)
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

pub(crate) async fn prompt_credential(
    models: &Models,
    provider_id: &ProviderId,
    parent_hwnd: u64,
) -> Result<PromptOutcome, ErrorCode> {
    if !credential_known(models, provider_id) {
        return Err(ErrorCode::NotFound);
    }
    if provider_needs_no_key(models, provider_id) {
        return Err(ErrorCode::InvalidParams);
    }
    if provider_id.as_str() == CODEX_PROVIDER_ID {
        // Keep the headless test host free of GUI side effects. Only the
        // app-server's matched completion and account/read can attest sign-in.
        let open: windagent_extension::mcp::oauth::UrlOpener = if models.test_credentials.is_some()
        {
            Arc::new(|_| Ok(()))
        } else {
            windagent_extension::mcp::oauth::default_url_opener()
        };
        let result = tokio::select! {
            () = models.shutdown.cancelled() => return Err(ErrorCode::Cancelled),
            result = models.gateway.codex_login(open.as_ref()) => result,
        };
        let stored = result.is_ok() || result == Err("codex_catalog");
        audit_credential_prompt(
            models,
            provider_id,
            if stored { "stored" } else { "rejected" },
            result.err(),
        )?;
        if stored {
            notify_credential(models, provider_id, true).await;
            models.events.emit(CatalogChanged).await;
        }
        return Ok(PromptOutcome {
            stored,
            error_code: result.err().map(str::to_owned),
        });
    }
    let target = windagent_platform::cred::target(models.profile, provider_id.as_str());
    let stored = if let Some(memory) = &models.test_credentials {
        // The Windows dialog cannot run headless; tests seed the raw value with
        // `debug/set_test_credential` and this path normalises it.
        memory.read(provider_id).map_err(|_| ErrorCode::Internal)?
    } else {
        let display = provider_display(models, provider_id);
        let prompt_target = target.clone();
        let hwnd = parent_hwnd;
        let outcome = tokio::task::spawn_blocking(move || {
            windagent_platform::cred::prompt(&prompt_target, &display, hwnd as isize)
        })
        .await
        .map_err(|_| ErrorCode::Internal)?
        .map_err(|_| ErrorCode::Internal)?;
        if outcome != windagent_platform::cred::PromptOutcome::Stored {
            audit_credential_prompt(models, provider_id, "cancelled", None)?;
            notify_credential(models, provider_id, false).await;
            return Ok(PromptOutcome {
                stored: false,
                error_code: None,
            });
        }
        windagent_platform::cred::read(&target).map_err(|_| ErrorCode::Internal)?
    };
    let Some(raw) = stored else {
        audit_credential_prompt(models, provider_id, "cancelled", None)?;
        notify_credential(models, provider_id, false).await;
        return Ok(PromptOutcome {
            stored: false,
            error_code: None,
        });
    };

    let result = match windagent_gateway::normalise_key(provider_id.as_str(), raw.as_str()) {
        Ok(trimmed) => {
            if trimmed != raw.as_str() {
                if let Some(memory) = &models.test_credentials {
                    memory.insert(provider_id, &trimmed);
                } else {
                    windagent_platform::cred::write(&target, &trimmed)
                        .map_err(|_| ErrorCode::Internal)?;
                }
            }
            models.gateway.clear_provider_quarantine(provider_id);
            crate::models::register_key(&trimmed);
            PromptOutcome {
                stored: true,
                error_code: None,
            }
        }
        Err(error) => {
            if let Some(memory) = &models.test_credentials {
                memory.remove(provider_id);
            } else {
                windagent_platform::cred::delete(&target).map_err(|_| ErrorCode::Internal)?;
            }
            models.gateway.clear_provider_quarantine(provider_id);
            audit_credential_prompt(models, provider_id, "rejected", Some(error.code()))?;
            notify_credential(models, provider_id, false).await;
            return Ok(PromptOutcome {
                stored: false,
                error_code: Some(error.code().to_string()),
            });
        }
    };
    audit_credential_prompt(models, provider_id, "stored", None)?;
    notify_credential(models, provider_id, true).await;
    Ok(result)
}

pub(crate) async fn delete_credential(
    models: &Models,
    provider_id: &ProviderId,
) -> Result<(), ErrorCode> {
    if provider_id.as_str() == CODEX_PROVIDER_ID {
        models.gateway.codex_logout().await.map_err(catalog_error)?;
        models.events.emit(CatalogChanged).await;
    } else if let Some(memory) = &models.test_credentials {
        memory.remove(provider_id);
    } else {
        let target = windagent_platform::cred::target(models.profile, provider_id.as_str());
        tokio::task::spawn_blocking(move || windagent_platform::cred::delete(&target))
            .await
            .map_err(|_| ErrorCode::Internal)?
            .map_err(|_| ErrorCode::Internal)?;
    }
    models.gateway.clear_provider_quarantine(provider_id);
    models
        .audit
        .append(AuditRecord::new(
            AuditKind::Credential,
            json!({
                "provider_id": provider_id.as_str(),
                "action": "delete",
                "result": "deleted",
            }),
        ))
        .map_err(|_| ErrorCode::Internal)?;
    models
        .events
        .emit(CredentialChanged {
            provider_id: provider_id.clone(),
            has_key: false,
        })
        .await;
    Ok(())
}

pub(crate) async fn credentials_status(models: &Models) -> Vec<CredentialStatus> {
    // Refreshes the answer `has_credential` reads for the Codex account.
    models.gateway.codex_signed_in().await;
    let mut statuses: Vec<CredentialStatus> = models
        .gateway
        .providers()
        .into_iter()
        .map(|provider| CredentialStatus {
            has_key: models.has_credential(&provider),
            provider_id: provider.id,
        })
        .collect();
    for name in KEY_ONLY_CREDENTIALS {
        let provider_id = ProviderId::from(name);
        let has_key = models.credentials.exists(&provider_id);
        statuses.push(CredentialStatus {
            provider_id,
            has_key,
        });
    }
    statuses
}
