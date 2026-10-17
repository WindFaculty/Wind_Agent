//! Router commands: the pre-V1 provider/credential surface (real) plus the V1
//! read surface (stubs owned by `desktop/05-router-dashboard` and
//! `desktop/06-router-provider`).

use tauri::State;
use wind_desktop_app::core::router_telemetry::{DashboardQuery, RequestByIdQuery, RequestsQuery};
use wind_desktop_app::ProviderSettings;

use super::AppState;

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

// -- V1 read/write surface (stubs; owned by desktop/05 and desktop/06) --------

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

// -- desktop/05-router-dashboard: telemetry reads (real) ----------------------

/// Router dashboard: metrics, hourly series and traffic shares over a window.
#[tauri::command]
pub fn router_dashboard_get(
    state: State<AppState>,
    query: Option<DashboardQuery>,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.router_dashboard_get(query.unwrap_or_default()))
}

/// Provider health entries plus the overall status.
#[tauri::command]
pub fn router_health_get(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| core.router_health_get())
}

/// Durable logical requests with optional provider/model/result/session filters.
#[tauri::command]
pub fn router_requests_list(
    state: State<AppState>,
    query: Option<RequestsQuery>,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.router_requests_list(query.unwrap_or_default()))
}

/// One durable request with its attempt chain and previews.
#[tauri::command]
pub fn router_request_get(
    state: State<AppState>,
    query: Option<RequestByIdQuery>,
) -> Result<serde_json::Value, String> {
    let query = query.ok_or_else(|| "requestId is required".to_string())?;
    state.with(|core| core.router_request_get(query))
}

// -- desktop/06-router-provider: read/write surface (stubs) -------------------

stub!(router_providers_list);
stub!(router_provider_get, query);
stub!(router_models_list, query);
stub!(router_credentials_list, query);
stub!(router_provider_save, query);
stub!(router_provider_remove, query);
stub!(router_provider_select, query);
stub!(router_provider_probe, query);
stub!(router_credential_save, query);
stub!(router_credential_delete, query);
