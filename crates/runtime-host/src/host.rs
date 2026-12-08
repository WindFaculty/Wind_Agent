use crate::{
    exec::{EventEmitter, ExecutionEngine},
    memory::{HostPaths, SessionStore},
    model::{LocalDeterministicProvider, ModelBudget, ModelGateway, ModelProvider},
    state::HostState,
    tool::{ApprovalManager, ToolExecutor},
    win32::CredentialStore,
};
use std::{io, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::mpsc,
};
use windagent_protocol::{
    CancelTaskRequest, ErrorCode, ErrorResponse, GetTaskSnapshotRequest, Handshake,
    HandshakeParams, JSON_RPC, MAX_FRAME_BYTES, MAX_V2_FRAME_BYTES, Method,
    NOTIFICATION_METHOD_RUNTIME_EVENT, Notification, PROBE_VERSION, PROTOCOL_VERSION,
    PROTOCOL_VERSION_V2, ProbeHealth, ProbeStatus, Request, Response, RpcError, RuntimeEvent,
    SUPPORTED_PROTOCOL_VERSIONS, StartTaskRequest, SubmitApprovalRequest, V2_CAPABILITIES,
    transport::encode_frame,
};

pub struct HostRuntime {
    pub engine: Arc<ExecutionEngine>,
    pub recovered_interrupted_tasks: usize,
    v3: std::sync::OnceLock<Arc<HostState>>,
}

impl HostRuntime {
    pub fn initialize(
        paths: HostPaths,
        credentials: Arc<dyn CredentialStore>,
        provider: Arc<dyn ModelProvider>,
        budget: ModelBudget,
    ) -> io::Result<Self> {
        let store = Arc::new(SessionStore::open(paths.clone())?);
        let recovered_interrupted_tasks = store.reconcile_on_startup()?;
        let approvals = Arc::new(ApprovalManager::new());
        let tools = Arc::new(ToolExecutor::new(
            Arc::clone(&store),
            Arc::clone(&approvals),
        ));
        let model = Arc::new(ModelGateway::new(
            paths.profile,
            credentials,
            provider,
            budget,
        ));
        let engine = Arc::new(ExecutionEngine::new(store, model, tools, approvals));
        Ok(Self {
            engine,
            recovered_interrupted_tasks,
            v3: std::sync::OnceLock::new(),
        })
    }

    pub fn with_defaults(
        paths: HostPaths,
        credentials: Arc<dyn CredentialStore>,
    ) -> io::Result<Self> {
        Self::initialize(
            paths,
            credentials,
            Arc::new(LocalDeterministicProvider),
            ModelBudget::default(),
        )
    }

    /// Builds (once) the protocol v3 host state that owns the real services.
    pub fn v3_state(&self) -> io::Result<Arc<HostState>> {
        if let Some(state) = self.v3.get() {
            return Ok(Arc::clone(state));
        }
        let state = HostState::new(self.engine.store().paths().clone())?;
        let _ = self.v3.set(Arc::clone(&state));
        Ok(self.v3.get().map(Arc::clone).unwrap_or(state))
    }
}

pub async fn serve_stdio(runtime: Arc<HostRuntime>) -> io::Result<()> {
    let mut input = tokio::io::stdin();
    let first = windagent_protocol::v3::read_frame(&mut input, MAX_V2_FRAME_BYTES).await?;
    let Some(first) = first else {
        return Ok(());
    };

    // Re-attach the peeked frame so both serving paths see an untouched stream.
    let mut buffered = Vec::with_capacity(first.len() + 4);
    buffered.extend_from_slice(&(first.len() as u32).to_le_bytes());
    buffered.extend_from_slice(&first);
    let input = std::io::Cursor::new(buffered).chain(input);

    if is_v3_start(&first) {
        let state = runtime.v3_state()?;
        crate::rpc::serve(input, tokio::io::stdout(), runtime, state).await
    } else {
        serve_async(input, tokio::io::stdout(), runtime).await
    }
}

/// v2 clients start with `handshake`; every other method belongs to v3. In
/// particular a v3 method sent before `initialize` must reach the v3 router so
/// it can answer with `capability_not_negotiated` instead of a v2 parse error.
fn is_v3_start(body: &[u8]) -> bool {
    let Ok(message) = serde_json::from_slice::<serde_json::Value>(body) else {
        return false;
    };
    let Some(method) = message.get("method").and_then(|value| value.as_str()) else {
        return false;
    };
    !matches!(
        method,
        "handshake"
            | "health"
            | "shutdown"
            | "start_task"
            | "cancel_task"
            | "submit_approval"
            | "get_task_snapshot"
            | "list_tasks"
    )
}

pub async fn serve_async<R, W>(
    mut input: R,
    mut output: W,
    runtime: Arc<HostRuntime>,
) -> io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (tx, mut rx) = mpsc::unbounded_channel::<(Vec<u8>, usize)>();

    let writer_handle = tokio::spawn(async move {
        while let Some((payload, limit)) = rx.recv().await {
            let Ok(framed) = encode_frame(&payload, limit) else {
                continue;
            };
            if output.write_all(&framed).await.is_err() {
                break;
            }
            if output.flush().await.is_err() {
                break;
            }
        }
    });

    let mut handshaken = false;
    let mut max_frame_bytes = MAX_FRAME_BYTES;

    let emit: EventEmitter = {
        let tx = tx.clone();
        Arc::new(move |event: RuntimeEvent| {
            let notification = Notification {
                jsonrpc: JSON_RPC.into(),
                method: NOTIFICATION_METHOD_RUNTIME_EVENT.into(),
                params: event,
            };
            if let Ok(bytes) = serde_json::to_vec(&notification) {
                let _ = tx.send((bytes, MAX_V2_FRAME_BYTES));
            }
        })
    };

    loop {
        let mut first = [0u8; 1];
        if input.read(&mut first).await? == 0 {
            break;
        }
        let mut rest = [0u8; 3];
        if input.read_exact(&mut rest).await.is_err() {
            break;
        }
        let length = [first[0], rest[0], rest[1], rest[2]];
        let size = u32::from_le_bytes(length) as usize;

        if size == 0 {
            send_error(
                &tx,
                max_frame_bytes,
                0,
                ErrorCode::InvalidResponse,
                "empty frame",
            );
            break;
        }
        if size > max_frame_bytes {
            if size <= MAX_V2_FRAME_BYTES * 2 {
                let mut discard = vec![0u8; size];
                if input.read_exact(&mut discard).await.is_err() {
                    break;
                }
                send_error(
                    &tx,
                    max_frame_bytes,
                    0,
                    ErrorCode::InvalidResponse,
                    "frame size exceeds negotiated limit",
                );
                continue;
            }
            send_error(
                &tx,
                max_frame_bytes,
                0,
                ErrorCode::InvalidResponse,
                "frame size exceeds hard maximum",
            );
            break;
        }

        let mut body = vec![0u8; size];
        if input.read_exact(&mut body).await.is_err() {
            break;
        }

        let request: Request = match serde_json::from_slice(&body) {
            Ok(req) => req,
            Err(err) => {
                let id = extract_id_best_effort(&body);
                send_error(
                    &tx,
                    max_frame_bytes,
                    id,
                    ErrorCode::InvalidResponse,
                    &format!("invalid request: {err}"),
                );
                continue;
            }
        };

        if request.jsonrpc != JSON_RPC {
            send_error(
                &tx,
                max_frame_bytes,
                request.id,
                ErrorCode::InvalidResponse,
                "invalid jsonrpc version",
            );
            continue;
        }

        if !handshaken && request.method != Method::Handshake {
            send_error(
                &tx,
                max_frame_bytes,
                request.id,
                ErrorCode::InvalidResponse,
                "handshake required before method call",
            );
            continue;
        }

        match request.method {
            Method::Handshake => match request.params {
                None => {
                    handshaken = true;
                    send_ok(
                        &tx,
                        max_frame_bytes,
                        request.id,
                        Handshake {
                            protocol_version: PROTOCOL_VERSION,
                            probe_version: PROBE_VERSION.into(),
                            capabilities: None,
                            negotiated_max_frame_bytes: None,
                            recovered_interrupted_tasks: None,
                        },
                    );
                }
                Some(raw_params) => {
                    let params: HandshakeParams = match serde_json::from_value(raw_params) {
                        Ok(p) => p,
                        Err(err) => {
                            send_error(
                                &tx,
                                max_frame_bytes,
                                request.id,
                                ErrorCode::InvalidResponse,
                                &format!("invalid handshake params: {err}"),
                            );
                            continue;
                        }
                    };
                    let negotiated = SUPPORTED_PROTOCOL_VERSIONS
                        .iter()
                        .copied()
                        .rev()
                        .find(|v| params.supported_versions.contains(v));
                    match negotiated {
                        None => {
                            send_error(
                                &tx,
                                max_frame_bytes,
                                request.id,
                                ErrorCode::VersionMismatch,
                                "no compatible protocol version",
                            );
                        }
                        Some(1) => {
                            handshaken = true;
                            send_ok(
                                &tx,
                                max_frame_bytes,
                                request.id,
                                Handshake {
                                    protocol_version: PROTOCOL_VERSION,
                                    probe_version: PROBE_VERSION.into(),
                                    capabilities: None,
                                    negotiated_max_frame_bytes: None,
                                    recovered_interrupted_tasks: None,
                                },
                            );
                        }
                        Some(_) => {
                            let negotiated_max = params
                                .max_frame_bytes
                                .clamp(MAX_FRAME_BYTES, MAX_V2_FRAME_BYTES);
                            let caps: Vec<String> = V2_CAPABILITIES
                                .iter()
                                .filter(|cap| params.capabilities.iter().any(|c| c == *cap))
                                .map(|cap| (*cap).to_string())
                                .collect();
                            handshaken = true;
                            max_frame_bytes = negotiated_max;
                            send_ok(
                                &tx,
                                max_frame_bytes,
                                request.id,
                                Handshake {
                                    protocol_version: PROTOCOL_VERSION_V2,
                                    probe_version: PROBE_VERSION.into(),
                                    capabilities: Some(caps),
                                    negotiated_max_frame_bytes: Some(negotiated_max),
                                    recovered_interrupted_tasks: Some(
                                        runtime.recovered_interrupted_tasks,
                                    ),
                                },
                            );
                        }
                    }
                }
            },
            Method::Health => {
                send_ok(
                    &tx,
                    max_frame_bytes,
                    request.id,
                    ProbeHealth {
                        status: ProbeStatus::Ready,
                    },
                );
            }
            Method::Shutdown => {
                runtime.engine.shutdown_all(Duration::from_secs(2)).await;
                send_ok(
                    &tx,
                    max_frame_bytes,
                    request.id,
                    ProbeHealth {
                        status: ProbeStatus::Stopped,
                    },
                );
                break;
            }
            Method::StartTask => {
                let params: StartTaskRequest = match parse_params(request.params) {
                    Ok(p) => p,
                    Err(msg) => {
                        send_error(
                            &tx,
                            max_frame_bytes,
                            request.id,
                            ErrorCode::InvalidResponse,
                            &msg,
                        );
                        continue;
                    }
                };
                match runtime.engine.start_task(params, Arc::clone(&emit)) {
                    Ok(handle) => send_ok(&tx, max_frame_bytes, request.id, handle),
                    Err(code) => send_error(&tx, max_frame_bytes, request.id, code, code.as_str()),
                }
            }
            Method::CancelTask => {
                let params: CancelTaskRequest = match parse_params(request.params) {
                    Ok(p) => p,
                    Err(msg) => {
                        send_error(
                            &tx,
                            max_frame_bytes,
                            request.id,
                            ErrorCode::InvalidResponse,
                            &msg,
                        );
                        continue;
                    }
                };
                let engine = Arc::clone(&runtime.engine);
                let tx_clone = tx.clone();
                let emit_clone = Arc::clone(&emit);
                let limit = max_frame_bytes;
                let id = request.id;
                tokio::spawn(async move {
                    match engine.cancel_task(params, emit_clone).await {
                        Ok(ack) => send_ok(&tx_clone, limit, id, ack),
                        Err(code) => send_error(&tx_clone, limit, id, code, code.as_str()),
                    }
                });
            }
            Method::SubmitApproval => {
                let params: SubmitApprovalRequest = match parse_params(request.params) {
                    Ok(p) => p,
                    Err(msg) => {
                        send_error(
                            &tx,
                            max_frame_bytes,
                            request.id,
                            ErrorCode::InvalidResponse,
                            &msg,
                        );
                        continue;
                    }
                };
                match runtime.engine.approvals().submit_approval(&params) {
                    Ok(res) => send_ok(&tx, max_frame_bytes, request.id, res),
                    Err(code) => send_error(&tx, max_frame_bytes, request.id, code, code.as_str()),
                }
            }
            Method::GetTaskSnapshot => {
                let params: GetTaskSnapshotRequest = match parse_params(request.params) {
                    Ok(p) => p,
                    Err(msg) => {
                        send_error(
                            &tx,
                            max_frame_bytes,
                            request.id,
                            ErrorCode::InvalidResponse,
                            &msg,
                        );
                        continue;
                    }
                };
                match runtime.engine.get_task_snapshot(&params.task_id) {
                    Ok(snapshot) => send_ok(&tx, max_frame_bytes, request.id, snapshot),
                    Err(code) => send_error(&tx, max_frame_bytes, request.id, code, code.as_str()),
                }
            }
            Method::ListTasks => match runtime.engine.list_tasks() {
                Ok(list) => send_ok(&tx, max_frame_bytes, request.id, list),
                Err(code) => send_error(&tx, max_frame_bytes, request.id, code, code.as_str()),
            },
        }
    }

    runtime.engine.shutdown_all(Duration::from_secs(2)).await;
    drop(emit);
    drop(tx);
    let _ = writer_handle.await;
    Ok(())
}

fn parse_params<T: serde::de::DeserializeOwned>(
    params: Option<serde_json::Value>,
) -> Result<T, String> {
    let val = params.ok_or_else(|| "missing request params".to_string())?;
    serde_json::from_value(val).map_err(|err| format!("invalid params: {err}"))
}

fn send_ok<T: serde::Serialize>(
    tx: &mpsc::UnboundedSender<(Vec<u8>, usize)>,
    limit: usize,
    id: u64,
    result: T,
) {
    if let Ok(bytes) = serde_json::to_vec(&Response {
        jsonrpc: JSON_RPC.into(),
        id,
        result,
    }) {
        let _ = tx.send((bytes, limit));
    }
}

fn send_error(
    tx: &mpsc::UnboundedSender<(Vec<u8>, usize)>,
    limit: usize,
    id: u64,
    code: ErrorCode,
    message: &str,
) {
    if let Ok(bytes) = serde_json::to_vec(&ErrorResponse {
        jsonrpc: JSON_RPC.into(),
        id,
        error: RpcError {
            code,
            message: message.to_string(),
        },
    }) {
        let _ = tx.send((bytes, limit));
    }
}

fn extract_id_best_effort(body: &[u8]) -> u64 {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("id").and_then(|id| id.as_u64()))
        .unwrap_or(0)
}
