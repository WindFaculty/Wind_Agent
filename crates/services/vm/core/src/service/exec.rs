use super::*;

/// Hạn chờ replay output khi lấy đuôi output của lệnh detached.
pub(super) const EXEC_OUTPUT_QUIET: Duration = Duration::from_millis(80);

pub(super) const EXEC_OUTPUT_LIMIT: Duration = Duration::from_millis(500);

/// Hạn chờ phản hồi điều khiển exec (hủy/stdin) từ vòng blocking.
pub(super) const EXEC_CONTROL_TIMEOUT: Duration = Duration::from_secs(15);

/// Hạn tối đa cho yêu cầu ghi stdin (tôn trọng flow control của guest).
pub(super) const EXEC_STDIN_DEADLINE: Duration = Duration::from_secs(10);

/// Yêu cầu điều khiển gửi từ handler async vào vòng exec đang chạy.
pub(super) enum ExecRequest {
    Cancel {
        reply: oneshot::Sender<bool>,
    },
    Stdin {
        data: Vec<u8>,
        close: bool,
        deadline: Instant,
        reply: oneshot::Sender<Result<(usize, bool), String>>,
    },
    Resources {
        online_cpus: Option<u32>,
        memory: Option<MemoryChange>,
        deadline: Instant,
        reply: oneshot::Sender<Result<VmResourceState, String>>,
    },
    Service {
        request: ServiceRequest,
        deadline: Instant,
        reply: oneshot::Sender<Result<ServiceReply, String>>,
    },
}

/// Giữ phản hồi của yêu cầu điều khiển cho tới khi vòng exec trả kết quả.
pub(super) enum PendingReply {
    Cancel(oneshot::Sender<bool>),
    Stdin(oneshot::Sender<Result<(usize, bool), String>>),
    Resources(oneshot::Sender<Result<VmResourceState, String>>),
    Service(oneshot::Sender<Result<ServiceReply, String>>),
}

/// Dữ liệu đăng ký một exec mới.
pub(super) struct NewExec {
    pub(super) owner_session_id: String,
    pub(super) session_id: SessionId,
    pub(super) tool_call_id: Option<ToolCallId>,
    pub(super) command: String,
    pub(super) cwd_guest: String,
    pub(super) started_ms: u64,
    /// `true` = lệnh chạy qua daemon guestd (không chiếm slot exec nvx);
    /// định tuyến tài nguyên/dịch vụ không được gửi qua control của nó.
    pub(super) guestd: bool,
}

#[derive(Clone)]
pub(super) struct VmExecEntry {
    owner_session_id: String,
    seq: u64,
    info: VmExecInfo,
    control: tokio::sync::mpsc::UnboundedSender<ExecRequest>,
    guestd: bool,
}

/// Sổ đăng ký exec đang chạy theo VM (phiên sở hữu máy ảo).
#[derive(Clone)]
pub(super) struct ExecRegistry {
    inner: Arc<StdMutex<ExecRegistryInner>>,
}

pub(super) struct ExecRegistryInner {
    next_seq: u64,
    entries: HashMap<String, VmExecEntry>,
    /// Mã các exec đã kết thúc gần đây (giới hạn nhỏ) để `exec_cancel`/
    /// `exec_stdin` trả "đã kết thúc" thay vì `NotFound` cho id hợp lệ.
    ended: VecDeque<(String, String)>,
}

pub(super) const ENDED_EXEC_HISTORY: usize = 1024;

/// RAII gỡ đăng ký khi vòng exec kết thúc (kể cả panic/error).
pub(super) struct ExecGuard {
    registry: ExecRegistry,
    exec_id: String,
}

impl Drop for ExecGuard {
    fn drop(&mut self) {
        self.registry.remove(&self.exec_id);
    }
}

impl ExecRegistry {
    pub(super) fn new() -> Self {
        Self {
            inner: Arc::new(StdMutex::new(ExecRegistryInner {
                next_seq: 0,
                entries: HashMap::new(),
                ended: VecDeque::new(),
            })),
        }
    }

    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, ExecRegistryInner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn register(
        &self,
        new_exec: NewExec,
    ) -> (
        String,
        tokio::sync::mpsc::UnboundedReceiver<ExecRequest>,
        ExecGuard,
    ) {
        let (control, receiver) = tokio::sync::mpsc::unbounded_channel();
        let mut inner = self.lock();
        inner.next_seq += 1;
        let seq = inner.next_seq;
        let exec_id = format!("exec-{}-{seq}", std::process::id());
        let info = VmExecInfo {
            exec_id: exec_id.clone(),
            session_id: new_exec.session_id,
            tool_call_id: new_exec.tool_call_id,
            command: new_exec.command,
            cwd_guest: new_exec.cwd_guest,
            started_ms: SafeU64::saturating(new_exec.started_ms),
            stdin_open: true,
            state: VmExecState::Running,
            exit_code: None,
            detached: false,
        };
        inner.entries.insert(
            exec_id.clone(),
            VmExecEntry {
                owner_session_id: new_exec.owner_session_id,
                seq,
                info,
                control,
                guestd: new_exec.guestd,
            },
        );
        (
            exec_id.clone(),
            receiver,
            ExecGuard {
                registry: self.clone(),
                exec_id,
            },
        )
    }

    pub(super) fn remove(&self, exec_id: &str) {
        let mut inner = self.lock();
        if let Some(entry) = inner.entries.remove(exec_id) {
            inner
                .ended
                .push_back((entry.info.exec_id, entry.owner_session_id));
            while inner.ended.len() > ENDED_EXEC_HISTORY {
                inner.ended.pop_front();
            }
        }
    }

    pub(super) fn was_ended(&self, owner_session_id: &str, exec_id: &str) -> bool {
        self.lock()
            .ended
            .iter()
            .any(|(id, owner)| id == exec_id && owner == owner_session_id)
    }

    pub(super) fn list(&self, owner_session_id: &str) -> Vec<VmExecInfo> {
        let inner = self.lock();
        let mut entries: Vec<&VmExecEntry> = inner
            .entries
            .values()
            .filter(|entry| entry.owner_session_id == owner_session_id)
            .collect();
        entries.sort_by_key(|entry| (entry.info.started_ms.get(), entry.seq));
        entries
            .into_iter()
            .map(|entry| entry.info.clone())
            .collect()
    }

    pub(super) fn find_control(
        &self,
        owner_session_id: &str,
        exec_id: &str,
    ) -> Option<tokio::sync::mpsc::UnboundedSender<ExecRequest>> {
        self.lock()
            .entries
            .get(exec_id)
            .filter(|entry| entry.owner_session_id == owner_session_id)
            .map(|entry| entry.control.clone())
    }

    pub(super) fn latest_control(
        &self,
        owner_session_id: &str,
    ) -> Option<tokio::sync::mpsc::UnboundedSender<ExecRequest>> {
        let inner = self.lock();
        inner
            .entries
            .values()
            .filter(|entry| entry.owner_session_id == owner_session_id && !entry.guestd)
            .max_by_key(|entry| (entry.info.started_ms.get(), entry.seq))
            .map(|entry| entry.control.clone())
    }

    pub(super) fn set_stdin_open(&self, owner_session_id: &str, exec_id: &str, stdin_open: bool) {
        let mut inner = self.lock();
        if let Some(entry) = inner.entries.get_mut(exec_id)
            && entry.owner_session_id == owner_session_id
        {
            entry.info.stdin_open = stdin_open;
        }
    }
}

impl VmService {
    /// Danh sách exec đang chạy của VM thuộc `owner_session_id`, cũ trước.
    #[must_use]
    pub fn list_execs(&self, owner_session_id: &str) -> Vec<VmExecInfo> {
        self.exec_registry.list(owner_session_id)
    }

    pub(super) async fn guestd_list_execs(
        &self,
        owner_session_id: &str,
    ) -> Result<Vec<windagent_guestd_proto::ExecRecord>, String> {
        match tokio::time::timeout(
            GUESTD_LIST_TIMEOUT,
            self.guestd.list_execs(owner_session_id),
        )
        .await
        {
            Ok(Ok(records)) => Ok(records),
            Ok(Err(error)) => Err(error.to_string()),
            Err(_) => Err("hết hạn chờ danh sách lệnh từ daemon guest".to_string()),
        }
    }

    /// Danh sách exec cho `vm/exec_list`: exec do host hiện tại theo dõi +
    /// exec "mồ côi" (guestd biết nhưng host hiện tại không có kênh điều
    /// khiển — thường là lệnh từ lần host chạy trước) với `detached = true`.
    /// Terminal và script đồng bộ nội bộ không hiện ở đây.
    pub async fn list_execs_all(&self, owner_session_id: &str) -> Vec<VmExecInfo> {
        let mut execs = self.exec_registry.list(owner_session_id);
        if !self.guestd_connected(owner_session_id) {
            return execs;
        }
        let records = match self.guestd_list_execs(owner_session_id).await {
            Ok(records) => records,
            Err(error) => {
                eprintln!(
                    "windagent-runtime-host: lấy danh sách lệnh guestd cho {owner_session_id} lỗi: {error}"
                );
                return execs;
            }
        };
        let local_requests: HashSet<&str> = execs
            .iter()
            .filter_map(|entry| entry.tool_call_id.as_ref().map(ToolCallId::as_str))
            .collect();
        let mut detached = Vec::new();
        for record in records {
            if record
                .tag
                .as_deref()
                .is_some_and(|tag| tag == "sync" || tag == TERMINAL_TAG)
            {
                continue;
            }
            if local_requests.contains(record.request_id.as_str()) {
                continue;
            }
            let (state, exit_code) = match record.state {
                ExecState::Running => (VmExecState::Running, None),
                ExecState::Exited(exit) => (VmExecState::Exited, exit.code),
            };
            detached.push(VmExecInfo {
                exec_id: record.exec_id,
                session_id: SessionId::from(owner_session_id),
                tool_call_id: None,
                command: record.command,
                cwd_guest: record.cwd,
                started_ms: SafeU64::saturating(record.started_ms),
                stdin_open: state == VmExecState::Running && record.stdin_open,
                state,
                exit_code,
                detached: true,
            });
        }
        execs.extend(detached);
        execs.sort_by_key(|entry| entry.started_ms.get());
        execs
    }

    /// Vì sao không đọc được một lệnh khi daemon guest chưa nối: lệnh host còn
    /// theo dõi thì phải chờ máy ảo, lệnh khác thì không còn.
    pub(super) fn exec_out_of_reach(
        &self,
        owner_session_id: &str,
        exec_id: &str,
    ) -> VmOperationError {
        let followed = self
            .exec_registry
            .list(owner_session_id)
            .iter()
            .any(|exec| exec.exec_id == exec_id);
        if followed {
            VmOperationError::new(ErrorCode::LifecycleConflict, "Máy ảo chưa kết nối.")
        } else {
            VmOperationError::new(ErrorCode::NotFound, "Không tìm thấy lệnh trong máy ảo.")
        }
    }

    /// Bỏ một exec đã kết thúc khỏi sổ guestd (chỉ exec đã thoát).
    pub async fn exec_forget(
        &self,
        owner_session_id: &str,
        exec_id: &str,
    ) -> Result<bool, VmOperationError> {
        if !self.guestd_connected(owner_session_id) {
            return Err(self.exec_out_of_reach(owner_session_id, exec_id));
        }
        let records = self
            .guestd_list_execs(owner_session_id)
            .await
            .map_err(|error| {
                VmOperationError::new(
                    ErrorCode::Internal,
                    format!("Không lấy được danh sách lệnh trong máy ảo: {error}"),
                )
            })?;
        let Some(record) = records.into_iter().find(|record| record.exec_id == exec_id) else {
            return Err(VmOperationError::new(
                ErrorCode::NotFound,
                "Không tìm thấy lệnh trong máy ảo.",
            ));
        };
        if matches!(record.state, ExecState::Running) {
            return Err(VmOperationError::new(
                ErrorCode::LifecycleConflict,
                "Lệnh đang chạy, chỉ bỏ được lệnh đã kết thúc.",
            ));
        }
        match self.guestd.forget(owner_session_id, exec_id).await {
            Ok(()) => Ok(true),
            Err(GuestdError::Rejected(op)) if op.code == GuestdErrorCode::NotFound => Ok(false),
            Err(error) => Err(VmOperationError::new(
                ErrorCode::Internal,
                format!("Không bỏ được lệnh khỏi sổ guest: {error}"),
            )),
        }
    }

    /// Hủy riêng một lệnh đang chạy. `NotFound` nếu không có exec đó hoặc
    /// thuộc VM khác; `false` nếu lệnh đã kết thúc trước khi yêu cầu tới.
    /// Lệnh detached (không có kênh điều khiển trên host) hủy qua guestd:
    /// `Signal Term`, sau đó `Signal Kill` nếu chưa thoát.
    pub async fn cancel_exec(
        &self,
        owner_session_id: &str,
        exec_id: &str,
    ) -> Result<bool, ErrorCode> {
        let Some(control) = self.exec_registry.find_control(owner_session_id, exec_id) else {
            if self.exec_registry.was_ended(owner_session_id, exec_id) {
                return Ok(false);
            }
            if !self.guestd_connected(owner_session_id) {
                return Err(ErrorCode::NotFound);
            }
            let records = self
                .guestd_list_execs(owner_session_id)
                .await
                .map_err(|error| {
                    eprintln!(
                        "windagent-runtime-host: lấy danh sách lệnh guestd để hủy lỗi: {error}"
                    );
                    ErrorCode::Internal
                })?;
            let Some(record) = records.into_iter().find(|record| record.exec_id == exec_id) else {
                return Err(ErrorCode::NotFound);
            };
            if !matches!(record.state, ExecState::Running) {
                return Ok(false);
            }
            return match self
                .guestd
                .signal(owner_session_id, exec_id, Signal::Term)
                .await
            {
                Ok(()) => {
                    let guestd = self.guestd.clone();
                    let owner = owner_session_id.to_string();
                    let target = exec_id.to_string();
                    tokio::spawn(async move {
                        tokio::time::sleep(GUESTD_KILL_DELAY).await;
                        let _ = guestd.signal(&owner, &target, Signal::Kill).await;
                    });
                    Ok(true)
                }
                Err(GuestdError::Rejected(op))
                    if op.code == GuestdErrorCode::InvalidArgument
                        || op.code == GuestdErrorCode::NotFound =>
                {
                    Ok(false)
                }
                Err(_) => Err(ErrorCode::Internal),
            };
        };
        let (reply, rx) = oneshot::channel();
        if control.send(ExecRequest::Cancel { reply }).is_err() {
            return Ok(false);
        }
        match tokio::time::timeout(EXEC_CONTROL_TIMEOUT, rx).await {
            Ok(Ok(cancelled)) => Ok(cancelled),
            Ok(Err(_)) => Ok(false),
            Err(_) => Err(ErrorCode::Internal),
        }
    }

    /// Ghi dữ liệu UTF-8 vào stdin của một lệnh đang chạy (và gửi EOF nếu
    /// `close`). Trả `(số byte đã nhận, stdin còn mở)`.
    pub async fn exec_stdin(
        &self,
        owner_session_id: &str,
        exec_id: &str,
        data: String,
        close: bool,
    ) -> Result<(u64, bool), ErrorCode> {
        if data.len() > MAX_GUESTD_INPUT_BYTES {
            return Err(ErrorCode::InvalidParams);
        }
        let Some(control) = self.exec_registry.find_control(owner_session_id, exec_id) else {
            if self.exec_registry.was_ended(owner_session_id, exec_id) {
                return Ok((0, false));
            }
            return Err(ErrorCode::NotFound);
        };
        let deadline = Instant::now() + EXEC_STDIN_DEADLINE;
        let (reply, rx) = oneshot::channel();
        if control
            .send(ExecRequest::Stdin {
                data: data.into_bytes(),
                close,
                deadline,
                reply,
            })
            .is_err()
        {
            return Ok((0, false));
        }
        match tokio::time::timeout(EXEC_CONTROL_TIMEOUT, rx).await {
            Ok(Ok(Ok((accepted, stdin_open)))) => {
                self.exec_registry
                    .set_stdin_open(owner_session_id, exec_id, stdin_open);
                Ok((accepted as u64, stdin_open))
            }
            Ok(Ok(Err(error))) => {
                eprintln!("windagent-runtime-host: ghi stdin VM lỗi: {error}");
                Err(ErrorCode::Internal)
            }
            Ok(Err(_)) => {
                self.exec_registry
                    .set_stdin_open(owner_session_id, exec_id, false);
                Ok((0, false))
            }
            Err(_) => Err(ErrorCode::Internal),
        }
    }

    /// Chạy một lệnh qua daemon guestd (không giữ `vm_lock` trong lúc chạy):
    /// nhận event output/exit, xử lý hủy (SIGTERM→SIGKILL sau 2 s), timeout,
    /// stdin và yêu cầu điều khiển từ `ExecRegistry`.
    pub(super) async fn exec_via_guestd(
        &self,
        session_id: &str,
        spawn: SpawnRequest,
        timeout: Duration,
        progress: Option<ProgressListener>,
        cancel: CancellationToken,
        mut control: Option<tokio::sync::mpsc::UnboundedReceiver<ExecRequest>>,
    ) -> Result<CommandOutcome, String> {
        let started = Instant::now();
        let mut handle = self
            .guestd
            .spawn(session_id, spawn)
            .await
            .map_err(guestd_spawn_error)?;
        let exec_id = handle.exec_id.clone();
        let deadline = started + timeout;
        let mut out: Vec<u8> = Vec::new();
        let mut err_out: Vec<u8> = Vec::new();
        let mut captured = 0usize;
        let mut truncated = false;
        let mut cancelled = false;
        let mut user_cancelled = false;
        let mut timed_out = false;
        let mut kill_at: Option<Instant> = None;
        let mut kill_sent = false;
        let mut give_up_at: Option<Instant> = None;
        let mut live = LiveTail::new(Instant::now());
        let (mut out_text, mut err_text) = (Vec::new(), Vec::new());
        let mut next_tick = Instant::now() + PROGRESS_INTERVAL;
        loop {
            if self
                .poll_exec_watch(
                    session_id,
                    &exec_id,
                    &cancel,
                    deadline,
                    user_cancelled,
                    &mut cancelled,
                    &mut timed_out,
                    &mut kill_at,
                    &mut kill_sent,
                    &mut give_up_at,
                )
                .await
            {
                return Ok(CommandOutcome {
                    exit_code: None,
                    sync_note: None,
                    stdout: out,
                    stderr: err_out,
                    truncated,
                    timed_out,
                    cancelled,
                    user_cancelled,
                    rejected: false,
                    duration: started.elapsed(),
                });
            }
            let control_req = async {
                match control.as_mut() {
                    Some(receiver) => receiver.recv().await,
                    None => std::future::pending::<Option<ExecRequest>>().await,
                }
            };
            tokio::select! {
                biased;
                () = cancel.cancelled(), if !cancelled => {}
                () = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)), if !cancelled && !user_cancelled && !timed_out => {}
                request = control_req => {
                    if let Some(request) = request {
                        self.handle_exec_control(
                            session_id,
                            &exec_id,
                            request,
                            &mut user_cancelled,
                            &mut kill_at,
                        )
                        .await;
                    }
                }
                event = handle.next_event() => {
                    match event {
                        Some(ExecEvent::Output { stream, data, .. }) => {
                            live.push(&data);
                            let pending = match stream {
                                Stream::Stdout => &mut out_text,
                                Stream::Stderr => &mut err_text,
                            };
                            pending.extend_from_slice(&data);
                            let text = take_text(pending);
                            if !text.is_empty() {
                                let _ = self.exec_output_tx.send((
                                    session_id.to_string(),
                                    exec_id.clone(),
                                    text,
                                ));
                            }
                            captured = captured.saturating_add(data.len());
                            if captured <= MAX_COLLECT_BYTES {
                                match stream {
                                    Stream::Stdout => out.extend_from_slice(&data),
                                    Stream::Stderr => err_out.extend_from_slice(&data),
                                }
                            } else {
                                truncated = true;
                            }
                        }
                        Some(ExecEvent::Exit(exit)) => {
                            if exit.timed_out {
                                timed_out = true;
                            }
                            return Ok(CommandOutcome {
                                exit_code: exit.code,
                                sync_note: None,
                                stdout: out,
                                stderr: err_out,
                                truncated,
                                timed_out,
                                cancelled,
                                user_cancelled,
                                rejected: false,
                                duration: started.elapsed(),
                            });
                        }
                        Some(ExecEvent::Lost { reason }) => {
                            return Err(format!(
                                "Mất kết nối daemon guest trong máy ảo khi lệnh đang chạy: {reason}. Lệnh không được tự chạy lại."
                            ));
                        }
                        None => {
                            return Err(
                                "Mất kết nối daemon guest trong máy ảo khi lệnh đang chạy. Lệnh không được tự chạy lại."
                                    .to_string(),
                            );
                        }
                    }
                }
                () = tokio::time::sleep_until(tokio::time::Instant::from_std(next_tick)) => {
                    next_tick = Instant::now() + PROGRESS_INTERVAL;
                    if let Some(preview) = live.tick(Instant::now())
                        && let Some(listener) = &progress
                    {
                        listener(preview);
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn poll_exec_watch(
        &self,
        session_id: &str,
        exec_id: &str,
        cancel: &CancellationToken,
        deadline: Instant,
        user_cancelled: bool,
        cancelled: &mut bool,
        timed_out: &mut bool,
        kill_at: &mut Option<Instant>,
        kill_sent: &mut bool,
        give_up_at: &mut Option<Instant>,
    ) -> bool {
        if !*cancelled && cancel.is_cancelled() {
            *cancelled = true;
            let _ = self.guestd.signal(session_id, exec_id, Signal::Term).await;
            if kill_at.is_none() {
                *kill_at = Some(Instant::now() + GUESTD_KILL_DELAY);
            }
        }
        if !*cancelled && !user_cancelled && !*timed_out && Instant::now() >= deadline {
            *timed_out = true;
            let _ = self.guestd.signal(session_id, exec_id, Signal::Term).await;
            if kill_at.is_none() {
                *kill_at = Some(Instant::now() + GUESTD_KILL_DELAY);
            }
        }
        if let Some(at) = *kill_at
            && !*kill_sent
            && Instant::now() >= at
        {
            let _ = self.guestd.signal(session_id, exec_id, Signal::Kill).await;
            *kill_sent = true;
            *give_up_at = Some(Instant::now() + GUESTD_GIVE_UP);
        }
        if let Some(at) = *give_up_at
            && Instant::now() >= at
        {
            return true;
        }
        false
    }

    async fn handle_exec_control(
        &self,
        session_id: &str,
        exec_id: &str,
        request: ExecRequest,
        user_cancelled: &mut bool,
        kill_at: &mut Option<Instant>,
    ) {
        match request {
            ExecRequest::Cancel { reply } => {
                let ok = self
                    .guestd
                    .signal(session_id, exec_id, Signal::Term)
                    .await
                    .is_ok();
                if ok {
                    *user_cancelled = true;
                    if kill_at.is_none() {
                        *kill_at = Some(Instant::now() + GUESTD_KILL_DELAY);
                    }
                }
                let _ = reply.send(ok);
            }
            ExecRequest::Stdin {
                data,
                close,
                deadline,
                reply,
            } => {
                let result = if Instant::now() >= deadline {
                    Ok((0usize, true))
                } else {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    match tokio::time::timeout(
                        remaining,
                        self.guestd.write_stdin(session_id, exec_id, &data, close),
                    )
                    .await
                    {
                        Err(_) => Ok((0usize, true)),
                        Ok(Ok(())) => Ok((data.len(), !close)),
                        Ok(Err(GuestdError::Rejected(error)))
                            if error.code == GuestdErrorCode::InvalidArgument =>
                        {
                            Ok((0usize, false))
                        }
                        Ok(Err(error)) => Err(error.to_string()),
                    }
                };
                let _ = reply.send(result);
            }
            ExecRequest::Resources { reply, .. } => {
                let _ = reply.send(Err(
                                    "Lệnh đang chạy qua daemon guest; tài nguyên phải đổi qua đường rảnh, không qua exec này."
                                        .to_string(),
                                ));
            }
            ExecRequest::Service { reply, .. } => {
                let _ = reply.send(Err(
                                    "Lệnh đang chạy qua daemon guest; dịch vụ phải gọi qua đường rảnh, không qua exec này."
                                        .to_string(),
                                ));
            }
        }
    }
}
