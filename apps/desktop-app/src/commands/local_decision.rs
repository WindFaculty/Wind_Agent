//! Local Decision Model commands (V1). Owner: `desktop/13-local-model-runtime-contract`.
//!
//! Thin Tauri boundary over `AppCore::decision_*`; the engine-agnostic port,
//! the runtime registry and the durable decision trace live in
//! `wind_runtime::decision` (leaf crate `wind-decision` + SQLite repository in
//! `wind-adapters`). The engine is deliberately not locked: `desktop/15`
//! registers the benchmark winner in the composition root.
//!
//! Arity is frozen by `src/bindings.ts` / the Foundation stubs; `tests/ui_contract.rs`
//! reconciles it.

use tauri::State;
use wind_desktop_app::AppError;
use wind_runtime::decision::{DecisionLogsQuery, DecisionRecordsQuery, RuntimeLoadQuery};

use super::AppState;

fn encode<T: serde::Serialize>(value: T) -> Result<serde_json::Value, AppError> {
    serde_json::to_value(value).map_err(|error| AppError::State(error.to_string()))
}

#[tauri::command]
pub fn decision_status_get(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| encode(core.decision_status()?))
}

#[tauri::command]
pub fn decision_records_list(
    state: State<AppState>,
    query: Option<DecisionRecordsQuery>,
) -> Result<serde_json::Value, String> {
    state.with(|core| encode(core.decision_records(query.unwrap_or_default())?))
}

#[tauri::command]
pub fn decision_logs_list(
    state: State<AppState>,
    query: Option<DecisionLogsQuery>,
) -> Result<serde_json::Value, String> {
    state.with(|core| encode(core.decision_logs(query.unwrap_or_default())?))
}

#[tauri::command]
pub fn decision_metrics_get(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| encode(core.decision_metrics()?))
}

#[tauri::command]
pub fn decision_runtime_get(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| encode(core.decision_runtime()?))
}

#[tauri::command]
pub fn decision_runtime_load(
    state: State<AppState>,
    query: Option<RuntimeLoadQuery>,
) -> Result<serde_json::Value, String> {
    state.with(|core| encode(core.decision_runtime_load(query.unwrap_or_default())?))
}

#[tauri::command]
pub fn decision_runtime_unload(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| encode(core.decision_runtime_unload()?))
}

#[tauri::command]
pub fn decision_benchmarks_list(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| encode(core.decision_benchmarks()?))
}
