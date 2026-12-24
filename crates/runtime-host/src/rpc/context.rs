//! Shared v3 connection state: the single-owner frame writer, per-scope
//! notifications and the host-wide shutdown token.

use std::{
    collections::HashSet,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};

use serde_json::{Value, json};
use tokio::sync::mpsc;
use windagent_protocol::{
    JSON_RPC, Profile,
    v3::{DEFAULT_MAX_FRAME_BYTES, ErrorCode, IMPLICIT_CAPABILITY, RpcError},
};

use crate::{
    base::notify::{FrameSendError, FrameSender, HostEvent, Notifier, Output},
    host::HostRuntime,
    state::HostState,
    win32::CancellationToken,
};

/// Maximum time shutdown hooks may take before the process exits anyway.
const SHUTDOWN_HOOKS_DEADLINE: Duration = Duration::from_secs(2);

pub(crate) type HandlerFuture =
    Pin<Box<dyn Future<Output = Result<Value, ErrorCode>> + Send + 'static>>;
pub(crate) type Handler = fn(Arc<HostContext>, Value) -> HandlerFuture;

/// Work a later phase wants done during `shutdown`, before the process exits.
pub type ShutdownHook =
    Box<dyn FnOnce() -> Pin<Box<dyn Future<Output = ()> + Send + 'static>> + Send>;

#[derive(Default)]
struct ConnectionState {
    initialized: bool,
    capabilities: HashSet<String>,
}

pub struct HostContext {
    runtime: Arc<HostRuntime>,
    state: Arc<HostState>,
    sender: FrameSender,
    notifier: Notifier,
    state_lock: Mutex<ConnectionState>,
    available_capabilities: Vec<String>,
    shutdown: CancellationToken,
    shutdown_hooks: Mutex<Vec<ShutdownHook>>,
}

impl HostContext {
    pub(crate) fn new(
        runtime: Arc<HostRuntime>,
        state: Arc<HostState>,
        sender: FrameSender,
        available_capabilities: Vec<String>,
    ) -> Self {
        let notifier = Notifier::new(Output::Frames(sender.clone()));
        Self::with_notifier(runtime, state, sender, available_capabilities, notifier)
    }

    /// Context for calling v3 handlers from API v4: notifications go to
    /// `events` and there is no client to write frames to.
    pub(crate) fn detached(
        runtime: Arc<HostRuntime>,
        state: Arc<HostState>,
        events: mpsc::UnboundedSender<HostEvent>,
    ) -> Self {
        let (sender, _) = FrameSender::start(tokio::io::sink(), usize::MAX);
        let notifier = Notifier::new(Output::Events(events));
        Self::with_notifier(runtime, state, sender, Vec::new(), notifier)
    }

    fn with_notifier(
        runtime: Arc<HostRuntime>,
        state: Arc<HostState>,
        sender: FrameSender,
        available_capabilities: Vec<String>,
        notifier: Notifier,
    ) -> Self {
        state.attach_notifier(notifier.clone());
        Self {
            notifier,
            runtime,
            state,
            sender,
            state_lock: Mutex::new(ConnectionState::default()),
            available_capabilities,
            shutdown: CancellationToken::new(),
            shutdown_hooks: Mutex::new(Vec::new()),
        }
    }

    pub fn state(&self) -> &Arc<HostState> {
        &self.state
    }

    #[allow(dead_code)] // consumed by later phases' handlers and recovery.
    pub fn runtime(&self) -> &Arc<HostRuntime> {
        &self.runtime
    }

    #[allow(dead_code)] // consumed by later phases' handlers and recovery.
    pub fn notifier(&self) -> &Notifier {
        &self.notifier
    }

    #[allow(dead_code)] // consumed by later phases' handlers and recovery.
    pub fn shutdown_token(&self) -> CancellationToken {
        self.shutdown.clone()
    }

    #[allow(dead_code)] // consumed by later phases' handlers and recovery.
    pub fn add_shutdown_hook(&self, hook: ShutdownHook) {
        self.lock_hooks().push(hook);
    }

    pub(crate) fn is_initialized(&self) -> bool {
        self.lock_state().initialized
    }

    pub(crate) fn max_frame_bytes(&self) -> usize {
        self.sender.max_frame_bytes()
    }

    pub(crate) fn capability_allowed(&self, capability: &str) -> bool {
        capability == IMPLICIT_CAPABILITY || self.lock_state().capabilities.contains(capability)
    }

    /// Negotiate protocol v3. The DTO carries no requested frame size, so the
    /// documented 1 MiB default is always the result.
    pub(crate) fn negotiate(&self, requested: &[String]) -> Result<Vec<String>, ErrorCode> {
        let mut state = self.lock_state();
        if state.initialized {
            return Err(ErrorCode::InvalidParams);
        }
        let capabilities: Vec<String> = self
            .available_capabilities
            .iter()
            .filter(|capability| requested.iter().any(|item| item == *capability))
            .cloned()
            .collect();
        state.capabilities = capabilities.iter().cloned().collect();
        state.initialized = true;
        self.sender
            .set_max_frame_bytes(DEFAULT_MAX_FRAME_BYTES.get() as usize);
        Ok(capabilities)
    }

    pub fn profile(&self) -> Profile {
        self.runtime.engine.store().paths().profile
    }

    pub(crate) async fn begin_shutdown(&self) {
        self.shutdown.cancel();
        let hooks = std::mem::take(&mut *self.lock_hooks());
        let wait = async {
            for hook in hooks {
                hook().await;
            }
        };
        if tokio::time::timeout(SHUTDOWN_HOOKS_DEADLINE, wait)
            .await
            .is_err()
        {
            eprintln!("windagent-runtime-host: shutdown hooks exceeded 2 s");
        }
    }

    /// Installs the host-wide shutdown hook (cancel turns, flush logs and
    /// audit, checkpoint SQLite). Must be called once per connection.
    pub fn install_host_shutdown_hook(&self) {
        let state = Arc::clone(&self.state);
        self.add_shutdown_hook(Box::new(move || {
            Box::pin(async move { state.shutdown().await })
        }));
    }

    pub(crate) async fn send_result(&self, id: u64, result: Value) {
        let response = json!({ "jsonrpc": JSON_RPC, "id": id, "result": result });
        match serde_json::to_vec(&response) {
            Ok(bytes) => match self.sender.send(bytes).await {
                Ok(()) => {}
                Err(FrameSendError::TooLarge) => {
                    self.send_error(id, ErrorCode::FrameTooLarge).await;
                }
                Err(FrameSendError::Closed) => {
                    eprintln!("windagent-runtime-host: response {id} not queued (writer closed)");
                }
            },
            Err(error) => {
                eprintln!("windagent-runtime-host: cannot encode response {id}: {error}");
                self.send_error(id, ErrorCode::Internal).await;
            }
        }
    }

    pub(crate) async fn send_error(&self, id: u64, code: ErrorCode) {
        self.send_rpc_error(id, RpcError::from_code(code)).await;
    }

    pub(crate) async fn send_rpc_error(&self, id: u64, error: RpcError) {
        let code_name = error.data.as_str();
        let response = json!({
            "jsonrpc": JSON_RPC,
            "id": id,
            "error": error,
        });
        match serde_json::to_vec(&response) {
            Ok(bytes) => {
                if self.sender.send(bytes).await.is_err() {
                    eprintln!(
                        "windagent-runtime-host: {code_name} response {id} not queued (writer closed)"
                    );
                }
            }
            Err(error) => {
                eprintln!("windagent-runtime-host: cannot encode {code_name} error {id}: {error}");
            }
        }
    }

    /// JSON-RPC standard method-not-found. It has no protocol v3 `ErrorCode`,
    /// so the error object deliberately omits `data`.
    pub(crate) async fn send_method_not_found(&self, id: u64) {
        let response = json!({
            "jsonrpc": JSON_RPC,
            "id": id,
            "error": { "code": -32601, "message": "Method not found" },
        });
        match serde_json::to_vec(&response) {
            Ok(bytes) => {
                if self.sender.send(bytes).await.is_err() {
                    eprintln!(
                        "windagent-runtime-host: method-not-found response {id} not queued (writer closed)"
                    );
                }
            }
            Err(error) => {
                eprintln!("windagent-runtime-host: cannot encode error {id}: {error}");
            }
        }
    }

    pub(crate) async fn send_invalid_request(&self, id: Option<u64>) {
        let response = json!({
            "jsonrpc": JSON_RPC,
            "id": id,
            "error": { "code": -32600, "message": "Invalid Request" },
        });
        if let Ok(bytes) = serde_json::to_vec(&response) {
            let _ = self.sender.send(bytes).await;
        }
    }

    pub(crate) async fn flush(&self) {
        self.sender.flush().await;
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, ConnectionState> {
        self.state_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn lock_hooks(&self) -> std::sync::MutexGuard<'_, Vec<ShutdownHook>> {
        self.shutdown_hooks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}
