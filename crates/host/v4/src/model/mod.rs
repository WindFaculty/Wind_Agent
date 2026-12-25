//! `model.*`, `provider.*`, `credential.*`, `model.local.*` and topic `model`.

mod auto;
mod view;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use windagent_api_v4::error::{ApiError, ErrorCode, ErrorDetails};
use windagent_api_v4::ns::model::{
    AuthKind, CredentialDelete, CredentialDeleteParams, CredentialPrompt, CredentialPromptError,
    CredentialPromptParams, CredentialPromptResult, CredentialStatus, CredentialStatusGet,
    CredentialStatusResult, GpuInfo, LocalModelLoaded, LocalModelStatus, ModelAutoGet,
    ModelAutoSet, ModelEnabledSet, ModelEnabledSetParams, ModelEnabledSetResult, ModelEvent,
    ModelList, ModelListParams, ModelListResult, ModelLocalPull, ModelLocalPullParams,
    ModelLocalStatus, ModelRefresh, ModelRefreshParams, ModelRefreshResult, ModelTopic, Provider,
    ProviderEnabledSet, ProviderEnabledSetParams, ProviderList, ProviderListResult, ProviderRemove,
    ProviderRemoveParams, ProviderTest, ProviderTestParams, ProviderTestResult, ProviderUpsert,
    ProviderUpsertParams,
};
use windagent_api_v4::ns::system::Progress;
use windagent_api_v4::value::{Empty, JobAccepted, SafeU64};
use windagent_events::AnyEvent;
use windagent_gateway_api::{CatalogChanged, CredentialChanged, UsageRecorded};
use windagent_rpc::Router;

use super::{Bridge, Result, convert, error};
use windagent_host_base::models::ops as model_ops;

/// The last model/provider snapshot, to tell what changed on catalog updates.
#[derive(Default)]
pub struct Models(Mutex<Option<view::Snapshot>>);

impl Models {
    pub fn new(state: &windagent_host_base::models::Models) -> Self {
        Self(Mutex::new(Some(view::snapshot(state))))
    }

    fn lock(&self) -> MutexGuard<'_, Option<view::Snapshot>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Enabled providers and the healthy enabled ones, for the overview. A
/// provider that was never probed still counts when it has its credentials;
/// one that needs a key and has none never does.
pub(super) fn overview_counts(state: &windagent_host_base::models::Models) -> (u32, u32) {
    let models = view::models_from_gateway(state);
    let providers = view::provider_views(state, &models);
    let enabled = providers.iter().filter(|provider| provider.enabled).count();
    let healthy = providers
        .iter()
        .filter(|provider| provider.enabled && view::provider_is_healthy(provider))
        .count();
    (
        u32::try_from(enabled).unwrap_or(u32::MAX),
        u32::try_from(healthy).unwrap_or(u32::MAX),
    )
}

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<ModelList, _, _>(|b, p| async move { model_list(&b, p).await });
    router.handle::<ModelRefresh, _, _>(|b, p| async move { refresh(b, p) });
    router.handle::<ModelEnabledSet, _, _>(|b, p| async move { enabled_set(&b, p).await });
    router.handle::<ModelAutoGet, _, _>(|b, _| async move { Ok(auto::auto_get(&b)) });
    router.handle::<ModelAutoSet, _, _>(|b, p| async move { auto::auto_set(&b, p).await });
    router.handle::<ProviderList, _, _>(|b, _| async move { Ok(provider_list(&b)) });
    router.handle::<ProviderUpsert, _, _>(|b, p| async move { provider_upsert(&b, p).await });
    router.handle::<ProviderRemove, _, _>(|b, p| async move { provider_remove(&b, p).await });
    router.handle::<ProviderEnabledSet, _, _>(
        |b, p| async move { provider_enabled_set(&b, p).await },
    );
    router.handle::<ProviderTest, _, _>(|b, p| async move { provider_test(&b, p).await });
    router.handle::<CredentialStatusGet, _, _>(|b, _| async move { credential_status(&b).await });
    router.handle::<CredentialPrompt, _, _>(|b, p| async move { credential_prompt(&b, p).await });
    router.handle::<CredentialDelete, _, _>(|b, p| async move { credential_delete(&b, p).await });
    router.handle::<ModelLocalStatus, _, _>(|b, _| async move { local_status(&b).await });
    router.handle::<ModelLocalPull, _, _>(|b, p| async move { local_pull(b, p) });
}

/// Turns host updates into events of topic `model`, sending full objects.
pub async fn project(bridge: &Arc<Bridge>, event: &AnyEvent) {
    if event.get::<CatalogChanged>().is_some() || event.get::<CredentialChanged>().is_some() {
        sync(bridge).await;
    } else if let Some(recorded) = event.get::<UsageRecorded>()
        && recorded.is_final
    {
        super::usage::recorded(bridge, &recorded.call_id).await;
    }
}

/// Recomputes the views and publishes what changed since the last snapshot.
/// The snapshot, the comparison and the publishes all happen under the models
/// lock, so two concurrent syncs cannot overwrite a newer view or swap events.
async fn sync(bridge: &Bridge) {
    let mut guard = bridge.models.lock();
    sync_locked(bridge, &mut guard);
}

fn sync_locked(bridge: &Bridge, guard: &mut Option<view::Snapshot>) {
    let next = view::snapshot(&bridge.state);
    let Some(previous) = guard.as_ref() else {
        *guard = Some(next);
        return;
    };
    let mut events: Vec<ModelEvent> = Vec::new();
    for status in &next.credentials {
        let old = previous
            .credentials
            .iter()
            .find(|old| old.provider_id == status.provider_id);
        if old != Some(status) {
            events.push(ModelEvent::CredentialChanged(status.clone()));
        }
    }
    for model in &next.models {
        let old = previous
            .models
            .iter()
            .find(|old| old.provider_id == model.provider_id && old.model_id == model.model_id);
        if old != Some(model) {
            events.push(ModelEvent::ModelUpdated(model.clone()));
        }
    }
    for old in &previous.models {
        if !next
            .models
            .iter()
            .any(|model| model.provider_id == old.provider_id && model.model_id == old.model_id)
        {
            events.push(ModelEvent::ModelRemoved {
                provider_id: old.provider_id.clone(),
                model_id: old.model_id.clone(),
            });
        }
    }
    for provider in &next.providers {
        let old = previous
            .providers
            .iter()
            .find(|old| old.provider_id == provider.provider_id);
        if old != Some(provider) {
            events.push(ModelEvent::ProviderUpdated(provider.clone()));
        }
    }
    for old in &previous.providers {
        if !next
            .providers
            .iter()
            .any(|provider| provider.provider_id == old.provider_id)
        {
            events.push(ModelEvent::ProviderRemoved {
                provider_id: old.provider_id.clone(),
            });
        }
    }
    *guard = Some(next);
    for event in &events {
        bridge.hub.publish::<ModelTopic>(None, event);
    }
}

/// `model.list` answers from the cached catalogue at once (never waits on
/// Ollama or a Codex sign-in check); the probe runs in the background and the
/// new models arrive as `model.updated`. Filters by provider when set.
async fn model_list(bridge: &Bridge, params: ModelListParams) -> Result<ModelListResult> {
    bridge.state.models().kick_catalog_probe();
    sync(bridge).await;
    let watermark = bridge.hub.watermark::<ModelTopic>(None);
    let provider = params.provider_id.as_ref().map(|id| id.0.as_str());
    let entries = bridge
        .state
        .gateway
        .list_now()
        .into_iter()
        .filter(|entry| provider.is_none_or(|id| entry.provider_id.as_str() == id))
        .collect();
    Ok(ModelListResult {
        items: view::gateway_model_views(&bridge.state, entries),
        watermark,
    })
}

fn provider_list(bridge: &Bridge) -> ProviderListResult {
    // Learns whether the Codex account is signed in; the answer arrives as
    // `provider.updated`.
    bridge.state.models().kick_catalog_probe();
    let watermark = bridge.hub.watermark::<ModelTopic>(None);
    let models = view::models_from_gateway(&bridge.state);
    ProviderListResult {
        items: view::provider_views(&bridge.state, &models),
        watermark,
    }
}

fn refresh(bridge: Arc<Bridge>, params: ModelRefreshParams) -> Result<JobAccepted> {
    let provider_id = params
        .provider_id
        .map(|id| windagent_types::ProviderId::from(id.0.as_str()));
    if let Some(id) = &provider_id
        && !bridge
            .state
            .gateway
            .providers()
            .iter()
            .any(|provider| &provider.id == id)
    {
        return Err(not_found("Không tìm thấy provider này."));
    }
    let title = match &provider_id {
        Some(id) => format!("Làm mới danh mục model của {}", id.as_str()),
        None => "Làm mới danh mục model".to_string(),
    };
    let host = Arc::clone(&bridge);
    Ok(bridge
        .jobs
        .start::<ModelRefresh, _, _>(title, move |_| async move {
            let count = model_ops::refresh(host.state.models(), provider_id.as_ref())
                .await
                .map_err(error::from_code)?;
            Ok(ModelRefreshResult {
                models: u32::try_from(count).unwrap_or(u32::MAX),
            })
        }))
}

async fn enabled_set(
    bridge: &Bridge,
    params: ModelEnabledSetParams,
) -> Result<ModelEnabledSetResult> {
    if params.models.is_empty() {
        return Err(error::invalid(
            "models",
            "Cần ít nhất một model để đổi trạng thái.",
        ));
    }
    let provider_id = params.provider_id.0.clone();
    let entries = bridge.state.gateway.list();
    for change in &params.models {
        let found = entries.iter().any(|entry| {
            entry.provider_id.as_str() == provider_id
                && entry.model_id.as_str() == change.model_id.0
        });
        if !found {
            return Err(not_found(&format!(
                "Không tìm thấy model {} trong provider này.",
                change.model_id.0
            )));
        }
    }
    let changes: Vec<(windagent_types::ModelRef, bool)> = params
        .models
        .iter()
        .map(|change| {
            let reference = windagent_types::ModelRef {
                provider_id: windagent_types::ProviderId::from(provider_id.as_str()),
                model_id: windagent_types::ModelId::from(change.model_id.0.as_str()),
            };
            let needs_opt_in = !bridge
                .state
                .gateway
                .is_chat_model(&reference.provider_id, &reference.model_id)
                || entries
                    .iter()
                    .find(|entry| {
                        entry.provider_id.as_str() == provider_id
                            && entry.model_id.as_str() == change.model_id.0
                    })
                    .is_some_and(|entry| !(entry.free || entry.local));
            (reference, needs_opt_in)
        })
        .collect();
    bridge
        .state
        .update_model_settings(|settings| {
            for (reference, needs_opt_in) in &changes {
                if params.models.iter().any(|change| {
                    reference.model_id.as_str() == change.model_id.0 && change.enabled
                }) {
                    settings.disabled_models.retain(|model| model != reference);
                    if *needs_opt_in && !settings.enabled_paid_models.contains(reference) {
                        settings.enabled_paid_models.push(reference.clone());
                    }
                } else {
                    settings
                        .enabled_paid_models
                        .retain(|model| model != reference);
                    if !settings.disabled_models.contains(reference) {
                        settings.disabled_models.push(reference.clone());
                    }
                }
            }
        })
        .await
        .map_err(error::from_code)?;
    sync(bridge).await;
    let watermark = bridge.hub.watermark::<ModelTopic>(None);
    let items = view::models_from_gateway(&bridge.state)
        .into_iter()
        .filter(|model| model.provider_id.0 == provider_id)
        .collect();
    Ok(ModelEnabledSetResult { items, watermark })
}

async fn provider_upsert(bridge: &Bridge, params: ProviderUpsertParams) -> Result<Provider> {
    let id = params.provider_id.0.clone();
    check_provider_revision(bridge, &id, params.expected_revision)?;
    model_ops::upsert_provider(
        bridge.state.models(),
        model_ops::UpsertProvider {
            id: windagent_types::ProviderId::from(id.as_str()),
            name: params.name,
            protocol: convert::domain_protocol(params.protocol),
            protocols: params
                .protocols
                .unwrap_or_default()
                .into_iter()
                .map(convert::domain_protocol)
                .collect(),
            base_url: params.base_url,
            auth: domain_auth(params.auth)?,
        },
    )
    .await
    .map_err(error::from_code)?;
    bridge.settled().await;
    view::provider(&bridge.state, &id)
        .ok_or_else(|| error::internal("provider missing after upsert"))
}

async fn provider_remove(bridge: &Bridge, params: ProviderRemoveParams) -> Result<Empty> {
    let id = params.provider_id.0.clone();
    if view::provider(&bridge.state, &id).is_none() {
        return Err(not_found("Không tìm thấy provider này."));
    }
    check_provider_revision(bridge, &id, params.expected_revision)?;
    model_ops::remove_provider(
        bridge.state.models(),
        &windagent_types::ProviderId::from(id.as_str()),
    )
    .await
    .map_err(error::from_code)?;
    bridge.settled().await;
    Ok(Empty {})
}

fn check_provider_revision(bridge: &Bridge, id: &str, expected: Option<SafeU64>) -> Result<()> {
    let Some(expected) = expected else {
        return Ok(());
    };
    let Some(current) = view::provider(&bridge.state, id) else {
        return Ok(());
    };
    if expected.get() != current.revision.get() {
        return Err(conflict(
            "Provider đã thay đổi ở nơi khác. Mở lại rồi thử tiếp.",
            current.revision.get(),
        ));
    }
    Ok(())
}

async fn provider_enabled_set(
    bridge: &Bridge,
    params: ProviderEnabledSetParams,
) -> Result<Provider> {
    let id = params.provider_id.0.clone();
    let current = view::provider(&bridge.state, &id)
        .ok_or_else(|| not_found("Không tìm thấy provider này."))?;
    if let Some(expected) = params.expected_revision
        && expected.get() != current.revision.get()
    {
        return Err(conflict(
            "Provider đã thay đổi ở nơi khác. Mở lại rồi thử tiếp.",
            current.revision.get(),
        ));
    }
    bridge
        .state
        .set_provider_enabled(
            &windagent_types::ProviderId::from(id.as_str()),
            params.enabled,
        )
        .await
        .map_err(|_| error::internal("save provider switch"))?;
    sync(bridge).await;
    view::provider(&bridge.state, &id)
        .ok_or_else(|| error::internal("provider missing after switch"))
}

async fn provider_test(bridge: &Bridge, params: ProviderTestParams) -> Result<ProviderTestResult> {
    let id = params.provider_id.0.clone();
    let result = model_ops::test_provider(
        bridge.state.models(),
        &windagent_types::ProviderId::from(id.as_str()),
    )
    .await
    .map_err(error::from_code)?;
    bridge.settled().await;
    let detail = bridge
        .state
        .recent_api_calls_snapshot()
        .into_iter()
        .find(|entry| {
            entry.source == windagent_gateway_api::ApiCallSource::Probe
                && entry.provider_id.as_str() == id
        })
        .and_then(|entry| entry.error)
        .filter(|text| !text.trim().is_empty());
    let error_code = view::test_error(result.error_code.as_deref());
    sync(bridge).await;
    Ok(ProviderTestResult {
        ok: result.ok,
        latency_ms: result.latency_ms.map(convert::num),
        error: if result.ok { None } else { detail },
        error_code,
        codex_limits: result
            .codex_limits
            .into_iter()
            .map(view::codex_limit)
            .collect(),
    })
}

async fn credential_status(bridge: &Bridge) -> Result<CredentialStatusResult> {
    let watermark = bridge.hub.watermark::<ModelTopic>(None);
    let listed = model_ops::credentials_status(bridge.state.models()).await;
    Ok(CredentialStatusResult {
        items: listed.into_iter().map(credential).collect(),
        watermark,
    })
}

async fn credential_prompt(
    bridge: &Bridge,
    params: CredentialPromptParams,
) -> Result<CredentialPromptResult> {
    let outcome = model_ops::prompt_credential(
        bridge.state.models(),
        &windagent_types::ProviderId::from(params.provider_id.0.as_str()),
        params.parent_hwnd.map_or(0, |value| value.get()),
    )
    .await
    .map_err(error::from_code)?;
    bridge.settled().await;
    let error_code = match outcome.error_code.as_deref() {
        Some("doubled_paste") => Some(CredentialPromptError::DoubledPaste),
        Some("bad_format") => Some(CredentialPromptError::BadFormat),
        Some("codex_login") => Some(CredentialPromptError::SignInFailed),
        Some("codex_missing") => Some(CredentialPromptError::SignInMissing),
        Some("codex_start") => Some(CredentialPromptError::SignInStart),
        Some("codex_timeout") => Some(CredentialPromptError::SignInTimeout),
        Some("codex_busy") => Some(CredentialPromptError::SignInBusy),
        Some("codex_browser") => Some(CredentialPromptError::SignInBrowser),
        Some("codex_catalog") => Some(CredentialPromptError::CatalogUnavailable),
        _ => None,
    };
    Ok(CredentialPromptResult {
        stored: outcome.stored,
        error_code,
    })
}

async fn credential_delete(
    bridge: &Bridge,
    params: CredentialDeleteParams,
) -> Result<CredentialStatus> {
    let id = params.provider_id.0.clone();
    model_ops::delete_credential(
        bridge.state.models(),
        &windagent_types::ProviderId::from(id.as_str()),
    )
    .await
    .map_err(error::from_code)?;
    bridge.settled().await;
    let listed = model_ops::credentials_status(bridge.state.models()).await;
    Ok(listed
        .into_iter()
        .find(|status| status.provider_id.as_str() == id)
        .map(credential)
        .unwrap_or(CredentialStatus {
            provider_id: params.provider_id,
            has_key: false,
        }))
}

async fn local_status(bridge: &Bridge) -> Result<LocalModelStatus> {
    let status = bridge
        .state
        .gateway
        .ollama_status()
        .await
        .map_err(error::from_failure)?;
    Ok(LocalModelStatus {
        running: status.running,
        version: status.version,
        gpu: status.gpu.map(|gpu| GpuInfo {
            name: gpu.name,
            vram_total_mib: convert::num(gpu.vram_total_mib),
            vram_used_mib: convert::num(gpu.vram_used_mib),
        }),
        loaded: status
            .loaded
            .into_iter()
            .map(|loaded| LocalModelLoaded {
                model: loaded.model,
                size_vram_mib: convert::num(loaded.size_vram_mib),
                until_ms: loaded.until_ms.map(convert::num),
            })
            .collect(),
    })
}

fn local_pull(bridge: Arc<Bridge>, params: ModelLocalPullParams) -> Result<JobAccepted> {
    let model = params.model.trim().to_string();
    if model.is_empty() {
        return Err(error::invalid("model", "Tên model không được để trống."));
    }
    let title = format!("Tải model {model}");
    let host = Arc::clone(&bridge);
    Ok(bridge
        .jobs
        .start::<ModelLocalPull, _, _>(title, move |job| async move {
            model_ops::pull_ollama(host.state.models(), &model, |pull| {
                // Steps without a size say 0 of 0.
                if pull.total > 0 {
                    job.progress(Progress {
                        done: SafeU64::new(pull.completed),
                        total: Some(SafeU64::new(pull.total)),
                        label: None,
                    });
                }
            })
            .await
            .map_err(error::from_code)?;
            Ok(Empty {})
        }))
}

fn credential(status: windagent_gateway_api::CredentialStatus) -> CredentialStatus {
    CredentialStatus {
        provider_id: status.provider_id.0.into(),
        has_key: status.has_key,
    }
}

fn not_found(message: &str) -> ApiError {
    ApiError::new(ErrorCode::NotFound, message)
}

pub(super) fn conflict(message: &str, current_revision: u64) -> ApiError {
    ApiError::new(ErrorCode::Conflict, message).with_details(ErrorDetails {
        current_revision: Some(SafeU64::new(current_revision)),
        ..ErrorDetails::default()
    })
}

/// How a provider the user adds or edits sends its key.
fn domain_auth(kind: AuthKind) -> Result<windagent_gateway_api::AuthKind> {
    Ok(match kind {
        AuthKind::Bearer => windagent_gateway_api::AuthKind::Bearer,
        AuthKind::XApiKey => windagent_gateway_api::AuthKind::XApiKey,
        AuthKind::XGoogApiKey => windagent_gateway_api::AuthKind::XGoogApiKey,
        AuthKind::None => windagent_gateway_api::AuthKind::None,
        AuthKind::Account => {
            return Err(error::invalid(
                "auth",
                "Chỉ provider có sẵn mới đăng nhập bằng tài khoản.",
            ));
        }
    })
}
