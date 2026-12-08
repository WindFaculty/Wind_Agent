//! Catalog, credentials, usage, settings, external agents and blob handlers
//! (API-G3-007..009, F6b settings group).

use std::sync::Arc;

use serde_json::{Value, json};
use windagent_gateway::Provider;
use windagent_protocol::v3::{
    AGENTS_LIST, AgentInfo, AgentsListParams, AgentsListResult, AuthKind, BLOB_READ,
    BROWSER_STATUS, BUDGETS_STATUS, BlobReadParams, BlobReadResult, BrowserStatusParams,
    BrowserStatusResult, BudgetState, BudgetStatus, BudgetsStatusParams, BudgetsStatusResult,
    CREDENTIALS_DELETE, CREDENTIALS_PROMPT, CREDENTIALS_STATUS, CredentialStatus,
    CredentialsDeleteParams, CredentialsDeleteResult, CredentialsPromptParams,
    CredentialsPromptResult, CredentialsStatusParams, CredentialsStatusResult, ErrorCode,
    MODELS_LIST, MODELS_REFRESH, ModelsListParams, ModelsListResult, ModelsRefreshParams,
    ModelsRefreshResult, OLLAMA_STATUS, OllamaStatusParams, OllamaStatusResult, PROVIDERS_LIST,
    PROVIDERS_REMOVE, PROVIDERS_TEST, PROVIDERS_UPSERT, ProviderId, ProviderInfo,
    ProvidersListParams, ProvidersListResult, ProvidersRemoveParams, ProvidersRemoveResult,
    ProvidersTestParams, ProvidersTestResult, ProvidersUpsertParams, ProvidersUpsertResult,
    SETTINGS_GET, SETTINGS_UPDATE, SettingsGetParams, SettingsGetResult, SettingsUpdateParams,
    SettingsUpdateResult, USAGE_SUMMARY, UsageGroup, UsageGroupBy, UsageSummaryParams,
    UsageSummaryResult,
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
        .list()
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
            free: false,
            local: entry.protocol == windagent_protocol::v3::Protocol::Ollama,
            price: None,
            health: None,
            vram_mib: None,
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

async fn providers_test(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: ProvidersTestParams = parse(params)?;
    // Probing lands in the gateway phase; the contract is stable now.
    to_value(ProvidersTestResult {
        ok: false,
        latency_ms: None,
        error_code: Some("not_implemented".to_string()),
    })
}

async fn ollama_status(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: OllamaStatusParams = parse(params)?;
    to_value(OllamaStatusResult {
        running: false,
        version: None,
        gpu: None,
        loaded: Vec::new(),
    })
}

async fn browser_status(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: BrowserStatusParams = parse(params)?;
    to_value(BrowserStatusResult {
        installed: false,
        edge_path: None,
        profile_exists: false,
        running: false,
        runs: Vec::new(),
    })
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
    if state.test_credentials.is_some() {
        // The Windows dialog cannot run headless; tests inject the key with
        // the debug-only method instead.
        return to_value(CredentialsPromptResult { stored: false });
    }
    let display = provider_display(&ctx, &params.provider_id);
    let hwnd = params.parent_hwnd.get();
    let outcome = tokio::task::spawn_blocking(move || {
        windagent_platform::cred::prompt(&target, &display, hwnd as isize)
    })
    .await
    .map_err(|_| ErrorCode::Internal)?
    .map_err(|_| ErrorCode::Internal)?;
    let stored = matches!(outcome, windagent_platform::cred::PromptOutcome::Stored);
    state
        .audit
        .append(AuditRecord::new(
            AuditKind::Credential,
            json!({
                "provider_id": params.provider_id.as_str(),
                "action": "prompt",
                "result": if stored { "stored" } else { "cancelled" },
            }),
        ))
        .map_err(|_| ErrorCode::Internal)?;
    if let Some(notifier) = state.notifier() {
        notifier
            .notify_host(windagent_protocol::v3::HostUpdate::CredentialChanged {
                provider_id: params.provider_id,
                has_key: stored,
            })
            .await;
    }
    to_value(CredentialsPromptResult { stored })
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
    let group_by = match params.group_by {
        windagent_protocol::v3::UsageGroupBy::Day => UsageGroupBy::Day,
        windagent_protocol::v3::UsageGroupBy::Provider => UsageGroupBy::Provider,
        windagent_protocol::v3::UsageGroupBy::Model => UsageGroupBy::Model,
    };
    let from = i64::try_from(params.from.get()).map_err(|_| ErrorCode::InvalidParams)?;
    let to = i64::try_from(params.to.get()).map_err(|_| ErrorCode::InvalidParams)?;
    let rows = state
        .index
        .reader(move |reader| reader.usage_summary(from, to, group_by))
        .await?;
    let groups = rows
        .into_iter()
        .map(|row| UsageGroup {
            key: row.key,
            input_tokens: safe(row.input_tokens),
            output_tokens: safe(row.output_tokens),
            reasoning_tokens: safe(row.reasoning_tokens),
            cache_tokens: safe(row.cache_tokens),
            calls: safe(row.calls),
            cost_usd: None,
        })
        .collect();
    to_value(UsageSummaryResult { groups })
}

async fn budgets_status(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: BudgetsStatusParams = parse(params)?;
    let settings = ctx.state().settings_snapshot();
    let budgets = settings
        .budgets
        .iter()
        .map(|budget| BudgetStatus {
            id: budget.id.clone(),
            scope: budget.scope,
            provider_id: budget.provider_id.clone(),
            period: budget.period,
            limit_usd: budget.limit_usd.clone(),
            spent_usd: "0".to_string(),
            reserved_usd: "0".to_string(),
            state: BudgetState::Ok,
        })
        .collect();
    to_value(BudgetsStatusResult { budgets })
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
    {
        super::validate_model(state, model)?;
    }
    crate::state::save_settings(&state.profile_root, &params.settings)
        .map_err(|_| ErrorCode::Internal)?;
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
