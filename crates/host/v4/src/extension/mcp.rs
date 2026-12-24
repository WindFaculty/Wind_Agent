//! `mcp.*`: configured MCP servers, their state and secret-free views.

use windagent_api_v4::error::{ApiError, ErrorCode, ErrorDetails};
use windagent_api_v4::ns::extension::{
    ExtensionEvent, ExtensionTopic, McpImport, McpImportParams, McpImportResult, McpList,
    McpListResult, McpLogin, McpLogout, McpRemove, McpRestart, McpServer, McpServerInput,
    McpServerParams, McpTimeouts, McpTransport as V4Transport, McpUpsert, McpUpsertParams, McpVar,
};
use windagent_api_v4::value::{Empty, SafeU64};
use windagent_rpc::Router;

use super::super::{Bridge, Result, convert, error};
use super::publish;
use windagent_extension::mcp::naming::{derive_var_credential_target, validate_server_id};
use windagent_host_base::base::Base;

pub(super) fn register(router: &mut Router<Bridge>) {
    router.handle::<McpList, _, _>(|b, _| async move { list(&b).await });
    router.handle::<McpUpsert, _, _>(|b, p| async move { upsert(&b, p).await });
    router.handle::<McpRemove, _, _>(|b, p| async move { remove(&b, p).await });
    router.handle::<McpImport, _, _>(|b, p| async move { import(&b, p).await });
    router.handle::<McpLogin, _, _>(|b, p| async move { login(&b, p).await });
    router.handle::<McpLogout, _, _>(|b, p| async move { logout(&b, p).await });
    router.handle::<McpRestart, _, _>(|b, p| async move { restart(&b, p).await });
}

fn transport_view(
    state: &windagent_host_sessions::sessions::Sessions,
    transport: &windagent_extension_api::McpTransport,
) -> V4Transport {
    let var = |entry: &windagent_extension_api::McpVarRef| McpVar {
        name: entry.name.clone(),
        has_value: state.extension.credentials().exists(&entry.credential),
    };
    match transport {
        windagent_extension_api::McpTransport::Stdio { command, args, env } => V4Transport::Stdio {
            command: command.clone(),
            args: args.clone(),
            env: env.iter().map(var).collect(),
        },
        windagent_extension_api::McpTransport::Http { url, headers } => V4Transport::Http {
            url: url.clone(),
            headers: headers.iter().map(var).collect(),
        },
    }
}

fn timeouts_view(timeouts: &windagent_extension_api::McpTimeouts) -> McpTimeouts {
    McpTimeouts {
        start_ms: timeouts.start_ms.map(convert::num),
        catalog_ms: timeouts.catalog_ms.map(convert::num),
        tool_ms: timeouts.tool_ms.map(convert::num),
    }
}

fn timeouts_domain(timeouts: &McpTimeouts) -> windagent_extension_api::McpTimeouts {
    windagent_extension_api::McpTimeouts {
        start_ms: timeouts.start_ms.map(convert::domain_num),
        catalog_ms: timeouts.catalog_ms.map(convert::domain_num),
        tool_ms: timeouts.tool_ms.map(convert::domain_num),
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

fn server_view(
    state: &windagent_host_sessions::sessions::Sessions,
    view: &windagent_extension_api::McpServerView,
) -> McpServer {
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

async fn view_of(
    state: &windagent_host_sessions::sessions::Sessions,
    server_id: &str,
) -> Option<McpServer> {
    state
        .extension
        .list_mcp_servers()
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

fn var_ref(
    state: &Base,
    server_id: &str,
    name: &str,
    field: &str,
) -> Result<windagent_extension_api::McpVarRef> {
    let trimmed = name.trim();
    let credential = derive_var_credential_target(state.profile, server_id, trimmed)
        .map_err(|message| error::invalid(field, &message))?;
    Ok(windagent_extension_api::McpVarRef {
        name: trimmed.to_string(),
        credential,
    })
}

fn config_from_input(
    state: &Base,
    input: &McpServerInput,
) -> Result<windagent_extension_api::McpServerConfig> {
    let server_id = validate_server_id(&input.server_id)
        .map_err(|message| error::invalid("server.server_id", &message))?;
    let transport = match &input.transport {
        windagent_api_v4::ns::extension::McpTransportInput::Stdio { command, args, env } => {
            let mut refs = Vec::with_capacity(env.len());
            for name in env {
                refs.push(var_ref(state, &server_id, name, "server.transport.env")?);
            }
            windagent_extension_api::McpTransport::Stdio {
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
            windagent_extension_api::McpTransport::Http {
                url: url.trim().to_string(),
                headers: refs,
            }
        }
    };
    Ok(windagent_extension_api::McpServerConfig {
        id: server_id,
        transport,
        enabled: input.enabled,
        timeouts: input.timeouts.as_ref().map(timeouts_domain),
    })
}

async fn list(bridge: &Bridge) -> Result<McpListResult> {
    let watermark = bridge.hub.watermark::<ExtensionTopic>(None);
    let listed = bridge.state.extension.list_mcp_servers().await;
    Ok(McpListResult {
        items: listed
            .iter()
            .map(|view| server_view(&bridge.state, view))
            .collect(),
        watermark,
    })
}

async fn upsert(bridge: &Bridge, params: McpUpsertParams) -> Result<McpServer> {
    let config = config_from_input(&bridge.state, &params.server)?;
    let server_id = config.id.clone();
    if let Some(expected) = params.expected_revision
        && let Some(current) = view_of(&bridge.state, &server_id).await
        && expected != current.revision
    {
        return Err(conflict(
            "Server này đã thay đổi. Mở lại rồi thử tiếp.",
            current.revision,
        ));
    }
    bridge
        .state
        .extension
        .put_mcp_server(config, params.secrets)
        .await
        .map_err(error::from_code)?;
    changed_view(bridge, &server_id).await
}

async fn remove(bridge: &Bridge, params: McpServerParams) -> Result<Empty> {
    bridge
        .state
        .extension
        .remove_mcp_server(&params.server_id)
        .await
        .map_err(error::from_code)?;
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
    let server_ids = bridge
        .state
        .extension
        .import_mcp_servers(&params.config_json)
        .await
        .map_err(error::from_code)?;
    bridge.settled().await;
    let mut servers = Vec::with_capacity(server_ids.len());
    for server_id in &server_ids {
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
    bridge
        .state
        .extension
        .log_in_to_mcp_server(&params.server_id)
        .await
        .map_err(error::from_code)?;
    changed_view(bridge, &params.server_id).await
}

async fn logout(bridge: &Bridge, params: McpServerParams) -> Result<McpServer> {
    bridge
        .state
        .extension
        .log_out_of_mcp_server(&params.server_id)
        .await
        .map_err(error::from_code)?;
    changed_view(bridge, &params.server_id).await
}

async fn restart(bridge: &Bridge, params: McpServerParams) -> Result<McpServer> {
    bridge
        .state
        .extension
        .restart_mcp_server(&params.server_id)
        .await
        .map_err(error::from_code)?;
    changed_view(bridge, &params.server_id).await
}
