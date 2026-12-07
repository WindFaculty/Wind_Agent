use serde::de::DeserializeOwned;
use std::{
    collections::HashMap,
    io,
    path::PathBuf,
    process::Stdio,
    sync::{
        Arc, Mutex as StdMutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, Command},
    sync::{Mutex, mpsc, oneshot},
    task::JoinHandle,
    time::timeout,
};
use uuid::Uuid;
use windagent_protocol::{
    CancelAck, CancelTaskRequest, ErrorCode, Handshake, HandshakeParams, Health, JSON_RPC,
    MAX_FRAME_BYTES, MAX_V2_FRAME_BYTES, Method, PROBE_VERSION, PROTOCOL_VERSION,
    PROTOCOL_VERSION_V2, ProbeHealth, ProbeStatus, Request, RuntimeEvent,
    SUPPORTED_PROTOCOL_VERSIONS, StartTaskRequest, SubmitApprovalRequest, SubmitApprovalResult,
    TaskHandle, V2_CAPABILITIES, WireMessage, redaction::redact_secrets, transport::encode_frame,
};

pub type EventSink = Arc<dyn Fn(RuntimeEvent) + Send + Sync>;

type PendingMap =
    Arc<StdMutex<HashMap<u64, oneshot::Sender<Result<serde_json::Value, ErrorCode>>>>>;

pub struct RuntimeProbe {
    executable: PathBuf,
    action_timeout: Duration,
    negotiate_v2: bool,
    launch_args: Vec<String>,
    event_sink: Option<EventSink>,
    live: Mutex<Option<ProbeProcess>>,
}

struct ProbeProcess {
    child: Child,
    #[cfg(windows)]
    _job: Option<win32_job::JobObject>,
    tx: mpsc::UnboundedSender<Vec<u8>>,
    pending: PendingMap,
    next_id: Arc<AtomicU64>,
    max_frame_bytes: Arc<AtomicUsize>,
    handshake_ms: u64,
    reader_task: JoinHandle<()>,
    writer_task: JoinHandle<()>,
}

impl Drop for ProbeProcess {
    fn drop(&mut self) {
        self.reader_task.abort();
        self.writer_task.abort();
    }
}

#[allow(dead_code)]
impl RuntimeProbe {
    pub fn new(executable: PathBuf, action_timeout: Duration) -> Self {
        Self {
            executable,
            action_timeout,
            negotiate_v2: false,
            launch_args: Vec::new(),
            event_sink: None,
            live: Mutex::new(None),
        }
    }

    pub fn new_v2(
        executable: PathBuf,
        action_timeout: Duration,
        launch_args: Vec<String>,
        event_sink: Option<EventSink>,
    ) -> Self {
        Self {
            executable,
            action_timeout,
            negotiate_v2: true,
            launch_args,
            event_sink,
            live: Mutex::new(None),
        }
    }

    pub async fn health(&self) -> Health {
        let Ok(mut live) = self.live.try_lock() else {
            return Health::status(ProbeStatus::Starting);
        };
        let id = Uuid::new_v4().to_string();
        let result = timeout(self.action_timeout, async {
            if live.is_none() {
                let process = self.start_and_handshake().await?;
                tracing::info!(
                    event = "probe_handshake",
                    correlation_id = %id,
                    probe_pid = process.child.id(),
                    version = PROBE_VERSION,
                    handshake_ms = process.handshake_ms
                );
                *live = Some(process);
            }
            let process = live.as_ref().ok_or(ErrorCode::ProbeDisconnected)?;
            let health: ProbeHealth = process
                .call(Method::Health, None, self.action_timeout)
                .await?;
            if health.status != ProbeStatus::Ready {
                return Err(ErrorCode::InvalidResponse);
            }
            Ok(process.handshake_ms)
        })
        .await
        .unwrap_or(Err(ErrorCode::ProbeTimeout));

        match result {
            Ok(handshake_ms) => {
                tracing::info!(
                    event = "probe_ready",
                    correlation_id = %id,
                    version = PROBE_VERSION,
                    handshake_ms
                );
                Health {
                    probe_version: Some(PROBE_VERSION.into()),
                    handshake_ms: Some(handshake_ms),
                    correlation_id: Some(id),
                    ..Health::status(ProbeStatus::Ready)
                }
            }
            Err(code) => {
                *live = None;
                tracing::warn!(event = "probe_degraded", correlation_id = %id, error_code = ?code);
                Health {
                    error_code: Some(code),
                    correlation_id: Some(id),
                    ..Health::status(ProbeStatus::Degraded)
                }
            }
        }
    }

    pub async fn start_task(&self, req: StartTaskRequest) -> Result<TaskHandle, ErrorCode> {
        req.validate()?;
        self.call_v2(
            Method::StartTask,
            Some(serde_json::to_value(req).map_err(|_| ErrorCode::InvalidResponse)?),
        )
        .await
    }

    pub async fn cancel_task(&self, req: CancelTaskRequest) -> Result<CancelAck, ErrorCode> {
        self.call_v2(
            Method::CancelTask,
            Some(serde_json::to_value(req).map_err(|_| ErrorCode::InvalidResponse)?),
        )
        .await
    }

    pub async fn submit_approval(
        &self,
        req: SubmitApprovalRequest,
    ) -> Result<SubmitApprovalResult, ErrorCode> {
        self.call_v2(
            Method::SubmitApproval,
            Some(serde_json::to_value(req).map_err(|_| ErrorCode::InvalidResponse)?),
        )
        .await
    }

    pub async fn stop(&self) {
        let Ok(mut live) = timeout(self.action_timeout, self.live.lock()).await else {
            return;
        };
        if let Some(mut process) = live.take() {
            let pid = process.child.id();
            let stopped = timeout(Duration::from_millis(500), async {
                let reply: ProbeHealth = process
                    .call(Method::Shutdown, None, Duration::from_millis(450))
                    .await?;
                if reply.status != ProbeStatus::Stopped {
                    return Err(ErrorCode::InvalidResponse);
                }
                process
                    .child
                    .wait()
                    .await
                    .map_err(|_| ErrorCode::ProbeDisconnected)
            })
            .await;
            let graceful = matches!(stopped, Ok(Ok(status)) if status.success());
            drop(process);
            tracing::info!(
                event = "probe_stopped",
                correlation_id = %Uuid::new_v4(),
                probe_pid = pid,
                graceful
            );
        }
    }

    pub fn current_pid(&self) -> Option<u32> {
        self.live
            .try_lock()
            .ok()
            .and_then(|guard| guard.as_ref().and_then(|p| p.child.id()))
    }

    async fn call_v2<T: DeserializeOwned>(
        &self,
        method: Method,
        params: Option<serde_json::Value>,
    ) -> Result<T, ErrorCode> {
        let (tx, pending, next_id, max_frame_bytes) = {
            let mut live = timeout(self.action_timeout, self.live.lock())
                .await
                .map_err(|_| ErrorCode::ProbeTimeout)?;
            if live.is_none() {
                let process = self.start_and_handshake().await?;
                *live = Some(process);
            }
            let process = live.as_ref().ok_or(ErrorCode::ProbeDisconnected)?;
            (
                process.tx.clone(),
                Arc::clone(&process.pending),
                Arc::clone(&process.next_id),
                Arc::clone(&process.max_frame_bytes),
            )
        };

        let result = ProbeProcess::call_with(
            &tx,
            &pending,
            &next_id,
            max_frame_bytes.load(Ordering::Acquire),
            method,
            params,
            self.action_timeout,
        )
        .await;

        if let Err(code) = result
            && matches!(
                code,
                ErrorCode::ProbeDisconnected | ErrorCode::ProbeTimeout | ErrorCode::VersionMismatch
            )
            && let Ok(mut live) = self.live.try_lock()
        {
            *live = None;
        }
        result
    }

    async fn start_and_handshake(&self) -> Result<ProbeProcess, ErrorCode> {
        let mut process =
            ProbeProcess::start(&self.executable, &self.launch_args, self.event_sink.clone())?;
        let start = Instant::now();
        let params = if self.negotiate_v2 {
            Some(
                serde_json::to_value(HandshakeParams {
                    supported_versions: SUPPORTED_PROTOCOL_VERSIONS.to_vec(),
                    capabilities: V2_CAPABILITIES.iter().map(|s| (*s).to_string()).collect(),
                    max_frame_bytes: MAX_V2_FRAME_BYTES,
                })
                .map_err(|_| ErrorCode::InvalidResponse)?,
            )
        } else {
            None
        };

        let handshake: Handshake = process
            .call(Method::Handshake, params, self.action_timeout)
            .await?;

        if handshake.probe_version != PROBE_VERSION {
            return Err(ErrorCode::VersionMismatch);
        }
        if self.negotiate_v2 {
            if handshake.protocol_version != PROTOCOL_VERSION_V2
                && handshake.protocol_version != PROTOCOL_VERSION
            {
                return Err(ErrorCode::VersionMismatch);
            }
            if let Some(limit) = handshake.negotiated_max_frame_bytes {
                process.max_frame_bytes.store(
                    limit.clamp(MAX_FRAME_BYTES, MAX_V2_FRAME_BYTES),
                    Ordering::Release,
                );
            }
        } else if handshake.protocol_version != PROTOCOL_VERSION {
            return Err(ErrorCode::VersionMismatch);
        }

        process.handshake_ms = start.elapsed().as_millis() as u64;
        Ok(process)
    }
}

impl ProbeProcess {
    fn start(
        executable: &std::path::Path,
        launch_args: &[String],
        event_sink: Option<EventSink>,
    ) -> Result<Self, ErrorCode> {
        let mut command = Command::new(executable);
        command
            .args(launch_args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW

        #[cfg(windows)]
        let job = win32_job::JobObject::new_kill_on_close().ok();

        let mut child = command.spawn().map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => ErrorCode::ProbeMissing,
            _ => ErrorCode::ProbeSpawnFailed,
        })?;

        #[cfg(windows)]
        if let (Some(j), Some(handle)) = (&job, child.raw_handle()) {
            let _ = j.assign_raw_handle(handle);
        }

        let mut input = child.stdin.take().ok_or(ErrorCode::ProbeSpawnFailed)?;
        let mut output = child.stdout.take().ok_or(ErrorCode::ProbeSpawnFailed)?;

        let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let pending: PendingMap = Arc::new(StdMutex::new(HashMap::new()));
        let max_frame_bytes = Arc::new(AtomicUsize::new(MAX_FRAME_BYTES));

        let writer_limit = Arc::clone(&max_frame_bytes);
        let writer_pending = Arc::clone(&pending);
        let writer_task = tokio::spawn(async move {
            while let Some(payload) = rx.recv().await {
                let limit = writer_limit.load(Ordering::Acquire);
                let Ok(framed) = encode_frame(&payload, limit) else {
                    fail_all_pending(&writer_pending, ErrorCode::InvalidResponse);
                    break;
                };
                if input.write_all(&framed).await.is_err() || input.flush().await.is_err() {
                    fail_all_pending(&writer_pending, ErrorCode::ProbeDisconnected);
                    break;
                }
            }
        });

        let reader_limit = Arc::clone(&max_frame_bytes);
        let reader_pending = Arc::clone(&pending);
        let reader_task = tokio::spawn(async move {
            loop {
                let size = match output.read_u32_le().await {
                    Ok(sz) => sz as usize,
                    Err(_) => {
                        fail_all_pending(&reader_pending, ErrorCode::ProbeDisconnected);
                        break;
                    }
                };
                let limit = reader_limit.load(Ordering::Acquire);
                if size == 0 || size > limit {
                    fail_all_pending(&reader_pending, ErrorCode::InvalidResponse);
                    break;
                }
                let mut payload = vec![0u8; size];
                if output.read_exact(&mut payload).await.is_err() {
                    fail_all_pending(&reader_pending, ErrorCode::ProbeDisconnected);
                    break;
                }
                let Ok(msg) = serde_json::from_slice::<WireMessage>(&payload) else {
                    fail_all_pending(&reader_pending, ErrorCode::InvalidResponse);
                    break;
                };
                match msg {
                    WireMessage::Response(resp) => {
                        if resp.jsonrpc != JSON_RPC {
                            fail_all_pending(&reader_pending, ErrorCode::InvalidResponse);
                            break;
                        }
                        let waiter = reader_pending
                            .lock()
                            .ok()
                            .and_then(|mut map| map.remove(&resp.id));
                        if let Some(sender) = waiter {
                            let _ = sender.send(Ok(resp.result));
                        } else {
                            fail_all_pending(&reader_pending, ErrorCode::InvalidResponse);
                            break;
                        }
                    }
                    WireMessage::Error(err_resp) => {
                        if err_resp.jsonrpc != JSON_RPC {
                            fail_all_pending(&reader_pending, ErrorCode::InvalidResponse);
                            break;
                        }
                        let waiter = reader_pending
                            .lock()
                            .ok()
                            .and_then(|mut map| map.remove(&err_resp.id));
                        if let Some(sender) = waiter {
                            let _ = sender.send(Err(err_resp.error.code));
                        } else {
                            fail_all_pending(&reader_pending, err_resp.error.code);
                        }
                    }
                    WireMessage::Notification(notif) => {
                        if notif.jsonrpc == JSON_RPC
                            && let Some(ref sink) = event_sink
                        {
                            let sanitized = sanitize_event(notif.params);
                            sink(sanitized);
                        }
                    }
                }
            }
        });

        Ok(Self {
            child,
            #[cfg(windows)]
            _job: job,
            tx,
            pending,
            next_id: Arc::new(AtomicU64::new(0)),
            max_frame_bytes,
            handshake_ms: 0,
            reader_task,
            writer_task,
        })
    }

    async fn call<T: DeserializeOwned>(
        &self,
        method: Method,
        params: Option<serde_json::Value>,
        action_timeout: Duration,
    ) -> Result<T, ErrorCode> {
        Self::call_with(
            &self.tx,
            &self.pending,
            &self.next_id,
            self.max_frame_bytes.load(Ordering::Acquire),
            method,
            params,
            action_timeout,
        )
        .await
    }

    async fn call_with<T: DeserializeOwned>(
        tx: &mpsc::UnboundedSender<Vec<u8>>,
        pending: &PendingMap,
        next_id: &AtomicU64,
        max_frame_bytes: usize,
        method: Method,
        params: Option<serde_json::Value>,
        action_timeout: Duration,
    ) -> Result<T, ErrorCode> {
        let id = next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let body = serde_json::to_vec(&Request {
            jsonrpc: JSON_RPC.into(),
            id,
            method,
            params,
        })
        .map_err(|_| ErrorCode::InvalidResponse)?;

        if body.is_empty() || body.len() > max_frame_bytes {
            return Err(ErrorCode::InvalidResponse);
        }

        let (resp_tx, resp_rx) = oneshot::channel();
        {
            let mut guard = pending.lock().map_err(|_| ErrorCode::ProbeDisconnected)?;
            guard.insert(id, resp_tx);
        }

        if tx.send(body).is_err() {
            if let Ok(mut guard) = pending.lock() {
                guard.remove(&id);
            }
            return Err(ErrorCode::ProbeDisconnected);
        }

        let raw = match timeout(action_timeout, resp_rx).await {
            Ok(Ok(Ok(val))) => val,
            Ok(Ok(Err(code))) => return Err(code),
            Ok(Err(_)) => return Err(ErrorCode::ProbeDisconnected),
            Err(_) => {
                if let Ok(mut guard) = pending.lock() {
                    guard.remove(&id);
                }
                return Err(ErrorCode::ProbeTimeout);
            }
        };

        serde_json::from_value(raw).map_err(|_| ErrorCode::InvalidResponse)
    }
}

fn fail_all_pending(pending: &PendingMap, code: ErrorCode) {
    if let Ok(mut guard) = pending.lock() {
        for (_, sender) in guard.drain() {
            let _ = sender.send(Err(code));
        }
    }
}

fn sanitize_event(event: RuntimeEvent) -> RuntimeEvent {
    match event {
        RuntimeEvent::ModelStreamChunk {
            task_id,
            turn_id,
            chunk_index,
            delta_text,
            usage,
            is_final,
        } => {
            let (clean, _) = redact_secrets(&delta_text);
            RuntimeEvent::ModelStreamChunk {
                task_id,
                turn_id,
                chunk_index,
                delta_text: clean,
                usage,
                is_final,
            }
        }
        other => other,
    }
}

#[cfg(windows)]
mod win32_job {
    use std::{ffi::c_void, io, mem::size_of, ptr};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        },
    };

    pub struct JobObject {
        handle: HANDLE,
    }

    // SAFETY: Win32 Job Object handles are thread-safe kernel handles.
    unsafe impl Send for JobObject {}
    // SAFETY: Win32 Job Object handles can be shared across threads; Drop closes handle once.
    unsafe impl Sync for JobObject {}

    impl JobObject {
        pub fn new_kill_on_close() -> io::Result<Self> {
            let handle = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = Self { handle };
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = unsafe {
                SetInformationJobObject(
                    job.handle,
                    JobObjectExtendedLimitInformation,
                    (&raw const info).cast::<c_void>(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(job)
        }

        pub fn assign_raw_handle(&self, process_handle: *mut c_void) -> io::Result<()> {
            let ok = unsafe { AssignProcessToJobObject(self.handle, process_handle as HANDLE) };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
    }

    impl Drop for JobObject {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe {
                    CloseHandle(self.handle);
                }
            }
        }
    }
}
