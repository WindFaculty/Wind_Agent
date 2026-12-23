//! Protocol v3 RPC infrastructure: framed reader, single-owner writer, method
//! router, notification streams and shutdown (DES-G3-002, DES-G3-005,
//! DES-G3-020, DES-G3-062).

mod context;
pub(crate) mod handlers;

use std::{collections::HashMap, future::Future, io, pin::Pin, sync::Arc};

use serde_json::{Map, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use windagent_platform::trace;
use windagent_protocol::{
    JSON_RPC,
    v3::{
        CAPABILITIES, CODEGRAPH_STATUS, ClientMethod, DEFAULT_MAX_FRAME_BYTES, ErrorCode, HEALTH,
        INITIALIZE, RpcError, SHUTDOWN,
    },
};

use crate::host::HostRuntime;

pub(crate) use context::{Handler, HostContext};
pub use context::{HostEvent, Notifier, ShutdownHook};

#[derive(Clone, Copy)]
enum HandlerEntry {
    Standard(Handler),
    Detailed(fn(Arc<HostContext>, Value) -> DetailedFuture),
}

pub(crate) type DetailedFuture = Pin<Box<dyn Future<Output = Result<Value, RpcError>> + Send>>;

#[derive(Clone, Copy)]
pub(crate) struct RegisteredHandler {
    capability: &'static str,
    handler: HandlerEntry,
}

#[derive(Default)]
pub(crate) struct Router {
    entries: HashMap<&'static str, RegisteredHandler>,
}

impl Router {
    pub(crate) fn register(
        &mut self,
        method: &'static str,
        capability: &'static str,
        handler: Handler,
    ) {
        self.entries.insert(
            method,
            RegisteredHandler {
                capability,
                handler: HandlerEntry::Standard(handler),
            },
        );
    }

    pub(crate) fn register_detailed(
        &mut self,
        method: &'static str,
        capability: &'static str,
        handler: fn(Arc<HostContext>, Value) -> DetailedFuture,
    ) {
        self.entries.insert(
            method,
            RegisteredHandler {
                capability,
                handler: HandlerEntry::Detailed(handler),
            },
        );
    }

    fn entry(&self, method: &str) -> Option<&RegisteredHandler> {
        self.entries.get(method)
    }

    /// Runs one handler. `None` when the method has none.
    pub(crate) fn call(
        &self,
        context: Arc<HostContext>,
        method: &str,
        params: Value,
    ) -> Option<DetailedFuture> {
        Some(match self.entry(method)?.handler {
            HandlerEntry::Standard(handler) => {
                let reply = handler(context, params);
                Box::pin(async move { reply.await.map_err(RpcError::from_code) })
            }
            HandlerEntry::Detailed(handler) => handler(context, params),
        })
    }

    /// Capability groups for which this host actually registered a handler.
    fn available_capabilities(&self) -> Vec<String> {
        CAPABILITIES
            .iter()
            .filter(|capability| {
                self.entries
                    .values()
                    .any(|entry| entry.capability == **capability)
            })
            .map(|capability| (*capability).to_string())
            .collect()
    }
}

/// Rejects frames larger than the negotiated limit. The body is consumed when
/// it is small enough to recover the request id, so the connection can continue
/// after a `frame_too_large` response (GAP-10).
const MAX_OVERSIZE_RECOVERY_BYTES: usize = 16 * 1024 * 1024;

enum Incoming {
    Body(Vec<u8>),
    Oversize { body: Option<Vec<u8>> },
}

/// Mirrors the F0a `v3::read_frame` codec but returns an oversize body instead
/// of an error, so the router can answer `frame_too_large` and keep the stream
/// aligned (GAP-10).
async fn read_incoming<R: AsyncRead + Unpin>(
    reader: &mut R,
    max_frame_bytes: usize,
) -> io::Result<Option<Incoming>> {
    let mut length = [0u8; 4];
    if reader.read(&mut length[..1]).await? == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut length[1..]).await?;
    let size = u32::from_le_bytes(length) as usize;

    if size > 0 && size <= max_frame_bytes {
        let mut body = vec![0u8; size];
        reader.read_exact(&mut body).await?;
        return Ok(Some(Incoming::Body(body)));
    }

    if size == 0 || size > MAX_OVERSIZE_RECOVERY_BYTES {
        return Ok(Some(Incoming::Oversize { body: None }));
    }
    let mut body = vec![0u8; size];
    reader.read_exact(&mut body).await?;
    Ok(Some(Incoming::Oversize { body: Some(body) }))
}

fn extract_id(body: &[u8]) -> Option<u64> {
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|value| value.get("id").and_then(Value::as_u64))
}

fn parse_client_method(method: &str) -> Option<ClientMethod> {
    serde_json::from_value(Value::String(method.to_string())).ok()
}

/// Serve one already-connected v3 peer. Requests run in their own task, so slow
/// handlers never block the reader and responses may be out of order.
pub async fn serve<R, W>(
    mut input: R,
    output: W,
    runtime: Arc<HostRuntime>,
    state: Arc<crate::state::HostState>,
) -> io::Result<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (sender, writer_task) =
        context::FrameSender::start(output, DEFAULT_MAX_FRAME_BYTES.get() as usize);
    let (router, capabilities) = handlers::router();
    let router = Arc::new(router);
    let context = Arc::new(HostContext::new(runtime, state, sender, capabilities));
    context.install_host_shutdown_hook();

    loop {
        match read_incoming(&mut input, context.max_frame_bytes()).await {
            Ok(None) => break,
            Ok(Some(Incoming::Oversize { body })) => {
                let Some(id) = body.as_deref().and_then(extract_id) else {
                    break;
                };
                context.send_error(id, ErrorCode::FrameTooLarge).await;
            }
            Ok(Some(Incoming::Body(body))) => {
                let context = Arc::clone(&context);
                let router = Arc::clone(&router);
                tokio::spawn(async move { dispatch(router, context, body).await });
            }
            Err(error) => {
                eprintln!("windagent-runtime-host: rpc reader error: {error}");
                break;
            }
        }
    }

    context.begin_shutdown().await;
    writer_task.abort();
    Ok(())
}

async fn dispatch(router: Arc<Router>, context: Arc<HostContext>, body: Vec<u8>) {
    let Ok(message) = serde_json::from_slice::<Value>(&body) else {
        context.send_invalid_request(None).await;
        return;
    };

    let id = message.get("id").and_then(Value::as_u64);
    let Some(id) = id else {
        // Client notifications are not part of the contract. Ignore them.
        return;
    };

    if message.get("jsonrpc").and_then(Value::as_str) != Some(JSON_RPC) {
        context.send_invalid_request(Some(id)).await;
        return;
    }
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        context.send_invalid_request(Some(id)).await;
        return;
    };
    let params = message
        .get("params")
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));

    let Some(entry) = router.entry(method) else {
        reject_unregistered(&context, method, id).await;
        return;
    };

    if !context.is_initialized() && method != INITIALIZE && method != HEALTH {
        context
            .send_error(id, ErrorCode::CapabilityNotNegotiated)
            .await;
        return;
    }
    if !context.capability_allowed(entry.capability) {
        context
            .send_error(id, ErrorCode::CapabilityNotNegotiated)
            .await;
        return;
    }

    let handled = router
        .call(Arc::clone(&context), method, params)
        .expect("the method has an entry");
    // The code map's own polling would bury everything else.
    let result = if method == CODEGRAPH_STATUS || method.starts_with("codegraph/trace_") {
        handled.await
    } else {
        let span = trace::span(method, "rpc");
        let result = span.scope(handled).await;
        span.finish(result.is_ok());
        result
    };
    match result {
        Ok(result) => {
            context.send_result(id, result).await;
            if method == SHUTDOWN {
                context.flush().await;
                std::process::exit(0);
            }
        }
        Err(error) => {
            context.state().log.log(
                "handler_failed",
                serde_json::json!({ "method": method, "code": error.data.as_str() }),
            );
            context.send_rpc_error(id, error).await
        }
    }
}

/// Known contract methods whose handler is not in this build still report the
/// capability decision before falling back to method-not-found.
async fn reject_unregistered(context: &HostContext, method: &str, id: u64) {
    let Some(client_method) = parse_client_method(method) else {
        context.send_method_not_found(id).await;
        return;
    };
    let capability = client_method.capability();
    if !context.is_initialized() || !context.capability_allowed(capability) {
        context
            .send_error(id, ErrorCode::CapabilityNotNegotiated)
            .await;
    } else {
        context.send_method_not_found(id).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_protocol::v3::{IMPLICIT_CAPABILITY, PROTOCOL_VERSION_V3};

    #[test]
    fn every_available_capability_has_a_registered_handler() {
        let (router, capabilities) = handlers::router();
        for capability in &capabilities {
            assert!(CAPABILITIES.contains(&capability.as_str()));
            assert!(
                router
                    .entries
                    .values()
                    .any(|entry| entry.capability == capability.as_str())
            );
        }
        // F4c registers every protocol capability group.
        assert_eq!(capabilities.len(), CAPABILITIES.len());
    }

    #[test]
    fn client_methods_used_for_capability_rejection_parse() {
        assert_eq!(
            parse_client_method("workspace/open"),
            Some(ClientMethod::WorkspaceOpen)
        );
        assert_eq!(parse_client_method("not/a/method"), None);
        assert_eq!(parse_client_method(SHUTDOWN), Some(ClientMethod::Shutdown));
        assert_eq!(
            parse_client_method(INITIALIZE),
            Some(ClientMethod::Initialize)
        );
        assert_eq!(
            parse_client_method("host/status"),
            Some(ClientMethod::HostStatus)
        );
        assert_eq!(parse_client_method(HEALTH), Some(ClientMethod::Health));
        assert_eq!(IMPLICIT_CAPABILITY, "host");
        assert_eq!(PROTOCOL_VERSION_V3.get(), 3);
    }
}
