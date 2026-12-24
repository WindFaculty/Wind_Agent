//! Kiểm tra, áp dụng và lưu cài đặt host; handler v3 và v4 cùng gọi các hàm này.

use std::sync::Arc;

use serde_json::json;
use windagent_setting_api::HostSettings;
use windagent_types::{ErrorCode, Failure};

use crate::state::HostState;
use windagent_host_base::models::Models;

/// Checks settings and the models they name; shared by v3 `settings/update` and v4 `setting.update`.
pub async fn check_settings(state: &Models, settings: &HostSettings) -> Result<(), Failure> {
    windagent_host_base::settings_check::validate_settings(settings)
        .map_err(|message| Failure::new(ErrorCode::InvalidParams, message))?;
    for model in [
        settings.default_model.as_ref(),
        settings.summary_model.as_ref(),
    ]
    .into_iter()
    .flatten()
    .chain(
        settings
            .external_agents
            .iter()
            .filter_map(|entry| entry.model.as_ref()),
    )
    .chain(settings.memory.as_ref().into_iter().flat_map(|memory| {
        [memory.model.as_ref(), memory.fallback_model.as_ref()]
            .into_iter()
            .flatten()
    }))
    .chain(
        settings
            .git_ai
            .as_ref()
            .and_then(|git_ai| git_ai.model_ref.as_ref()),
    )
    .chain(
        settings
            .look_around
            .as_ref()
            .and_then(|value| value.model.as_ref()),
    )
    .chain(
        settings
            .memory
            .as_ref()
            .and_then(|value| value.upkeep.model.as_ref()),
    ) {
        windagent_host_base::models::validate_model(state, model).await?;
    }
    Ok(())
}

/// Applies validated, saved settings to the gateway, loopback, triggers, LSP,
/// MCP and open sessions; shared by v3 `settings/update` and v4 `setting.update`.
pub async fn apply_settings(state: &Arc<HostState>, settings: HostSettings) -> Result<(), Failure> {
    windagent_host_base::models::apply_model_selection(&state.gateway, &settings);
    state
        .gateway
        .configure(settings.routing.clone(), settings.budgets.clone());
    state
        .gateway
        .configure_policy(windagent_host_base::models::gateway_policy(&settings));
    state.gateway.configure_rate_limits(&settings.rate_limits);
    state
        .gateway
        .configure_auto_model(settings.auto_model.clone());
    state
        .loopback
        .configure_web_search(settings.web_search.clone());
    if let Some(driver) = settings
        .browser
        .as_ref()
        .and_then(|browser| browser.driver_decision.as_ref())
        && driver.backend == windagent_gateway_api::DecisionBackend::Ollama
    {
        state.gateway.track_decision_model(&driver.model);
    }
    let previous_skills = state.settings_snapshot().skills;
    if let Ok(mut slot) = state.settings.write() {
        *slot = settings.clone();
    }
    state
        .code
        .configure(settings.lsp.clone().unwrap_or_default())
        .await;
    state
        .extension
        .mcp()
        .sync_configs(settings.mcp_servers.as_deref().unwrap_or(&[]))
        .await;
    state.refresh_sessions_mcp().await;
    let sessions: Vec<Arc<windagent_host_sessions::sessions::SessionActor>> = state
        .sessions
        .read()
        .map(|sessions| sessions.values().cloned().collect())
        .unwrap_or_default();
    for session in sessions {
        let _ = session
            .session
            .set_summary_model(settings.summary_model.clone());
        session
            .session
            .set_command_timeout_s(settings.command_timeout_s.get());
        session
            .session
            .set_max_steps(settings.max_steps.get() as usize);
        session
            .session
            .set_web_search_settings(settings.web_search.clone());
        session.session.set_skills_settings(settings.skills.clone());
        session
            .session
            .set_browser_settings(settings.browser.clone());
        let browser_enabled = settings
            .browser
            .as_ref()
            .map(|browser| browser.enabled)
            .unwrap_or(true);
        let _ = session.session.set_browser_enabled(browser_enabled);
        let memory_enabled = settings
            .memory
            .as_ref()
            .map(|memory| memory.enabled)
            .unwrap_or(true);
        session.session.set_memory_enabled(memory_enabled);
        windagent_host_sessions::sessions::apply_user_rules(&session.session, &settings);
    }
    let skills_changed = settings.skills != previous_skills;
    if skills_changed {
        windagent_host_sessions::ports::extension::notify_all_workspaces_skills_changed(state)
            .await;
    }
    // PH10: apply a new parallel cap / disk threshold right away.
    state.on_parallel_slot_freed();
    // PH20: apply the trigger kill switch / webhook bind+port immediately.
    state.triggers.reconfigure().await;
    if state.company_enabled()
        && let Err(error) =
            windagent_host_schedules::scheduler::company_orch::ensure_company_coordinators(state)
                .await
    {
        state
            .log
            .log("company_coordinator_failed", json!({ "error": error }));
    }
    Ok(())
}

/// `settings/update` (v3): giữ khóa, kiểm tra, lưu rồi áp dụng cài đặt.
pub async fn update(
    state: &Arc<HostState>,
    settings: HostSettings,
) -> Result<HostSettings, Failure> {
    let _guard = state.settings_lock.lock().await;
    check_settings(state.models(), &settings).await?;
    windagent_host_base::base::settings::save_settings(&state.profile_root, &settings)
        .map_err(|_| ErrorCode::Internal)?;
    apply_settings(state, settings.clone()).await?;
    Ok(settings)
}
