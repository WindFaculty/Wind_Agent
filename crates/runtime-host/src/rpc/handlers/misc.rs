//! Catalog, credentials, usage, settings, external agents and blob handlers
//! (API-G3-007..009, F6b settings group).

use std::sync::Arc;

use serde_json::{Value, json};
use windagent_agent::wire::WireCode as _;
use windagent_gateway::{CODEX_PROVIDER_ID, CredentialSource, Provider};
use windagent_protocol::v3::{
    AGENTS_LIST, AgentInfo, AgentsListParams, AgentsListResult, ApiCallLogEntry, ApiCallSource,
    AuthKind, BLOB_READ, BROWSER_OPEN_PROFILE, BROWSER_RESUME, BROWSER_STATUS, BROWSER_STOP,
    BROWSER_TAKEOVER, BUDGETS_STATUS, BlobEncoding, BlobReadParams, BlobReadResult,
    BrowserOpenProfileParams, BrowserOpenProfileResult, BrowserRunParams, BrowserRunResult,
    BrowserStatusParams, BudgetsStatusParams, BudgetsStatusResult, CREDENTIALS_DELETE,
    CREDENTIALS_PROMPT, CREDENTIALS_STATUS, CallId, CredentialStatus, CredentialsDeleteParams,
    CredentialsDeleteResult, CredentialsPromptParams, CredentialsPromptResult,
    CredentialsStatusParams, CredentialsStatusResult, ErrorCode, MODELS_LIST, MODELS_REFRESH,
    ModelId, ModelsListParams, ModelsListResult, ModelsRefreshParams, ModelsRefreshResult,
    OLLAMA_PULL, OLLAMA_STATUS, OllamaPullParams, OllamaPullResult, OllamaStatusParams,
    PROVIDERS_LIST, PROVIDERS_REMOVE, PROVIDERS_TEST, PROVIDERS_UPSERT, Protocol, ProviderId,
    ProviderInfo, ProvidersListParams, ProvidersListResult, ProvidersRemoveParams,
    ProvidersRemoveResult, ProvidersTestParams, ProvidersUpsertParams, ProvidersUpsertResult,
    RpcError, SETTINGS_GET, SETTINGS_UPDATE, SessionId, SettingsGetParams, SettingsGetResult,
    SettingsUpdateParams, SettingsUpdateResult, TurnId, USAGE_CALLS, USAGE_SUMMARY,
    UsageCallsParams, UsageCallsResult, UsageGroup, UsageSummaryParams, UsageSummaryResult,
};
use windagent_store::{AuditKind, AuditRecord, Sha256Hex};

use super::{HandlerResult, HostContext, catalog_error, parse, safe, to_value};
use crate::rpc::Router;

/// Keys that belong to search-only backends, not model providers.
/// (`gemini` is a built-in AI provider whose key also powers Gemini search.)
const KEY_ONLY_CREDENTIALS: [&str; 1] = ["exa"];

pub(crate) fn register_models(router: &mut Router) {
    router.register(MODELS_LIST, "models", |ctx, params| {
        Box::pin(models_list(ctx, params))
    });
    router.register(MODELS_REFRESH, "models", |ctx, params| {
        Box::pin(models_refresh(ctx, params))
    });
    router.register(PROVIDERS_LIST, "models", |ctx, params| {
        Box::pin(providers_list(ctx, params))
    });
    router.register(PROVIDERS_UPSERT, "models", |ctx, params| {
        Box::pin(providers_upsert(ctx, params))
    });
    router.register(PROVIDERS_REMOVE, "models", |ctx, params| {
        Box::pin(providers_remove(ctx, params))
    });
    router.register(PROVIDERS_TEST, "models", |ctx, params| {
        Box::pin(providers_test(ctx, params))
    });
    router.register(OLLAMA_STATUS, "models", |ctx, params| {
        Box::pin(ollama_status(ctx, params))
    });
    router.register(OLLAMA_PULL, "models", |ctx, params| {
        Box::pin(ollama_pull(ctx, params))
    });
}

pub(crate) fn register_credentials(router: &mut Router) {
    router.register(CREDENTIALS_PROMPT, "credentials", |ctx, params| {
        Box::pin(credentials_prompt(ctx, params))
    });
    router.register(CREDENTIALS_DELETE, "credentials", |ctx, params| {
        Box::pin(credentials_delete(ctx, params))
    });
    router.register(CREDENTIALS_STATUS, "credentials", |ctx, params| {
        Box::pin(credentials_status(ctx, params))
    });
}

pub(crate) fn register_usage(router: &mut Router) {
    router.register(USAGE_SUMMARY, "usage", |ctx, params| {
        Box::pin(usage_summary(ctx, params))
    });
    router.register(USAGE_CALLS, "usage", |ctx, params| {
        Box::pin(usage_calls(ctx, params))
    });
    router.register(BUDGETS_STATUS, "usage", |ctx, params| {
        Box::pin(budgets_status(ctx, params))
    });
}

pub(crate) fn register_browser(router: &mut Router) {
    router.register(BROWSER_STATUS, "browser", |ctx, params| {
        Box::pin(browser_status(ctx, params))
    });
    router.register(BROWSER_OPEN_PROFILE, "browser", |ctx, params| {
        Box::pin(browser_open_profile(ctx, params))
    });
    router.register(BROWSER_TAKEOVER, "browser", |ctx, params| {
        Box::pin(browser_takeover(ctx, params))
    });
    router.register(BROWSER_RESUME, "browser", |ctx, params| {
        Box::pin(browser_resume(ctx, params))
    });
    router.register(BROWSER_STOP, "browser", |ctx, params| {
        Box::pin(browser_stop(ctx, params))
    });
}

pub(crate) fn register_settings(router: &mut Router) {
    router.register(SETTINGS_GET, "settings", |ctx, params| {
        Box::pin(settings_get(ctx, params))
    });
    router.register_detailed(SETTINGS_UPDATE, "settings", |ctx, params| {
        Box::pin(settings_update(ctx, params))
    });
}

pub(crate) fn register_agents(router: &mut Router) {
    router.register(AGENTS_LIST, "agents", |ctx, params| {
        Box::pin(agents_list(ctx, params))
    });
}

pub(crate) fn register_blob(router: &mut Router) {
    router.register(BLOB_READ, "blob", |ctx, params| {
        Box::pin(blob_read(ctx, params))
    });
}

async fn models_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: ModelsListParams = parse(params)?;
    let state = ctx.state();
    let models = state
        .gateway
        .list_async()
        .await
        .into_iter()
        .map(|entry| windagent_protocol::v3::ModelCatalogEntry {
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
        .collect();
    to_value(ModelsListResult { models })
}

async fn models_refresh(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ModelsRefreshParams = parse(params)?;
    let state = ctx.state();
    let refreshed_count = match params.provider_id {
        Some(provider_id) => {
            let protocol = provider_primary_protocol(state, &provider_id);
            let started_ms = windagent_store::now_ms().max(0) as u64;
            let outcome = state.gateway.refresh(&provider_id).await;
            let ended_ms = windagent_store::now_ms().max(0) as u64;
            record_catalog_call(
                state,
                &provider_id,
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
            for provider in state.gateway.providers() {
                // A general catalog refresh must not initialize a new Codex
                // profile or report an auth failure for an unused subscription.
                if provider.id.as_str() == CODEX_PROVIDER_ID
                    && !state.gateway.codex_signed_in().await
                {
                    continue;
                }
                let started_ms = windagent_store::now_ms().max(0) as u64;
                let outcome = state.gateway.refresh(&provider.id).await;
                let ended_ms = windagent_store::now_ms().max(0) as u64;
                record_catalog_call(
                    state,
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
                        state.log.log(
                            "models_refresh_failed",
                            json!({ "provider": provider.id.as_str(), "error": error.to_string() }),
                        );
                    }
                }
            }
            total
        }
    };
    if let Some(notifier) = state.notifier() {
        notifier
            .notify_host(windagent_protocol::v3::HostUpdate::CatalogChanged)
            .await;
    }
    to_value(ModelsRefreshResult {
        models: safe(refreshed_count),
    })
}

fn provider_primary_protocol(
    state: &crate::state::HostState,
    provider_id: &ProviderId,
) -> Option<Protocol> {
    state
        .gateway
        .providers()
        .into_iter()
        .find(|entry| &entry.id == provider_id)
        .map(|entry| entry.protocol)
}

async fn record_catalog_call(
    state: &crate::state::HostState,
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
    state.record_api_call(ApiCallLogEntry {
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
    });
    if let Some(notifier) = state.notifier() {
        notifier
            .notify_host(windagent_protocol::v3::HostUpdate::UsageRecorded { call_id })
            .await;
    }
}

async fn providers_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: ProvidersListParams = parse(params)?;
    let state = ctx.state();
    let builtins: std::collections::HashSet<String> = Provider::builtins()
        .into_iter()
        .map(|provider| provider.id.as_str().to_string())
        .collect();
    let providers = state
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
        .collect();
    to_value(ProvidersListResult { providers })
}

async fn providers_upsert(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ProvidersUpsertParams = parse(params)?;
    let state = ctx.state();
    if params.name.trim().is_empty() || params.base_url.trim().is_empty() {
        return Err(ErrorCode::InvalidParams);
    }
    if !crate::state::secure_base_url(&params.base_url) {
        return Err(ErrorCode::InvalidParams);
    }
    let protocols = Provider::normalize_protocols(params.protocol, &params.protocols);
    state
        .gateway
        .upsert_provider(Provider {
            id: params.id,
            name: params.name,
            protocol: params.protocol,
            protocols,
            base_url: params.base_url,
            auth: params.auth,
            include_usage: true,
            reasoning_replay: None,
        })
        .map_err(catalog_error)?;
    if let Some(notifier) = state.notifier() {
        notifier
            .notify_host(windagent_protocol::v3::HostUpdate::CatalogChanged)
            .await;
    }
    to_value(ProvidersUpsertResult {})
}

async fn providers_remove(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ProvidersRemoveParams = parse(params)?;
    let state = ctx.state();
    let had_key = state.credentials.exists(&params.id);
    state
        .gateway
        .remove_provider(&params.id)
        .map_err(catalog_error)?;
    state.provider_probes.remove(&params.id);
    // Clean up any credential stored for the removed custom provider so stale
    // secrets are not left behind in Windows Credential Manager.
    let key_cleaned = if let Some(memory) = &state.test_credentials {
        memory.remove(&params.id);
        had_key
    } else if had_key {
        let target = windagent_platform::cred::target(state.profile, params.id.as_str());
        match tokio::task::spawn_blocking(move || windagent_platform::cred::delete(&target)).await {
            Ok(Ok(())) => true,
            Ok(Err(error)) => {
                state.log.log(
                    "provider_remove_credential_cleanup_failed",
                    json!({ "provider": params.id.as_str(), "error": error.to_string() }),
                );
                false
            }
            Err(error) => {
                state.log.log(
                    "provider_remove_credential_cleanup_failed",
                    json!({ "provider": params.id.as_str(), "error": error.to_string() }),
                );
                false
            }
        }
    } else {
        false
    };
    if key_cleaned {
        let _ = state.audit.append(AuditRecord::new(
            AuditKind::Credential,
            json!({
                "provider_id": params.id.as_str(),
                "action": "delete",
                "result": "deleted_with_provider",
            }),
        ));
    }
    if let Some(notifier) = state.notifier() {
        if key_cleaned {
            notifier
                .notify_host(windagent_protocol::v3::HostUpdate::CredentialChanged {
                    provider_id: params.id.clone(),
                    has_key: false,
                })
                .await;
        }
        notifier
            .notify_host(windagent_protocol::v3::HostUpdate::CatalogChanged)
            .await;
    }
    to_value(ProvidersRemoveResult {})
}

async fn providers_test(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ProvidersTestParams = parse(params)?;
    if !credential_known(&ctx, &params.provider_id) {
        return Err(ErrorCode::NotFound);
    }
    let state = ctx.state();
    let started_ms = windagent_store::now_ms().max(0) as u64;
    let protocol = provider_primary_protocol(state, &params.provider_id);
    let (result, error_detail) = state
        .gateway
        .test_provider_detailed(&params.provider_id)
        .await;
    state.record_provider_probe(&params.provider_id, &result, error_detail.as_deref());
    let ended_ms = windagent_store::now_ms().max(0) as u64;
    let call_id = CallId::from(format!("probe-{}", uuid::Uuid::new_v4()));
    state.record_api_call(ApiCallLogEntry {
        call_id: call_id.clone(),
        provider_id: params.provider_id.clone(),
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
    });
    if let Some(notifier) = state.notifier() {
        notifier
            .notify_host(windagent_protocol::v3::HostUpdate::UsageRecorded { call_id })
            .await;
    }
    to_value(result)
}

async fn ollama_status(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: OllamaStatusParams = parse(params)?;
    to_value(ctx.state().gateway.ollama_status().await)
}

async fn ollama_pull(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: OllamaPullParams = parse(params)?;
    let model = params.model.trim();
    if model.is_empty() {
        return Err(ErrorCode::InvalidParams);
    }
    let state = ctx.state();
    let notifier = state.notifier();
    state
        .gateway
        .ollama_pull(model, state.shutdown.child_token(), |progress| {
            let notifier = notifier.clone();
            async move {
                if let Some(notifier) = notifier {
                    notifier
                        .notify_host(windagent_protocol::v3::HostUpdate::OllamaPull {
                            model: progress.model,
                            completed: safe(progress.completed),
                            total: safe(progress.total),
                            status: progress.status,
                        })
                        .await;
                }
            }
        })
        .await
        .map_err(|error| error.error_code())?;
    if let Some(notifier) = state.notifier() {
        notifier
            .notify_host(windagent_protocol::v3::HostUpdate::CatalogChanged)
            .await;
    }
    to_value(OllamaPullResult {})
}

fn map_browser_error(error: windagent_browser::BrowserError) -> ErrorCode {
    use windagent_browser::BrowserError;
    match error {
        BrowserError::EdgeNotInstalled
        | BrowserError::RunNotFound(_)
        | BrowserError::RunStopped(_) => ErrorCode::NotFound,
        BrowserError::ProfileBusy(path) => ErrorCode::FileLocked { path },
        BrowserError::InvalidUrl(_)
        | BrowserError::InvalidTab(_)
        | BrowserError::StaleRef { .. }
        | BrowserError::UnknownRef { .. }
        | BrowserError::NoSnapshot => ErrorCode::InvalidParams,
        BrowserError::Timeout(_) => ErrorCode::Timeout,
        BrowserError::Cancelled => ErrorCode::Cancelled,
        BrowserError::DownloadDenied { .. } => ErrorCode::PolicyDenied,
        BrowserError::Cdp(_) | BrowserError::Platform(_) | BrowserError::Io(_) => {
            ErrorCode::Internal
        }
    }
}

async fn browser_status(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: BrowserStatusParams = parse(params)?;
    let status = ctx.state().browser.status().await;
    to_value(status)
}

async fn browser_open_profile(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: BrowserOpenProfileParams = parse(params)?;
    ctx.state()
        .browser
        .open_profile()
        .await
        .map_err(map_browser_error)?;
    to_value(BrowserOpenProfileResult {})
}

async fn browser_takeover(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: BrowserRunParams = parse(params)?;
    ctx.state()
        .browser
        .takeover(&params.run_id)
        .await
        .map_err(map_browser_error)?;
    to_value(BrowserRunResult {})
}

async fn browser_resume(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: BrowserRunParams = parse(params)?;
    ctx.state()
        .browser
        .resume(&params.run_id)
        .await
        .map_err(map_browser_error)?;
    to_value(BrowserRunResult {})
}

async fn browser_stop(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: BrowserRunParams = parse(params)?;
    ctx.state()
        .browser
        .stop(&params.run_id)
        .await
        .map_err(map_browser_error)?;
    to_value(BrowserRunResult {})
}

fn provider_display(state: &HostContext, provider: &ProviderId) -> String {
    state
        .state()
        .gateway
        .providers()
        .into_iter()
        .find(|entry| &entry.id == provider)
        .map(|entry| entry.name)
        .unwrap_or_else(|| provider.as_str().to_string())
}

fn provider_known(state: &HostContext, provider: &ProviderId) -> bool {
    state
        .state()
        .gateway
        .providers()
        .into_iter()
        .any(|entry| &entry.id == provider)
}

fn credential_known(state: &HostContext, provider: &ProviderId) -> bool {
    provider_known(state, provider)
        || KEY_ONLY_CREDENTIALS
            .iter()
            .any(|name| provider.as_str() == *name)
}

fn provider_needs_no_key(state: &HostContext, provider: &ProviderId) -> bool {
    state
        .state()
        .gateway
        .providers()
        .into_iter()
        .any(|entry| &entry.id == provider && entry.auth == AuthKind::None)
}

async fn credentials_prompt(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CredentialsPromptParams = parse(params)?;
    let state = ctx.state();
    if !credential_known(&ctx, &params.provider_id) {
        return Err(ErrorCode::NotFound);
    }
    if provider_needs_no_key(&ctx, &params.provider_id) {
        return Err(ErrorCode::InvalidParams);
    }
    if params.provider_id.as_str() == CODEX_PROVIDER_ID {
        // Keep the headless test host free of GUI side effects. Only the
        // app-server's matched completion and account/read can attest sign-in.
        let open: crate::mcp::oauth::UrlOpener = if state.test_credentials.is_some() {
            Arc::new(|_| Ok(()))
        } else {
            crate::mcp::oauth::default_url_opener()
        };
        let result = tokio::select! {
            () = state.shutdown.cancelled() => return Err(ErrorCode::Cancelled),
            result = state.gateway.codex_login(open.as_ref()) => result,
        };
        let stored = result.is_ok() || result == Err("codex_catalog");
        audit_credential_prompt(
            state.as_ref(),
            &params.provider_id,
            if stored { "stored" } else { "rejected" },
            result.err(),
        )?;
        if stored {
            notify_credential(state.as_ref(), &params.provider_id, true).await;
            if let Some(notifier) = state.notifier() {
                notifier
                    .notify_host(windagent_protocol::v3::HostUpdate::CatalogChanged)
                    .await;
            }
        }
        return to_value(CredentialsPromptResult {
            stored,
            error_code: result.err().map(str::to_owned),
        });
    }
    let target = windagent_platform::cred::target(state.profile, params.provider_id.as_str());
    let stored = if let Some(memory) = &state.test_credentials {
        // The Windows dialog cannot run headless; tests seed the raw value with
        // `debug/set_test_credential` and this path normalises it.
        memory
            .read(&params.provider_id)
            .map_err(|_| ErrorCode::Internal)?
    } else {
        let display = provider_display(&ctx, &params.provider_id);
        let prompt_target = target.clone();
        let hwnd = params.parent_hwnd.get();
        let outcome = tokio::task::spawn_blocking(move || {
            windagent_platform::cred::prompt(&prompt_target, &display, hwnd as isize)
        })
        .await
        .map_err(|_| ErrorCode::Internal)?
        .map_err(|_| ErrorCode::Internal)?;
        if outcome != windagent_platform::cred::PromptOutcome::Stored {
            audit_credential_prompt(state.as_ref(), &params.provider_id, "cancelled", None)?;
            notify_credential(state.as_ref(), &params.provider_id, false).await;
            return to_value(CredentialsPromptResult {
                stored: false,
                error_code: None,
            });
        }
        windagent_platform::cred::read(&target).map_err(|_| ErrorCode::Internal)?
    };
    let Some(raw) = stored else {
        audit_credential_prompt(state.as_ref(), &params.provider_id, "cancelled", None)?;
        notify_credential(state.as_ref(), &params.provider_id, false).await;
        return to_value(CredentialsPromptResult {
            stored: false,
            error_code: None,
        });
    };

    let result = match windagent_gateway::normalise_key(params.provider_id.as_str(), raw.as_str()) {
        Ok(trimmed) => {
            if trimmed != raw.as_str() {
                if let Some(memory) = &state.test_credentials {
                    memory.insert(&params.provider_id, &trimmed);
                } else {
                    windagent_platform::cred::write(&target, &trimmed)
                        .map_err(|_| ErrorCode::Internal)?;
                }
            }
            state.gateway.clear_provider_quarantine(&params.provider_id);
            crate::state::register_key(&trimmed);
            CredentialsPromptResult {
                stored: true,
                error_code: None,
            }
        }
        Err(error) => {
            if let Some(memory) = &state.test_credentials {
                memory.remove(&params.provider_id);
            } else {
                windagent_platform::cred::delete(&target).map_err(|_| ErrorCode::Internal)?;
            }
            state.gateway.clear_provider_quarantine(&params.provider_id);
            audit_credential_prompt(
                state.as_ref(),
                &params.provider_id,
                "rejected",
                Some(error.code()),
            )?;
            notify_credential(state.as_ref(), &params.provider_id, false).await;
            return to_value(CredentialsPromptResult {
                stored: false,
                error_code: Some(error.code().to_string()),
            });
        }
    };
    audit_credential_prompt(state.as_ref(), &params.provider_id, "stored", None)?;
    notify_credential(state.as_ref(), &params.provider_id, true).await;
    to_value(result)
}

fn audit_credential_prompt(
    state: &crate::state::HostState,
    provider_id: &ProviderId,
    result: &str,
    error_code: Option<&str>,
) -> Result<(), ErrorCode> {
    state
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

async fn notify_credential(
    state: &crate::state::HostState,
    provider_id: &ProviderId,
    has_key: bool,
) {
    if let Some(notifier) = state.notifier() {
        notifier
            .notify_host(windagent_protocol::v3::HostUpdate::CredentialChanged {
                provider_id: provider_id.clone(),
                has_key,
            })
            .await;
    }
}

async fn credentials_delete(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CredentialsDeleteParams = parse(params)?;
    let state = ctx.state();
    if params.provider_id.as_str() == CODEX_PROVIDER_ID {
        state.gateway.codex_logout().await.map_err(catalog_error)?;
        if let Some(notifier) = state.notifier() {
            notifier
                .notify_host(windagent_protocol::v3::HostUpdate::CatalogChanged)
                .await;
        }
    } else if let Some(memory) = &state.test_credentials {
        memory.remove(&params.provider_id);
    } else {
        let target = windagent_platform::cred::target(state.profile, params.provider_id.as_str());
        tokio::task::spawn_blocking(move || windagent_platform::cred::delete(&target))
            .await
            .map_err(|_| ErrorCode::Internal)?
            .map_err(|_| ErrorCode::Internal)?;
    }
    state.gateway.clear_provider_quarantine(&params.provider_id);
    state
        .audit
        .append(AuditRecord::new(
            AuditKind::Credential,
            json!({
                "provider_id": params.provider_id.as_str(),
                "action": "delete",
                "result": "deleted",
            }),
        ))
        .map_err(|_| ErrorCode::Internal)?;
    if let Some(notifier) = state.notifier() {
        notifier
            .notify_host(windagent_protocol::v3::HostUpdate::CredentialChanged {
                provider_id: params.provider_id,
                has_key: false,
            })
            .await;
    }
    to_value(CredentialsDeleteResult {})
}

async fn credentials_status(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: CredentialsStatusParams = parse(params)?;
    let state = ctx.state();
    let codex_signed_in = state.gateway.codex_signed_in().await;
    let mut statuses: Vec<CredentialStatus> = state
        .gateway
        .providers()
        .into_iter()
        .map(|provider| CredentialStatus {
            has_key: if provider.id.as_str() == CODEX_PROVIDER_ID {
                codex_signed_in
            } else {
                provider.auth == AuthKind::None || state.credentials.exists(&provider.id)
            },
            provider_id: provider.id,
        })
        .collect();
    for name in KEY_ONLY_CREDENTIALS {
        let provider_id = ProviderId::from(name);
        let has_key = state.credentials.exists(&provider_id);
        statuses.push(CredentialStatus {
            provider_id,
            has_key,
        });
    }
    to_value(CredentialsStatusResult(statuses))
}

async fn usage_summary(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: UsageSummaryParams = parse(params)?;
    let state = ctx.state();
    if params.to.get() < params.from.get() {
        return Err(ErrorCode::InvalidParams);
    }
    let group_by = params.group_by;
    let from = i64::try_from(params.from.get()).map_err(|_| ErrorCode::InvalidParams)?;
    let to = i64::try_from(params.to.get()).map_err(|_| ErrorCode::InvalidParams)?;
    let rows = state
        .index
        .reader(move |reader| reader.usage_cost_rows(from, to))
        .await?;
    let mut groups: std::collections::BTreeMap<String, UsageAccumulator> =
        std::collections::BTreeMap::new();
    for row in rows {
        let key = match group_by {
            windagent_protocol::v3::UsageGroupBy::Day => row.day,
            windagent_protocol::v3::UsageGroupBy::Provider => row.provider_id.clone(),
            windagent_protocol::v3::UsageGroupBy::Model => {
                format!("{}/{}", row.provider_id, row.model_id)
            }
        };
        let cost = state
            .gateway
            .model_cost_usd(
                &ProviderId::from(row.provider_id),
                &windagent_protocol::v3::ModelId::from(row.model_id),
                row.input_tokens,
                row.output_tokens,
            )
            .and_then(|value| windagent_gateway::parse_usd_micros(&value));
        let group = groups.entry(key).or_default();
        group.input_tokens = group.input_tokens.saturating_add(row.input_tokens);
        group.output_tokens = group.output_tokens.saturating_add(row.output_tokens);
        group.reasoning_tokens = group.reasoning_tokens.saturating_add(row.reasoning_tokens);
        group.cache_tokens = group.cache_tokens.saturating_add(row.cache_tokens);
        group.calls = group.calls.saturating_add(row.calls);
        if !group.cost_seen {
            group.cost_micros = cost;
            group.cost_seen = true;
        } else {
            group.cost_micros = match (group.cost_micros, cost) {
                (Some(total), Some(cost)) => Some(total.saturating_add(cost)),
                _ => None,
            };
        }
    }
    let groups = groups
        .into_iter()
        .map(|(key, group)| UsageGroup {
            key,
            input_tokens: safe(group.input_tokens),
            output_tokens: safe(group.output_tokens),
            reasoning_tokens: safe(group.reasoning_tokens),
            cache_tokens: safe(group.cache_tokens),
            calls: safe(group.calls),
            cost_usd: group.cost_micros.map(windagent_gateway::format_usd),
        })
        .collect();
    to_value(UsageSummaryResult { groups })
}

#[derive(Default)]
struct UsageAccumulator {
    input_tokens: u64,
    output_tokens: u64,
    reasoning_tokens: u64,
    cache_tokens: u64,
    calls: u64,
    cost_seen: bool,
    cost_micros: Option<u64>,
}

fn parse_stored_protocol(raw: &str) -> Option<Protocol> {
    match raw {
        "openai_chat" => Some(Protocol::OpenaiChat),
        "openai_responses" => Some(Protocol::OpenaiResponses),
        "anthropic_messages" => Some(Protocol::AnthropicMessages),
        "gemini_generate_content" => Some(Protocol::GeminiGenerateContent),
        "gemini_live" => Some(Protocol::GeminiLive),
        "gemini_decisions" => Some(Protocol::GeminiDecisions),
        "ollama" => Some(Protocol::Ollama),
        _ => None,
    }
}

fn parse_stored_source(raw: &str) -> ApiCallSource {
    match raw {
        "external_agent" => ApiCallSource::ExternalAgent,
        "probe" => ApiCallSource::Probe,
        "catalog" => ApiCallSource::Catalog,
        "system" => ApiCallSource::System,
        _ => ApiCallSource::Internal,
    }
}

async fn usage_calls(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: UsageCallsParams = parse(params)?;
    let state = ctx.state();
    if params.to.get() < params.from.get() {
        return Err(ErrorCode::InvalidParams);
    }
    let from = i64::try_from(params.from.get()).map_err(|_| ErrorCode::InvalidParams)?;
    let to = i64::try_from(params.to.get()).map_err(|_| ErrorCode::InvalidParams)?;
    let from_u64 = params.from.get();
    let to_u64 = params.to.get();
    let limit = params
        .limit
        .map(|value| value.get() as usize)
        .unwrap_or(100)
        .clamp(1, 500);
    let provider_filter = params
        .provider_id
        .as_ref()
        .map(|id| id.as_str().to_string());
    let only_errors = params.only_errors;

    let recent_in_window: Vec<ApiCallLogEntry> = state
        .recent_api_calls_snapshot()
        .into_iter()
        .filter(|entry| {
            let ts = entry.started_ms.get();
            ts >= from_u64
                && ts < to_u64
                && provider_filter
                    .as_deref()
                    .is_none_or(|provider| entry.provider_id.as_str() == provider)
        })
        .collect();
    let recent_ids: Vec<String> = recent_in_window
        .iter()
        .map(|entry| entry.call_id.as_str().to_string())
        .collect();
    let db_provider = provider_filter.clone();
    let (db_rows, db_total, db_errors, existing_ids) = state
        .index
        .reader(move |reader| {
            let (rows, total, errors) =
                reader.model_calls(from, to, db_provider.as_deref(), only_errors, limit)?;
            let existing = reader.existing_model_call_ids(&recent_ids)?;
            Ok((rows, total, errors, existing))
        })
        .await?;

    let mut by_id: std::collections::HashMap<String, ApiCallLogEntry> =
        std::collections::HashMap::with_capacity(db_rows.len() + recent_in_window.len());

    for row in db_rows {
        let provider_id = ProviderId::from(row.provider_id);
        let model_id = ModelId::from(row.model_id);
        let cache_total = match (row.cache_read_tokens, row.cache_write_tokens) {
            (Some(r), Some(w)) => Some(safe(r.saturating_add(w))),
            (Some(r), None) => Some(safe(r)),
            (None, Some(w)) => Some(safe(w)),
            (None, None) => None,
        };
        let cost_usd = if row.input_tokens.is_some() || row.output_tokens.is_some() {
            state.gateway.model_cost_usd(
                &provider_id,
                &model_id,
                row.input_tokens.unwrap_or(0),
                row.output_tokens.unwrap_or(0),
            )
        } else {
            None
        };
        let started_u64 = row.started.max(0) as u64;
        let ended_u64 = row.ended.map(|value| value.max(0) as u64);
        let duration_ms = ended_u64.map(|ended| safe(ended.saturating_sub(started_u64)));
        let error = row
            .error
            .map(|msg| msg.trim().to_string())
            .filter(|msg| !msg.is_empty());
        let ok = error.is_none();
        let entry = ApiCallLogEntry {
            call_id: CallId::from(row.call_id.clone()),
            provider_id,
            model_id,
            protocol: parse_stored_protocol(&row.protocol),
            source: parse_stored_source(&row.source),
            session_id: (!row.session_id.is_empty()).then(|| SessionId::from(row.session_id)),
            turn_id: row.turn_id.filter(|v| !v.is_empty()).map(TurnId::from),
            started_ms: safe(started_u64),
            ended_ms: ended_u64.map(safe),
            duration_ms,
            first_byte_ms: row.first_byte_ms.map(safe),
            input_tokens: row.input_tokens.map(safe),
            output_tokens: row.output_tokens.map(safe),
            reasoning_tokens: row.reasoning_tokens.map(safe),
            cache_tokens: cache_total,
            cost_usd,
            ok,
            error_code: None,
            error,
        };
        by_id.insert(row.call_id, entry);
    }

    let mut extra_total = 0u64;
    let mut extra_errors = 0u64;
    for recent in recent_in_window {
        let key = recent.call_id.as_str().to_string();
        let in_db = existing_ids.contains(&key);
        if !in_db {
            extra_total = extra_total.saturating_add(1);
            if !recent.ok {
                extra_errors = extra_errors.saturating_add(1);
            }
        }
        if only_errors && recent.ok {
            continue;
        }
        if let Some(existing) = by_id.get_mut(&key) {
            if existing.error_code.is_none() && recent.error_code.is_some() {
                existing.error_code = recent.error_code;
            }
            if let Some(detail) = recent.error {
                existing.error = Some(detail);
                existing.ok = false;
            }
            if existing.protocol.is_none() {
                existing.protocol = recent.protocol;
            }
        } else {
            by_id.insert(key, recent);
        }
    }

    let mut calls: Vec<ApiCallLogEntry> = by_id.into_values().collect();
    calls.sort_by(|left, right| {
        right
            .started_ms
            .get()
            .cmp(&left.started_ms.get())
            .then_with(|| right.call_id.as_str().cmp(left.call_id.as_str()))
    });
    calls.truncate(limit);

    to_value(UsageCallsResult {
        calls,
        total: safe(db_total.saturating_add(extra_total)),
        error_count: safe(db_errors.saturating_add(extra_errors)),
    })
}

async fn budgets_status(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: BudgetsStatusParams = parse(params)?;
    let state = ctx.state();
    to_value(BudgetsStatusResult {
        budgets: state.gateway.budget_status(),
    })
}

async fn settings_get(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: SettingsGetParams = parse(params)?;
    to_value(SettingsGetResult {
        settings: ctx.state().settings_snapshot(),
    })
}

async fn settings_update(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: SettingsUpdateParams = parse(params).map_err(RpcError::from_code)?;
    let state = ctx.state();
    let _guard = state.settings_lock.lock().await;
    crate::state::validate_settings(&params.settings).map_err(|message| {
        let mut error = RpcError::from_code(ErrorCode::InvalidParams);
        error.message = message;
        error
    })?;
    for model in [
        params.settings.default_model.as_ref(),
        params.settings.summary_model.as_ref(),
    ]
    .into_iter()
    .flatten()
    .chain(
        params
            .settings
            .external_agents
            .iter()
            .filter_map(|entry| entry.model.as_ref()),
    )
    .chain(
        params
            .settings
            .memory
            .as_ref()
            .into_iter()
            .flat_map(|memory| {
                [memory.model.as_ref(), memory.fallback_model.as_ref()]
                    .into_iter()
                    .flatten()
            }),
    )
    .chain(
        params
            .settings
            .git_ai
            .as_ref()
            .and_then(|git_ai| git_ai.model_ref.as_ref()),
    )
    .chain(
        params
            .settings
            .look_around
            .as_ref()
            .and_then(|value| value.model.as_ref()),
    )
    .chain(
        params
            .settings
            .memory
            .as_ref()
            .and_then(|value| value.upkeep.model.as_ref()),
    ) {
        super::validate_model(state, model)
            .await
            .map_err(RpcError::from_code)?;
    }
    crate::state::save_settings(&state.profile_root, &params.settings)
        .map_err(|_| RpcError::from_code(ErrorCode::Internal))?;
    let mut effective_paid = params.settings.enabled_paid_models.clone();
    if let Some(model) = params
        .settings
        .git_ai
        .as_ref()
        .and_then(|git_ai| git_ai.model_ref.as_ref())
        && !effective_paid.contains(model)
    {
        effective_paid.push(model.clone());
    }
    for model in [
        params
            .settings
            .look_around
            .as_ref()
            .and_then(|value| value.model.as_ref()),
        params
            .settings
            .memory
            .as_ref()
            .and_then(|value| value.upkeep.model.as_ref()),
    ]
    .into_iter()
    .flatten()
    {
        if !effective_paid.contains(model) {
            effective_paid.push(model.clone());
        }
    }
    state
        .gateway
        .configure_model_selection(&params.settings.disabled_models, &effective_paid);
    state
        .gateway
        .configure_disabled_providers(&params.settings.disabled_providers);
    state.gateway.configure(
        params.settings.routing.clone(),
        params.settings.budgets.clone(),
    );
    state
        .gateway
        .configure_policy(crate::state::gateway_policy(&params.settings));
    state
        .gateway
        .configure_rate_limits(&params.settings.rate_limits);
    state
        .gateway
        .configure_auto_model(params.settings.auto_model.clone());
    state
        .loopback
        .configure_web_search(params.settings.web_search.clone());
    if let Some(driver) = params
        .settings
        .browser
        .as_ref()
        .and_then(|browser| browser.driver_decision.as_ref())
        && driver.backend == windagent_protocol::v3::DecisionBackend::Ollama
    {
        state.gateway.track_decision_model(&driver.model);
    }
    // PH22: enabling company.orchestration_core runs the one-way migration
    // before the settings are stored; a refusal leaves the legacy path active.
    let wants_company_core = params
        .settings
        .company
        .as_ref()
        .is_some_and(|company| company.orchestration_core);
    if wants_company_core {
        let migration_state = Arc::clone(state);
        let fallback = state
            .records()
            .into_iter()
            .next()
            .map(|record| record.workspace_id);
        let outcome = tokio::task::spawn_blocking(move || {
            crate::scheduler::company_orch::ensure_migrated(
                migration_state.scheduler.store(),
                &migration_state.profile_root,
                fallback.as_ref(),
            )
        })
        .await
        .map_err(|_| RpcError::from_code(ErrorCode::Internal))?;
        match outcome {
            Ok(_) => state.set_company_core_active(true),
            Err(message) => {
                let code = if message.starts_with("lifecycle_conflict:") {
                    ErrorCode::LifecycleConflict
                } else if message.starts_with("invalid_params:") {
                    ErrorCode::InvalidParams
                } else {
                    ErrorCode::Internal
                };
                let mut error = RpcError::from_code(code);
                error.message = message;
                return Err(error);
            }
        }
    } else {
        state.set_company_core_active(false);
    }
    let previous_skills = state.settings_snapshot().skills;
    if let Ok(mut settings) = state.settings.write() {
        *settings = params.settings.clone();
    }
    state
        .lsp
        .configure(params.settings.lsp.clone().unwrap_or_default())
        .await;
    state
        .mcp
        .sync_configs(params.settings.mcp_servers.as_deref().unwrap_or(&[]))
        .await;
    state.refresh_sessions_mcp().await;
    let sessions: Vec<Arc<crate::actors::SessionActor>> = state
        .sessions
        .read()
        .map(|sessions| sessions.values().cloned().collect())
        .unwrap_or_default();
    for session in sessions {
        let _ = session
            .session
            .set_summary_model(params.settings.summary_model.clone());
        session
            .session
            .set_command_timeout_s(params.settings.command_timeout_s.get());
        session
            .session
            .set_max_steps(params.settings.max_steps.get() as usize);
        session
            .session
            .set_web_search_settings(params.settings.web_search.clone());
        session
            .session
            .set_skills_settings(params.settings.skills.clone());
        session
            .session
            .set_browser_settings(params.settings.browser.clone());
        let browser_enabled = params
            .settings
            .browser
            .as_ref()
            .map(|browser| browser.enabled)
            .unwrap_or(true);
        let _ = session.session.set_browser_enabled(browser_enabled);
        let memory_enabled = params
            .settings
            .memory
            .as_ref()
            .map(|memory| memory.enabled)
            .unwrap_or(true);
        session.session.set_memory_enabled(memory_enabled);
        crate::actors::apply_user_rules(&session.session, &params.settings);
    }
    let skills_changed = params.settings.skills != previous_skills;
    drop(_guard);
    if skills_changed {
        super::skills::notify_all_workspaces_skills_changed(state).await;
    }
    // PH10: apply a new parallel cap / disk threshold right away.
    state.on_parallel_slot_freed();
    // PH20: apply the trigger kill switch / webhook bind+port immediately.
    state.triggers.reconfigure(state).await;
    if wants_company_core
        && let Err(error) = crate::scheduler::company_orch::ensure_company_coordinators(state).await
    {
        state
            .log
            .log("company_coordinator_failed", json!({ "error": error }));
    }
    to_value(SettingsUpdateResult {
        settings: params.settings,
    })
    .map_err(RpcError::from_code)
}

async fn agents_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: AgentsListParams = parse(params)?;
    let state = ctx.state();
    let settings = state.settings_snapshot();
    let enabled = |name: &str| {
        settings
            .external_agents
            .iter()
            .find(|entry| entry.agent == name)
            .map(|entry| entry.enabled)
            .unwrap_or(true)
    };
    let codex = tokio::task::spawn_blocking(|| detect_agent("codex"));
    let claude = tokio::task::spawn_blocking(|| detect_agent("claude"));
    let codex = codex.await.ok().flatten();
    let claude = claude.await.ok().flatten();
    let mut agents = Vec::new();
    if let Some((command, version)) = codex {
        agents.push(AgentInfo {
            name: "codex".to_string(),
            command,
            version,
            enabled: enabled("codex"),
        });
    }
    if let Some((command, version)) = claude {
        agents.push(AgentInfo {
            name: "claude_code".to_string(),
            command,
            version,
            enabled: enabled("claude_code"),
        });
    }
    for config in &settings.acp_agents {
        agents.push(AgentInfo {
            name: config.name.clone(),
            command: config.command.clone(),
            version: None,
            enabled: enabled(&config.name),
        });
    }
    to_value(AgentsListResult(agents))
}

/// Shared external-agent detection (same code path as the adapters).
fn detect_agent(command: &str) -> Option<(String, Option<String>)> {
    windagent_agent::external::detect(command)
        .map(|(_, version)| (command.to_string(), Some(version.raw)))
}

/// RFC 4648 standard base64 encoder with `=` padding.
pub(crate) fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn read_blob_slice(
    objects: &windagent_store::ObjectStore,
    hash: &Sha256Hex,
    offset: u64,
    len: u64,
    encoding: Option<BlobEncoding>,
) -> Result<(String, u64), ErrorCode> {
    let bytes = objects.get(hash).map_err(|_| ErrorCode::NotFound)?;
    let total = bytes.len() as u64;
    let start = offset.min(total) as usize;
    let end = start.saturating_add(len as usize).min(bytes.len());
    let slice = &bytes[start..end];
    let content = match encoding.unwrap_or_default() {
        BlobEncoding::Utf8 => String::from_utf8_lossy(slice).into_owned(),
        BlobEncoding::Base64 => encode_base64(slice),
    };
    Ok((content, total))
}

async fn blob_read(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: BlobReadParams = parse(params)?;
    let state = ctx.state();
    let hash = Sha256Hex::parse(params.content_ref.as_str()).map_err(|_| ErrorCode::NotFound)?;
    let objects = state.objects.clone();
    let offset = params.offset.get();
    let len = params.len.get().min(512 * 1024);
    let encoding = params.encoding;
    let (content, total) = tokio::task::spawn_blocking(move || {
        read_blob_slice(&objects, &hash, offset, len, encoding)
    })
    .await
    .map_err(|_| ErrorCode::Internal)??;
    to_value(BlobReadResult {
        content,
        total_len: safe(total),
        encoding,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use tempfile::TempDir;
    use windagent_protocol::v3::{BlobEncoding, BlobReadParams, BlobReadResult, ContentRef};
    use windagent_store::ObjectStore;

    use super::{encode_base64, read_blob_slice, safe};

    fn decode_base64_test(input: &str) -> Vec<u8> {
        let mut out = Vec::new();
        let mut buf: u32 = 0;
        let mut bits: u8 = 0;
        for byte in input.bytes() {
            if byte == b'=' {
                break;
            }
            let val = match byte {
                b'A'..=b'Z' => byte - b'A',
                b'a'..=b'z' => byte - b'a' + 26,
                b'0'..=b'9' => byte - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                other => panic!("unexpected base64 byte {other}"),
            };
            buf = (buf << 6) | u32::from(val);
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((buf >> bits) as u8);
                buf &= (1u32 << bits) - 1;
            }
        }
        out
    }

    #[test]
    fn encode_base64_matches_rfc4648_vectors() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foob"), "Zm9vYg==");
        assert_eq!(encode_base64(b"fooba"), "Zm9vYmE=");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn blob_read_base64_round_trips_jpeg_bytes_and_preserves_utf8_default() {
        let dir = TempDir::new().expect("temp dir");
        let objects = ObjectStore::new(&windagent_store::ProfileRoot::new(dir.path()));

        // JPEG-like binary payload with invalid UTF-8 sequences (0xFF, 0xD8, 0xE0, 0x80..0xFE).
        let jpeg_like: Vec<u8> = vec![
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0x01, 0x80, 0x9A,
            0xFE, 0xFF, 0xD9,
        ];
        let hash = objects.put_bytes(&jpeg_like).expect("put blob");
        let content_ref = ContentRef::new(hash.to_string());

        let base64_params: BlobReadParams = serde_json::from_value(json!({
            "ref": content_ref,
            "offset": 0,
            "len": 4096,
            "encoding": "base64"
        }))
        .expect("parse base64 params");
        let (content, total) = read_blob_slice(
            &objects,
            &hash,
            base64_params.offset.get(),
            base64_params.len.get(),
            base64_params.encoding,
        )
        .expect("read base64 blob");
        let base64_json = serde_json::to_value(BlobReadResult {
            content,
            total_len: safe(total),
            encoding: base64_params.encoding,
        })
        .expect("serialize base64 result");
        let parsed: BlobReadResult = serde_json::from_value(base64_json).expect("parse result");
        assert_eq!(parsed.encoding, Some(BlobEncoding::Base64));
        assert_eq!(parsed.total_len.get(), jpeg_like.len() as u64);
        assert_eq!(decode_base64_test(&parsed.content), jpeg_like);

        // Slice round trip via offset + len.
        let (slice_content, slice_total) =
            read_blob_slice(&objects, &hash, 4, 6, Some(BlobEncoding::Base64))
                .expect("read base64 slice");
        assert_eq!(slice_total, jpeg_like.len() as u64);
        assert_eq!(decode_base64_test(&slice_content), &jpeg_like[4..10]);

        // Default (no encoding field) keeps existing utf8 lossy behaviour and omits encoding.
        let default_params: BlobReadParams = serde_json::from_value(json!({
            "ref": ContentRef::new(hash.to_string()),
            "offset": 0,
            "len": 4096
        }))
        .expect("parse default params");
        assert_eq!(default_params.encoding, None);
        let (default_content, default_total) = read_blob_slice(
            &objects,
            &hash,
            default_params.offset.get(),
            default_params.len.get(),
            default_params.encoding,
        )
        .expect("read default blob");
        let default_val: Value = serde_json::to_value(BlobReadResult {
            content: default_content,
            total_len: safe(default_total),
            encoding: default_params.encoding,
        })
        .expect("serialize default result");
        assert!(default_val.get("encoding").is_none());
        let default_parsed: BlobReadResult =
            serde_json::from_value(default_val).expect("parse default");
        assert_eq!(
            default_parsed.content,
            String::from_utf8_lossy(&jpeg_like).into_owned()
        );
    }
}
