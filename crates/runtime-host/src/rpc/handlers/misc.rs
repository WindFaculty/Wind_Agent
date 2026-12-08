//! Catalog, credentials, usage, settings, external agents and blob handlers
//! (API-G3-007..009, F6b settings group).

use std::sync::Arc;

use serde_json::{Value, json};
use windagent_gateway::{CredentialSource, Provider};
use windagent_protocol::v3::{
    AGENTS_LIST, AgentInfo, AgentsListParams, AgentsListResult, AuthKind, BLOB_READ,
    BROWSER_OPEN_PROFILE, BROWSER_RESUME, BROWSER_STATUS, BROWSER_STOP, BROWSER_TAKEOVER,
    BUDGETS_STATUS, BlobReadParams, BlobReadResult, BrowserOpenProfileParams,
    BrowserOpenProfileResult, BrowserRunParams, BrowserRunResult, BrowserStatusParams,
    BudgetsStatusParams, BudgetsStatusResult, CREDENTIALS_DELETE, CREDENTIALS_PROMPT,
    CREDENTIALS_STATUS, CredentialStatus, CredentialsDeleteParams, CredentialsDeleteResult,
    CredentialsPromptParams, CredentialsPromptResult, CredentialsStatusParams,
    CredentialsStatusResult, ErrorCode, MODELS_LIST, MODELS_REFRESH, ModelsListParams,
    ModelsListResult, ModelsRefreshParams, ModelsRefreshResult, OLLAMA_PULL, OLLAMA_STATUS,
    OllamaPullParams, OllamaPullResult, OllamaStatusParams, PROVIDERS_LIST, PROVIDERS_REMOVE,
    PROVIDERS_TEST, PROVIDERS_UPSERT, ProviderId, ProviderInfo, ProvidersListParams,
    ProvidersListResult, ProvidersRemoveParams, ProvidersRemoveResult, ProvidersTestParams,
    ProvidersUpsertParams, ProvidersUpsertResult, SETTINGS_GET, SETTINGS_UPDATE, SettingsGetParams,
    SettingsGetResult, SettingsUpdateParams, SettingsUpdateResult, USAGE_SUMMARY, UsageGroup,
    UsageSummaryParams, UsageSummaryResult,
};
use windagent_store::{AuditKind, AuditRecord, Sha256Hex};

use super::{HandlerResult, HostContext, catalog_error, parse, safe, to_value};
use crate::rpc::Router;

/// Keys that belong to search/decision backends, not model providers.
const KEY_ONLY_CREDENTIALS: [&str; 2] = ["gemini", "exa"];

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
    router.register(SETTINGS_UPDATE, "settings", |ctx, params| {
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
        })
        .collect();
    to_value(ModelsListResult { models })
}

async fn models_refresh(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ModelsRefreshParams = parse(params)?;
    let state = ctx.state();
    match params.provider_id {
        Some(provider_id) => {
            state
                .gateway
                .refresh(&provider_id)
                .await
                .map_err(catalog_error)?;
        }
        None => {
            for provider in state.gateway.providers() {
                if let Err(error) = state.gateway.refresh(&provider.id).await {
                    state.log.log(
                        "models_refresh_failed",
                        json!({ "provider": provider.id.as_str(), "error": error.to_string() }),
                    );
                }
            }
        }
    }
    let models = state.gateway.list().len() as u64;
    if let Some(notifier) = state.notifier() {
        notifier
            .notify_host(windagent_protocol::v3::HostUpdate::CatalogChanged)
            .await;
    }
    to_value(ModelsRefreshResult {
        models: safe(models),
    })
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
        .map(|provider| ProviderInfo {
            builtin: builtins.contains(provider.id.as_str()),
            id: provider.id,
            name: provider.name,
            protocol: provider.protocol,
            base_url: provider.base_url,
            auth: provider.auth,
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
    state
        .gateway
        .upsert_provider(Provider {
            id: params.id,
            name: params.name,
            protocol: params.protocol,
            base_url: params.base_url,
            auth: params.auth,
            include_usage: true,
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
    state
        .gateway
        .remove_provider(&params.id)
        .map_err(catalog_error)?;
    if let Some(notifier) = state.notifier() {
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
    to_value(ctx.state().gateway.test_provider(&params.provider_id).await)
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
    if let Some(memory) = &state.test_credentials {
        memory.remove(&params.provider_id);
    } else {
        let target = windagent_platform::cred::target(state.profile, params.provider_id.as_str());
        tokio::task::spawn_blocking(move || windagent_platform::cred::delete(&target))
            .await
            .map_err(|_| ErrorCode::Internal)?
            .map_err(|_| ErrorCode::Internal)?;
    }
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
    let mut statuses: Vec<CredentialStatus> = state
        .gateway
        .providers()
        .into_iter()
        .map(|provider| CredentialStatus {
            has_key: provider.auth == AuthKind::None || state.credentials.exists(&provider.id),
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

async fn settings_update(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SettingsUpdateParams = parse(params)?;
    let state = ctx.state();
    let _guard = state.settings_lock.lock().await;
    crate::state::validate_settings(&params.settings).map_err(|_| ErrorCode::InvalidParams)?;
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
    ) {
        super::validate_model(state, model).await?;
    }
    crate::state::save_settings(&state.profile_root, &params.settings)
        .map_err(|_| ErrorCode::Internal)?;
    state.gateway.configure(
        params.settings.routing.clone(),
        params.settings.budgets.clone(),
    );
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
    if let Ok(mut settings) = state.settings.write() {
        *settings = params.settings.clone();
    }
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
            .set_browser_settings(params.settings.browser.clone());
        let browser_enabled = params
            .settings
            .browser
            .as_ref()
            .map(|browser| browser.enabled)
            .unwrap_or(true);
        let _ = session.session.set_browser_enabled(browser_enabled);
    }
    to_value(SettingsUpdateResult {
        settings: params.settings,
    })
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

async fn blob_read(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: BlobReadParams = parse(params)?;
    let state = ctx.state();
    let hash = Sha256Hex::parse(params.content_ref.as_str()).map_err(|_| ErrorCode::NotFound)?;
    let objects = state.objects.clone();
    let offset = params.offset.get();
    let len = params.len.get().min(512 * 1024);
    let (content, total) = tokio::task::spawn_blocking(move || {
        let bytes = objects.get(&hash).map_err(|_| ErrorCode::NotFound)?;
        let total = bytes.len() as u64;
        let start = offset.min(total) as usize;
        let end = start.saturating_add(len as usize).min(bytes.len());
        let slice = &bytes[start..end];
        Ok::<_, ErrorCode>((String::from_utf8_lossy(slice).into_owned(), total))
    })
    .await
    .map_err(|_| ErrorCode::Internal)??;
    to_value(BlobReadResult {
        content,
        total_len: safe(total),
    })
}
