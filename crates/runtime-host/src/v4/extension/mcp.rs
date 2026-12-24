//! `mcp.*`: configured MCP servers, their state and secret-free views.

use windagent_api_v4::error::{ApiError, ErrorCode, ErrorDetails};
use windagent_api_v4::ns::extension::{
    ExtensionEvent, ExtensionTopic, McpImport, McpImportParams, McpImportResult, McpList,
    McpListResult, McpLogin, McpLogout, McpRemove, McpRestart, McpServer, McpServerInput,
    McpServerParams, McpTimeouts, McpTransport as V4Transport, McpUpsert, McpUpsertParams, McpVar,
};
use windagent_api_v4::value::{Empty, SafeU64};
use windagent_protocol::v3;
use windagent_rpc::Router;

use super::super::{Bridge, Result, convert, error};
use super::publish;
use crate::base::Base;
use crate::mcp::naming::{derive_var_credential_target, validate_server_id};

pub(super) fn register(router: &mut Router<Bridge>) {
    router.handle::<McpList, _, _>(|b, _| async move { list(&b).await });
    router.handle::<McpUpsert, _, _>(|b, p| async move { upsert(&b, p).await });
    router.handle::<McpRemove, _, _>(|b, p| async move { remove(&b, p).await });
    router.handle::<McpImport, _, _>(|b, p| async move { import(&b, p).await });
    router.handle::<McpLogin, _, _>(|b, p| async move { login(&b, p).await });
    router.handle::<McpLogout, _, _>(|b, p| async move { logout(&b, p).await });
    router.handle::<McpRestart, _, _>(|b, p| async move { restart(&b, p).await });
}

fn transport_view(state: &crate::sessions::Sessions, transport: &v3::McpTransport) -> V4Transport {
    let var = |entry: &v3::McpVarRef| McpVar {
        name: entry.name.clone(),
        has_value: state.mcp_credentials.exists(&entry.credential),
    };
    match transport {
        v3::McpTransport::Stdio { command, args, env } => V4Transport::Stdio {
            command: command.clone(),
            args: args.clone(),
            env: env.iter().map(var).collect(),
        },
        v3::McpTransport::Http { url, headers } => V4Transport::Http {
            url: url.clone(),
            headers: headers.iter().map(var).collect(),
        },
    }
}

fn timeouts_view(timeouts: &v3::McpTimeouts) -> McpTimeouts {
    McpTimeouts {
        start_ms: timeouts.start_ms.map(convert::num),
        catalog_ms: timeouts.catalog_ms.map(convert::num),
        tool_ms: timeouts.tool_ms.map(convert::num),
    }
}

fn timeouts_v3(timeouts: &McpTimeouts) -> v3::McpTimeouts {
    v3::McpTimeouts {
        start_ms: timeouts.start_ms.map(convert::v3_num),
        catalog_ms: timeouts.catalog_ms.map(convert::v3_num),
        tool_ms: timeouts.tool_ms.map(convert::v3_num),
    }
}

/// Revision of the configuration a page shows: transport, switch and timeouts.
/// Transient state, tool counts and errors do not take part.
fn revision_of(
    server_id: &str,
    transport: &V4Transport,
    enabled: bool,
    timeouts: Option<&McpTimeouts>,
) -> SafeU64 {
    convert::revision(&serde_json::json!({
        "server_id": server_id,
        "transport": transport,
        "enabled": enabled,
        "timeouts": timeouts,
    }))
}

fn server_view(state: &crate::sessions::Sessions, view: &v3::McpServerView) -> McpServer {
    let transport = transport_view(state, &view.transport);
    let timeouts = view.timeouts.as_ref().map(timeouts_view);
    let revision = revision_of(&view.id, &transport, view.enabled, timeouts.as_ref());
    McpServer {
        server_id: view.id.clone(),
        transport,
        enabled: view.enabled,
        timeouts,
        state: convert::mcp_server_state(view.state),
        protocol_version: view.protocol_version.clone(),
        tool_count: view.tool_count,
        read_only_tools: view.read_only_tools,
        ask_tools: view.ask_tools,
        error: view.error.clone(),
        revision,
    }
}

async fn view_of(state: &crate::sessions::Sessions, server_id: &str) -> Option<McpServer> {
    state
        .mcp
        .list_views()
        .await
        .into_iter()
        .find(|view| view.id == server_id)
        .map(|view| server_view(state, &view))
}

/// A server state changed: sends its full current view.
pub(super) async fn status_changed(bridge: &Bridge, server_id: &str) {
    let _ = send_view(bridge, server_id).await;
}

/// Reads a server and sends it on the topic as one step.
async fn send_view(bridge: &Bridge, server_id: &str) -> Option<McpServer> {
    let _sending = bridge.extensions.sending.lock().await;
    let server = view_of(&bridge.state, server_id).await?;
    publish(bridge, &ExtensionEvent::McpUpdated(server.clone()));
    Some(server)
}

fn conflict(message: &str, current_revision: SafeU64) -> ApiError {
    ApiError::new(ErrorCode::Conflict, message).with_details(ErrorDetails {
        current_revision: Some(current_revision),
        ..ErrorDetails::default()
    })
}

fn var_ref(state: &Base, server_id: &str, name: &str, field: &str) -> Result<v3::McpVarRef> {
    let trimmed = name.trim();
    let credential = derive_var_credential_target(state.profile, server_id, trimmed)
        .map_err(|message| error::invalid(field, &message))?;
    Ok(v3::McpVarRef {
        name: trimmed.to_string(),
        credential,
    })
}

fn config_from_input(state: &Base, input: &McpServerInput) -> Result<v3::McpServerConfig> {
    let server_id = validate_server_id(&input.server_id)
        .map_err(|message| error::invalid("server.server_id", &message))?;
    let transport = match &input.transport {
        windagent_api_v4::ns::extension::McpTransportInput::Stdio { command, args, env } => {
            let mut refs = Vec::with_capacity(env.len());
            for name in env {
                refs.push(var_ref(state, &server_id, name, "server.transport.env")?);
            }
            v3::McpTransport::Stdio {
                command: command.trim().to_string(),
                args: args.clone(),
                env: refs,
            }
        }
        windagent_api_v4::ns::extension::McpTransportInput::Http { url, headers } => {
            let mut refs = Vec::with_capacity(headers.len());
            for name in headers {
                refs.push(var_ref(
                    state,
                    &server_id,
                    name,
                    "server.transport.headers",
                )?);
            }
            v3::McpTransport::Http {
                url: url.trim().to_string(),
                headers: refs,
            }
        }
    };
    Ok(v3::McpServerConfig {
        id: server_id,
        transport,
        enabled: input.enabled,
        timeouts: input.timeouts.as_ref().map(timeouts_v3),
    })
}

async fn list(bridge: &Bridge) -> Result<McpListResult> {
    let watermark = bridge.hub.watermark::<ExtensionTopic>(None);
    let listed: v3::McpListResult = bridge.v3("mcp/list", &v3::McpListParams {}).await?;
    Ok(McpListResult {
        items: listed
            .servers
            .iter()
            .map(|view| server_view(&bridge.state, view))
            .collect(),
        watermark,
    })
}

async fn upsert(bridge: &Bridge, params: McpUpsertParams) -> Result<McpServer> {
    let config = config_from_input(&bridge.state, &params.server)?;
    if let Some(expected) = params.expected_revision
        && let Some(current) = view_of(&bridge.state, &config.id).await
        && expected != current.revision
    {
        return Err(conflict(
            "Server này đã thay đổi. Mở lại rồi thử tiếp.",
            current.revision,
        ));
    }
    let request = v3::McpUpsertParams {
        server: config,
        secrets: params.secrets,
    };
    let _: v3::McpUpsertResult = bridge.v3("mcp/upsert", &request).await?;
    changed_view(bridge, &request.server.id).await
}

async fn remove(bridge: &Bridge, params: McpServerParams) -> Result<Empty> {
    let request = v3::McpRemoveParams {
        server_id: params.server_id.clone(),
    };
    let _: v3::McpRemoveResult = bridge.v3("mcp/remove", &request).await?;
    bridge.settled().await;
    let _sending = bridge.extensions.sending.lock().await;
    if view_of(&bridge.state, &params.server_id).await.is_some() {
        // Added again in the meantime: its own event says so.
        return Ok(Empty {});
    }
    publish(
        bridge,
        &ExtensionEvent::McpRemoved {
            server_id: params.server_id,
        },
    );
    Ok(Empty {})
}

async fn import(bridge: &Bridge, params: McpImportParams) -> Result<McpImportResult> {
    let request = v3::McpImportParams {
        config_json: params.config_json,
    };
    let result: v3::McpImportResult = bridge.v3("mcp/import", &request).await?;
    bridge.settled().await;
    let mut servers = Vec::with_capacity(result.server_ids.len());
    for server_id in &result.server_ids {
        servers.push(
            send_view(bridge, server_id)
                .await
                .ok_or_else(|| error::internal("imported server missing from the list"))?,
        );
    }
    Ok(McpImportResult { servers })
}

async fn changed_view(bridge: &Bridge, server_id: &str) -> Result<McpServer> {
    bridge.settled().await;
    send_view(bridge, server_id)
        .await
        .ok_or_else(|| error::internal("server missing after change"))
}

async fn login(bridge: &Bridge, params: McpServerParams) -> Result<McpServer> {
    let request = v3::McpLoginParams {
        server_id: params.server_id.clone(),
    };
    let _: v3::McpLoginResult = bridge.v3("mcp/login", &request).await?;
    changed_view(bridge, &params.server_id).await
}

async fn logout(bridge: &Bridge, params: McpServerParams) -> Result<McpServer> {
    let request = v3::McpLogoutParams {
        server_id: params.server_id.clone(),
    };
    let _: v3::McpLogoutResult = bridge.v3("mcp/logout", &request).await?;
    changed_view(bridge, &params.server_id).await
}

async fn restart(bridge: &Bridge, params: McpServerParams) -> Result<McpServer> {
    let request = v3::McpRestartParams {
        server_id: params.server_id.clone(),
    };
    let _: v3::McpRestartResult = bridge.v3("mcp/restart", &request).await?;
    changed_view(bridge, &params.server_id).await
}
