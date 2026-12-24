//! Nghiệp vụ `mcp/*`: cấu hình server, lưu bí mật, nhập cấu hình, đăng nhập
//! và khởi động lại. Handler v3 và v4 cùng gọi các hàm này.

use std::collections::BTreeMap;
use std::sync::Arc;

use windagent_extension_api::{McpServerConfig, McpServerState, McpServerView, McpTransport};
use windagent_types::ErrorCode;

use super::Sessions;

pub(crate) async fn list(state: &Sessions) -> Vec<McpServerView> {
    state.mcp.list_views().await
}

pub(crate) async fn upsert(
    state: &Sessions,
    server: McpServerConfig,
    secrets: Option<BTreeMap<String, String>>,
) -> Result<String, ErrorCode> {
    let _guard = state.settings_lock.lock().await;

    let (config, secrets_to_store) =
        crate::mcp::import::prepare_upsert(state.profile, server, secrets)
            .map_err(|_| ErrorCode::InvalidParams)?;
    let server_id = config.id.clone();

    for (target, value) in &secrets_to_store {
        state
            .mcp_credentials
            .write(target, value)
            .map_err(|_| ErrorCode::Internal)?;
    }

    let mut next_settings = state.settings_snapshot();
    let servers = next_settings.mcp_servers.get_or_insert_with(Vec::new);
    if let Some(existing) = servers.iter_mut().find(|s| s.id == server_id) {
        *existing = config;
    } else {
        servers.push(config);
    }
    crate::settings_check::validate_settings(&next_settings)
        .map_err(|_| ErrorCode::InvalidParams)?;
    crate::base::settings::save_settings(&state.profile_root, &next_settings)
        .map_err(|_| ErrorCode::Internal)?;
    let updated_configs = next_settings.mcp_servers.clone().unwrap_or_default();
    if let Ok(mut slot) = state.settings.write() {
        *slot = next_settings;
    }

    state.mcp.sync_configs(&updated_configs).await;
    state.refresh_sessions_mcp().await;
    Ok(server_id)
}

pub(crate) async fn remove(state: &Sessions, server_id: &str) -> Result<(), ErrorCode> {
    let _guard = state.settings_lock.lock().await;

    let mut next_settings = state.settings_snapshot();
    let servers = next_settings.mcp_servers.get_or_insert_with(Vec::new);
    let Some(pos) = servers.iter().position(|s| s.id == server_id) else {
        return Err(ErrorCode::NotFound);
    };
    let removed = servers.remove(pos);

    crate::base::settings::save_settings(&state.profile_root, &next_settings)
        .map_err(|_| ErrorCode::Internal)?;
    let updated_configs = next_settings.mcp_servers.clone().unwrap_or_default();
    if let Ok(mut slot) = state.settings.write() {
        *slot = next_settings;
    }

    // Clean up declared env/header and OAuth/PAT credentials for this server.
    // Remembered tool approvals in mcp-approvals.json are intentionally kept (SEC-G5-004).
    let var_refs = match &removed.transport {
        McpTransport::Stdio { env, .. } => env.as_slice(),
        McpTransport::Http { headers, .. } => headers.as_slice(),
    };
    for var in var_refs {
        let _ = state.mcp_credentials.delete(&var.credential);
    }
    let _ = crate::mcp::oauth::clear_server_auth_credentials(
        state.profile,
        &removed.id,
        state.mcp_credentials.as_ref(),
    );

    state.mcp.sync_configs(&updated_configs).await;
    state.refresh_sessions_mcp().await;
    Ok(())
}

pub(crate) async fn import(state: &Sessions, config_json: &str) -> Result<Vec<String>, ErrorCode> {
    let _guard = state.settings_lock.lock().await;

    let imported = crate::mcp::import::parse_mcp_import(state.profile, config_json)
        .map_err(|_| ErrorCode::InvalidParams)?;

    for item in &imported {
        for (target, value) in &item.secrets {
            state
                .mcp_credentials
                .write(target, value)
                .map_err(|_| ErrorCode::Internal)?;
        }
    }

    let mut next_settings = state.settings_snapshot();
    let servers = next_settings.mcp_servers.get_or_insert_with(Vec::new);
    let mut server_ids = Vec::with_capacity(imported.len());
    for item in imported {
        server_ids.push(item.config.id.clone());
        if let Some(existing) = servers.iter_mut().find(|s| s.id == item.config.id) {
            *existing = item.config;
        } else {
            servers.push(item.config);
        }
    }
    crate::settings_check::validate_settings(&next_settings)
        .map_err(|_| ErrorCode::InvalidParams)?;
    crate::base::settings::save_settings(&state.profile_root, &next_settings)
        .map_err(|_| ErrorCode::Internal)?;
    let updated_configs = next_settings.mcp_servers.clone().unwrap_or_default();
    if let Ok(mut slot) = state.settings.write() {
        *slot = next_settings;
    }

    state.mcp.sync_configs(&updated_configs).await;
    state.refresh_sessions_mcp().await;
    Ok(server_ids)
}

pub(crate) async fn login(state: &Sessions, server_id: &str) -> Result<bool, ErrorCode> {
    state.mcp.start_login(server_id).await
}

pub(crate) async fn logout(state: &Sessions, server_id: &str) -> Result<(), ErrorCode> {
    state.mcp.logout(server_id).await?;
    state.refresh_sessions_mcp().await;
    Ok(())
}

pub(crate) async fn restart(
    state: &Arc<Sessions>,
    server_id: &str,
) -> Result<McpServerState, ErrorCode> {
    let refresh_state = Arc::clone(state);
    let server_state = state
        .mcp
        .restart_server(server_id, async move {
            refresh_state.refresh_sessions_mcp().await;
        })
        .await?;
    state.refresh_sessions_mcp().await;
    Ok(server_state)
}
