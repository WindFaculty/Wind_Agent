//! Router commands: the pre-V1 provider/credential surface (real) plus the V1
//! read/write surface (owned by `desktop/05-router-dashboard` and
//! `desktop/06-router-provider`).
//!
//! The V1 provider-side commands are real since `desktop/06-router-provider`;
//! they administer the workspace `config/router.json` (see
//! `core/router_v1/mod.rs`). The V1 telemetry commands (`router_dashboard_get`,
//! `router_requests_list`, `router_request_get`, `router_health_get`) remain
//! stubs owned by `desktop/05-router-dashboard`.

use tauri::State;
use wind_desktop_app::{
    AppError, CredentialIdQuery, CredentialSaveQuery, ProviderFilterQuery, ProviderIdQuery,
    ProviderSaveQuery, ProviderSettings,
};

use super::AppState;

fn encode<T: serde::Serialize>(value: T) -> Result<serde_json::Value, AppError> {
    serde_json::to_value(value).map_err(|error| AppError::State(error.to_string()))
}

// -- Pre-V1 surface (real; declared in UNUSED_COMMANDS while branches migrate) --

/// Everything the old Router tab rendered: provider cards, metrics and sessions.
#[tauri::command]
pub fn router_snapshot(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let snapshot = core.router_snapshot()?;
        Ok(serde_json::to_value(snapshot).unwrap_or(serde_json::Value::Null))
    })
}

/// Durable token and cost totals, optionally scoped to one session.
#[tauri::command]
pub fn router_usage(
    state: State<AppState>,
    task_id: Option<String>,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let usage = core.router_usage(task_id.as_deref());
        Ok(serde_json::to_value(usage).unwrap_or(serde_json::Value::Null))
    })
}

/// Persist one provider's settings and re-point the workspace profile at it.
#[tauri::command]
pub fn router_save_provider(
    state: State<AppState>,
    settings: ProviderSettings,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        core.router_save_provider(settings)?;
        let snapshot = core.router_snapshot()?;
        Ok(serde_json::to_value(snapshot).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn router_remove_provider(
    state: State<AppState>,
    provider: String,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        core.router_remove_provider(&provider)?;
        let snapshot = core.router_snapshot()?;
        Ok(serde_json::to_value(snapshot).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn router_select_provider(
    state: State<AppState>,
    provider: String,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        core.router_select_provider(&provider)?;
        let snapshot = core.router_snapshot()?;
        Ok(serde_json::to_value(snapshot).unwrap_or(serde_json::Value::Null))
    })
}

/// Time a TCP connect to a provider endpoint. Not an API round trip; the note
/// says so and the UI shows it verbatim.
#[tauri::command]
pub fn router_probe(state: State<AppState>, endpoint: String) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let probe = core.router_probe(&endpoint);
        Ok(serde_json::to_value(probe).unwrap_or(serde_json::Value::Null))
    })
}

/// Store a credential for one named provider, rather than the single
/// `CREDENTIAL_PROVIDER` that onboarding pins.
#[tauri::command]
pub fn router_save_credential(
    state: State<AppState>,
    provider: String,
    secret: String,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let status = core.save_provider_credential(&provider, &secret)?;
        Ok(serde_json::to_value(status).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn router_delete_credential(
    state: State<AppState>,
    provider: String,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let status = core.delete_provider_credential(&provider)?;
        Ok(serde_json::to_value(status).unwrap_or(serde_json::Value::Null))
    })
}

// -- V1 surface: provider / model / credential administration (real) ---------

#[tauri::command]
pub fn router_providers_list(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| encode(core.router_providers_v1()?))
}

#[tauri::command]
pub fn router_provider_get(
    state: State<AppState>,
    query: ProviderIdQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| encode(core.router_provider_v1(&query.provider_id)?))
}

#[tauri::command]
pub fn router_models_list(
    state: State<AppState>,
    query: Option<ProviderFilterQuery>,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let provider_id = query.and_then(|query| query.provider_id);
        encode(core.router_models_v1(provider_id.as_deref())?)
    })
}

#[tauri::command]
pub fn router_credentials_list(
    state: State<AppState>,
    query: Option<ProviderFilterQuery>,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let provider_id = query.and_then(|query| query.provider_id);
        encode(core.router_credentials_v1(provider_id.as_deref())?)
    })
}

#[tauri::command]
pub fn router_provider_save(
    state: State<AppState>,
    query: ProviderSaveQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| encode(core.router_provider_save_v1(&query)?))
}

#[tauri::command]
pub fn router_provider_remove(
    state: State<AppState>,
    query: ProviderIdQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let removed = core.router_provider_remove_v1(&query.provider_id)?;
        encode(serde_json::json!({ "removed": removed }))
    })
}

#[tauri::command]
pub fn router_provider_select(
    state: State<AppState>,
    query: ProviderIdQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let selected = core.router_provider_select_v1(&query.provider_id)?;
        encode(serde_json::json!({ "selected": selected }))
    })
}

#[tauri::command]
pub fn router_provider_probe(
    state: State<AppState>,
    query: ProviderIdQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| encode(core.router_provider_probe_v1(&query.provider_id)?))
}

#[tauri::command]
pub fn router_credential_save(
    state: State<AppState>,
    query: CredentialSaveQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| encode(core.router_credential_save_v1(&query)?))
}

#[tauri::command]
pub fn router_credential_delete(
    state: State<AppState>,
    query: CredentialIdQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let deleted = core.router_credential_delete_v1(&query.provider_id, &query.credential_id)?;
        encode(serde_json::json!({ "deleted": deleted }))
    })
}

// -- V1 telemetry surface (stubs; owned by desktop/05-router-dashboard) -------

macro_rules! stub {
    ($name:ident) => {
        #[tauri::command]
        pub fn $name() -> Result<serde_json::Value, String> {
            Err(super::not_implemented(stringify!($name)))
        }
    };
    ($name:ident, query) => {
        #[tauri::command]
        pub fn $name(query: Option<serde_json::Value>) -> Result<serde_json::Value, String> {
            let _ = query;
            Err(super::not_implemented(stringify!($name)))
        }
    };
}

stub!(router_dashboard_get, query);
stub!(router_requests_list, query);
stub!(router_request_get, query);
stub!(router_health_get);
