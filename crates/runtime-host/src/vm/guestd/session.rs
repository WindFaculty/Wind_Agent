use std::collections::VecDeque;

use super::*;

pub(super) fn truncated_marker(dropped_bytes: u64) -> Vec<u8> {
    format!("[... output bị cắt do vượt giới hạn hàng đợi host: bỏ {dropped_bytes} byte ...]\n")
        .into_bytes()
}

#[derive(Default)]
pub(super) struct SessionState {
    pub(super) active: Option<Arc<Conn>>,
    pub(super) info: Option<ConnInfo>,
    pub(super) last_error: Option<String>,
    pub(super) handles: HashMap<String, HandleEntry>,
    pub(super) next_conn_id: u64,
    pub(super) next_handle_id: u64,
    /// `exec_id` có Response `Spawned` đã tới nhưng người gọi chưa kịp đăng
    /// ký handle; event tới sớm được giữ lại ở đây (có giới hạn byte).
    pub(super) pending_handle_ids: HashSet<String>,
    pub(super) buffered_events: HashMap<String, BufferedEvents>,
    /// Đã phát hiện reconnect sau host restart nhưng chưa dọn xong terminal
    /// mồ côi; nối lại tiếp theo sẽ thử lại.
    pub(super) pending_terminal_cleanup: bool,
}

#[derive(Default)]
pub(super) struct BufferedEvents {
    pub(super) events: Vec<(Event, Vec<u8>)>,
    pub(super) bytes: usize,
    pub(super) overflowed: bool,
    pub(super) dropped_bytes: u64,
    pub(super) saw_exit: bool,
}

pub(super) struct ConnInfo {
    pub(super) boot_id: String,
    pub(super) guestd_version: String,
    pub(super) reconnects: u32,
    pub(super) capabilities: Vec<Capability>,
}

pub(super) struct Session {
    pub(super) session_id: String,
    pub(super) token: String,
    pub(super) port: u16,
    pub(super) cancel: CancellationToken,
    pub(super) next_req_id: AtomicU64,
    pub(super) conn_gen: watch::Sender<u64>,
    pub(super) state: StdMutex<SessionState>,
    pub(super) accept_task: StdMutex<Option<tokio::task::JoinHandle<()>>>,
    pub(super) request_timeout: Duration,
    pub(super) hello_timeout: Duration,
}

impl Session {
    pub(super) fn lock_state(&self) -> std::sync::MutexGuard<'_, SessionState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn bump_gen(&self) {
        self.conn_gen
            .send_modify(|value| *value = value.wrapping_add(1));
    }

    pub(super) fn has_active_connection(&self) -> bool {
        self.lock_state().active.is_some()
    }

    pub(super) fn active_conn(&self) -> Option<Arc<Conn>> {
        self.lock_state().active.clone()
    }

    pub(super) fn has_handle(&self, exec_id: &str) -> bool {
        self.lock_state().handles.contains_key(exec_id)
    }

    /// Tối đa `max_bytes` byte cuối của lệnh đang có handle theo dõi.
    pub(super) fn tail(&self, exec_id: &str, max_bytes: usize) -> Option<Vec<u8>> {
        let state = self.lock_state();
        let tail = &state.handles.get(exec_id)?.tail;
        let skip = tail.len().saturating_sub(max_bytes);
        Some(tail.iter().skip(skip).copied().collect())
    }

    pub(super) fn set_last_error(&self, message: String) {
        self.lock_state().last_error = Some(message);
    }

    pub(super) fn forget_handle(&self, exec_id: &str, entry_id: u64) {
        let mut state = self.lock_state();
        if state
            .handles
            .get(exec_id)
            .is_some_and(|entry| entry.id == entry_id)
        {
            state.handles.remove(exec_id);
        }
    }

    pub(super) async fn shutdown(self: &Arc<Self>) {
        self.cancel.cancel();
        let accept_task = self
            .accept_task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(task) = accept_task {
            let _ = task.await;
        }
        let (active, entries) = {
            let mut state = self.lock_state();
            let active = state.active.take();
            let entries = state
                .handles
                .drain()
                .map(|(_, entry)| entry)
                .collect::<Vec<_>>();
            state.pending_handle_ids.clear();
            state.buffered_events.clear();
            (active, entries)
        };
        if let Some(conn) = active {
            conn.cancel.cancel();
            conn.fail_pending(GuestdError::Disconnected);
        }
        for entry in entries {
            if !entry.exited {
                let _ = entry.tx.send(ExecEvent::Lost {
                    reason: REASON_SESSION_GONE.to_string(),
                });
            }
        }
        self.bump_gen();
    }
}

pub(super) struct HandleEntry {
    pub(super) id: u64,
    pub(super) tx: mpsc::UnboundedSender<ExecEvent>,
    pub(super) stdout_next: u64,
    pub(super) stderr_next: u64,
    pub(super) exited: bool,
    /// Tổng byte output đã đẩy vào hàng đợi của handle nhưng người đọc chưa
    /// lấy ra (gồm cả event còn trong kênh nội bộ và kênh người dùng).
    pub(super) pending_bytes: Arc<AtomicU64>,
    pub(super) pending_events: Arc<AtomicU64>,
    /// Đã từng bỏ output vì vượt giới hạn hàng đợi; lần đầu gửi marker báo cắt.
    pub(super) overflowed: bool,
    pub(super) dropped_bytes: u64,
    /// Phần cuối của output, để người thứ hai đọc được trong khi lệnh đang
    /// có người theo dõi (mỗi lệnh chỉ gắn được một handle).
    pub(super) tail: VecDeque<u8>,
}

/// Bằng mức đọc tối đa của `vm.exec.output`.
const MAX_TAIL_BYTES: usize = 128 * 1024;

fn keep_tail(tail: &mut VecDeque<u8>, data: &[u8]) {
    let data = &data[data.len().saturating_sub(MAX_TAIL_BYTES)..];
    let over = (tail.len() + data.len()).saturating_sub(MAX_TAIL_BYTES);
    tail.drain(..over);
    tail.extend(data);
}

pub(super) struct ReattachItem {
    pub(super) exec_id: String,
    pub(super) entry_id: u64,
    pub(super) stdout_offset: u64,
    pub(super) stderr_offset: u64,
}

pub(super) struct Conn {
    pub(super) id: u64,
    pub(super) write_tx: mpsc::Sender<Vec<u8>>,
    pub(super) pending: StdMutex<HashMap<u64, PendingReq>>,
    pub(super) cancel: CancellationToken,
}

pub(super) struct PendingReq {
    pub(super) tx: oneshot::Sender<Result<Reply, GuestdError>>,
    pub(super) kind: PendingKind,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum PendingKind {
    Normal,
    Spawn,
    /// Request `Attach`: mang theo đích để phát marker `dropped_*` ngay trong
    /// vòng đọc, trước các khung `Output` phát lại phía sau.
    Attach {
        exec_id: String,
        entry_id: u64,
    },
}

impl Conn {
    pub(super) fn pending_lock(&self) -> std::sync::MutexGuard<'_, HashMap<u64, PendingReq>> {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn fail_pending(&self, error: GuestdError) {
        let mut pending = self.pending_lock();
        for (_, req) in pending.drain() {
            let _ = req.tx.send(Err(error.clone()));
        }
    }
}

pub(super) struct InstallOutcome {
    pub(super) old_conn: Option<Arc<Conn>>,
    pub(super) reattach: Vec<ReattachItem>,
    pub(super) lost_entries: Vec<HandleEntry>,
    pub(super) cleanup_orphan_terminals: bool,
}

pub(super) fn install_connection(
    session: &Session,
    conn: &Arc<Conn>,
    hello: &Hello,
) -> InstallOutcome {
    let mut state = session.lock_state();
    let old_conn = state.active.replace(Arc::clone(conn));
    let previous_boot = state.info.as_ref().map(|info| info.boot_id.clone());
    let rebooted = previous_boot
        .as_deref()
        .is_some_and(|boot_id| boot_id != hello.boot_id);
    // Lần kết nối đầu tiên của hub với daemon đã phải nối lại (reconnects > 0):
    // host vừa khởi động lại còn daemon/ledger cũ vẫn sống trong guest. Nếu
    // lần dọn trước bị đứt giữa chừng thì nối lại sẽ thử tiếp.
    let cleanup_orphan_terminals = if rebooted {
        state.pending_terminal_cleanup = false;
        false
    } else if hello.reconnects > 0 && (previous_boot.is_none() || state.pending_terminal_cleanup) {
        state.pending_terminal_cleanup = true;
        true
    } else {
        false
    };
    state.info = Some(ConnInfo {
        boot_id: hello.boot_id.clone(),
        guestd_version: hello.guestd_version.clone(),
        reconnects: hello.reconnects,
        capabilities: hello.capabilities.clone(),
    });
    state.last_error = None;
    let mut reattach = Vec::new();
    let mut lost_entries = Vec::new();
    if rebooted {
        lost_entries = state.handles.drain().map(|(_, entry)| entry).collect();
        state.pending_handle_ids.clear();
        state.buffered_events.clear();
    } else {
        for (exec_id, entry) in &state.handles {
            if !entry.exited {
                reattach.push(ReattachItem {
                    exec_id: exec_id.clone(),
                    entry_id: entry.id,
                    stdout_offset: entry.stdout_next,
                    stderr_offset: entry.stderr_next,
                });
            }
        }
    }
    drop(state);
    session.bump_gen();
    InstallOutcome {
        old_conn,
        reattach,
        lost_entries,
        cleanup_orphan_terminals,
    }
}

pub(super) fn detach_connection(session: &Session, conn_id: u64, error: Option<String>) {
    let mut state = session.lock_state();
    let was_active = state.active.as_ref().is_some_and(|conn| conn.id == conn_id);
    if was_active {
        state.active = None;
    }
    if let Some(error) = error {
        state.last_error = Some(error);
    }
    drop(state);
    if was_active {
        session.bump_gen();
    }
}

pub(super) fn handle_incoming(
    session: &Arc<Session>,
    conn: &Arc<Conn>,
    frame: Frame,
    payload: Vec<u8>,
) -> bool {
    match frame {
        Frame::Response { id, result } => {
            handle_response(session, conn, id, result);
            true
        }
        Frame::Event(event) => {
            if matches!(event, Event::Output { .. }) && payload.len() > OUTPUT_CHUNK_BYTES {
                return false;
            }
            handle_event(session, conn, event, payload);
            true
        }
        // Guest chỉ gửi Response/Event sau bắt tay; Hello/Request/HelloAck là vi phạm.
        Frame::Hello(_) | Frame::HelloAck(_) | Frame::Request { .. } => false,
    }
}

pub(super) fn handle_response(session: &Session, conn: &Conn, id: u64, result: OpResult) {
    let Some(pending) = conn.pending_lock().remove(&id) else {
        return;
    };
    if matches!(pending.kind, PendingKind::Spawn)
        && let OpResult::Ok(Reply::Spawned {
            exec_id,
            existing: false,
            ..
        }) = &result
    {
        session
            .lock_state()
            .pending_handle_ids
            .insert(exec_id.clone());
    }
    if let (
        PendingKind::Attach { exec_id, entry_id },
        OpResult::Ok(Reply::Attached {
            dropped_stdout,
            dropped_stderr,
            ..
        }),
    ) = (&pending.kind, &result)
    {
        let mut state = session.lock_state();
        if state
            .active
            .as_ref()
            .is_some_and(|active| active.id == conn.id)
            && let Some(entry) = state.handles.get_mut(exec_id)
            && entry.id == *entry_id
            && !entry.exited
        {
            if *dropped_stdout > 0 {
                send_marker(entry, Stream::Stdout, *dropped_stdout);
            }
            if *dropped_stderr > 0 {
                send_marker(entry, Stream::Stderr, *dropped_stderr);
            }
        }
    }
    let mapped = match result {
        OpResult::Ok(reply) => Ok(reply),
        OpResult::Err(error) => Err(GuestdError::Rejected(error)),
    };
    let _ = pending.tx.send(mapped);
}

pub(super) fn handle_event(session: &Session, conn: &Conn, event: Event, payload: Vec<u8>) {
    let mut state = session.lock_state();
    if state
        .active
        .as_ref()
        .is_none_or(|active| active.id != conn.id)
    {
        return;
    }
    match event {
        Event::Output {
            exec_id,
            stream,
            offset,
        } => {
            if let Some(entry) = state.handles.get_mut(&exec_id) {
                if !entry.exited {
                    deliver_output(entry, stream, offset, payload);
                }
            } else if state.pending_handle_ids.contains(&exec_id) && !payload.is_empty() {
                let buffered = state.buffered_events.entry(exec_id.clone()).or_default();
                if buffered.bytes.saturating_add(payload.len()) > MAX_BUFFERED_EVENT_BYTES
                    || buffered.events.len() >= MAX_BUFFERED_EVENT_COUNT
                {
                    buffered.overflowed = true;
                    buffered.dropped_bytes =
                        buffered.dropped_bytes.saturating_add(payload.len() as u64);
                } else {
                    buffered.bytes += payload.len();
                    buffered.events.push((
                        Event::Output {
                            exec_id,
                            stream,
                            offset,
                        },
                        payload,
                    ));
                }
            }
        }
        Event::Exit { exec_id, exit } => {
            if let Some(entry) = state.handles.get_mut(&exec_id) {
                if !entry.exited {
                    entry.exited = true;
                    let _ = entry.tx.send(ExecEvent::Exit(exit));
                }
            } else if state.pending_handle_ids.contains(&exec_id) {
                let buffered = state.buffered_events.entry(exec_id.clone()).or_default();
                if !buffered.saw_exit {
                    buffered.saw_exit = true;
                    buffered
                        .events
                        .push((Event::Exit { exec_id, exit }, Vec::new()));
                }
            }
        }
    }
}

/// Ghi một khúc output vào handle, bỏ phần đã giao và cập nhật offset kế tiếp.
/// Nếu tổng byte đang chờ của handle vượt giới hạn thì bỏ khúc đó, đánh dấu
/// tràn và gửi một marker báo cắt; `Exit` vẫn đi qua đường riêng nên không mất.
pub(super) fn deliver_output(entry: &mut HandleEntry, stream: Stream, offset: u64, data: Vec<u8>) {
    let next = match stream {
        Stream::Stdout => &mut entry.stdout_next,
        Stream::Stderr => &mut entry.stderr_next,
    };
    let (adjusted_offset, data) = if offset < *next {
        let skip = *next - offset;
        if skip >= data.len() as u64 {
            return;
        }
        (*next, data[skip as usize..].to_vec())
    } else {
        (offset, data)
    };
    if data.is_empty() {
        return;
    }
    keep_tail(&mut entry.tail, &data);
    let end = adjusted_offset.saturating_add(data.len() as u64);
    let pending = entry.pending_bytes.load(Ordering::Relaxed);
    let pending_events = entry.pending_events.load(Ordering::Relaxed);
    if pending.saturating_add(data.len() as u64) > MAX_HANDLE_PENDING_BYTES
        || pending_events >= MAX_HANDLE_PENDING_EVENTS
    {
        entry.dropped_bytes = entry.dropped_bytes.saturating_add(data.len() as u64);
        *next = end;
        if !entry.overflowed {
            entry.overflowed = true;
            let _ = entry.tx.send(ExecEvent::Output {
                stream,
                offset: adjusted_offset,
                data: truncated_marker(entry.dropped_bytes),
            });
        }
        return;
    }
    *next = end;
    entry
        .pending_bytes
        .fetch_add(data.len() as u64, Ordering::Relaxed);
    entry.pending_events.fetch_add(1, Ordering::Relaxed);
    let _ = entry.tx.send(ExecEvent::Output {
        stream,
        offset: adjusted_offset,
        data,
    });
}

pub(super) fn send_marker(entry: &mut HandleEntry, stream: Stream, dropped: u64) {
    let offset = match stream {
        Stream::Stdout => entry.stdout_next,
        Stream::Stderr => entry.stderr_next,
    };
    let marker = format!("[... mất {dropped} byte output do vượt bộ đệm guest ...]\n");
    let _ = entry.tx.send(ExecEvent::Output {
        stream,
        offset,
        data: marker.into_bytes(),
    });
}

pub(super) fn lose_handle(session: &Session, exec_id: &str, entry_id: u64, reason: String) {
    let mut state = session.lock_state();
    if state
        .handles
        .get(exec_id)
        .is_some_and(|entry| entry.id == entry_id)
        && let Some(entry) = state.handles.remove(exec_id)
        && !entry.exited
    {
        let _ = entry.tx.send(ExecEvent::Lost { reason });
    }
}

pub(super) fn spawn_reattach(session: &Arc<Session>, conn: &Arc<Conn>, item: ReattachItem) {
    let session = Arc::clone(session);
    let conn = Arc::clone(conn);
    tokio::spawn(async move {
        let op = Op::Attach {
            exec_id: item.exec_id.clone(),
            stdout_offset: item.stdout_offset,
            stderr_offset: item.stderr_offset,
        };
        let timeout = session.request_timeout;
        let kind = PendingKind::Attach {
            exec_id: item.exec_id.clone(),
            entry_id: item.entry_id,
        };
        let result = send_on_conn(&session, &conn, op, Vec::new(), timeout, kind).await;
        match result {
            Ok(Reply::Attached { .. }) => {}
            Ok(other) => {
                session.set_last_error(format!(
                    "kết quả trả lời không mong đợi cho attach khi nối lại: {other:?}"
                ));
            }
            Err(GuestdError::Rejected(error)) => {
                let reason = if error.code == ErrorCode::NotFound {
                    REASON_ATTACH_NOT_FOUND.to_string()
                } else {
                    format!(
                        "Không thể gắn lại tiến trình trong guest: {}",
                        error.message
                    )
                };
                lose_handle(&session, &item.exec_id, item.entry_id, reason);
            }
            // Mất kết nối giữa chừng: lần nối lại sau sẽ tự Attach lại.
            Err(GuestdError::Disconnected) => {}
            Err(GuestdError::Timeout) => {
                session.set_last_error("hết hạn chờ Attach khi nối lại".to_string());
            }
            Err(error) => {
                session.set_last_error(format!("lỗi Attach khi nối lại: {error}"));
            }
        }
    });
}

/// Khi daemon nối lại sau khi host khởi động lại: mọi exec tag `terminal`
/// còn chạy trong ledger mà host không còn handle đều bị giết rồi quên (không
/// terminal nào sống qua restart). Không đụng exec tag khác hay exec host đang giữ.
pub(super) fn spawn_orphan_terminal_cleanup(session: Arc<Session>, conn: Arc<Conn>) {
    tokio::spawn(async move {
        let timeout = session.request_timeout;
        let reply = send_on_conn(
            &session,
            &conn,
            Op::ListExecs,
            Vec::new(),
            timeout,
            PendingKind::Normal,
        )
        .await;
        let Ok(Reply::Execs { execs }) = reply else {
            return;
        };
        let mut disconnected = false;
        for record in execs {
            if record.tag.as_deref() != Some(TERMINAL_TAG)
                || !matches!(record.state, ExecState::Running)
                || session.has_handle(&record.exec_id)
            {
                continue;
            }
            let kill = send_on_conn(
                &session,
                &conn,
                Op::Signal {
                    exec_id: record.exec_id.clone(),
                    signal: Signal::Kill,
                },
                Vec::new(),
                timeout,
                PendingKind::Normal,
            )
            .await;
            if matches!(kill, Err(GuestdError::Disconnected)) {
                disconnected = true;
                break;
            }
            let forget = send_on_conn(
                &session,
                &conn,
                Op::Forget {
                    exec_id: record.exec_id,
                },
                Vec::new(),
                timeout,
                PendingKind::Normal,
            )
            .await;
            if matches!(forget, Err(GuestdError::Disconnected)) {
                disconnected = true;
                break;
            }
        }
        if !disconnected {
            let mut state = session.lock_state();
            if state
                .active
                .as_ref()
                .is_some_and(|active| active.id == conn.id)
            {
                state.pending_terminal_cleanup = false;
            }
        }
    });
}

pub(super) async fn wait_for_connection(
    session: &Arc<Session>,
    deadline: Instant,
) -> Result<Arc<Conn>, GuestdError> {
    loop {
        if session.cancel.is_cancelled() {
            return Err(GuestdError::NotBound);
        }
        let mut rx = session.conn_gen.subscribe();
        if let Some(conn) = session.active_conn() {
            return Ok(conn);
        }
        let remaining = match deadline.checked_duration_since(Instant::now()) {
            Some(remaining) if !remaining.is_zero() => remaining,
            _ => return Err(GuestdError::NotConnected),
        };
        tokio::select! {
            () = session.cancel.cancelled() => return Err(GuestdError::NotBound),
            result = tokio::time::timeout(remaining, rx.changed()) => match result {
                Ok(Ok(())) => continue,
                Ok(Err(_)) | Err(_) => return Err(GuestdError::NotConnected),
            },
        }
    }
}

pub(super) async fn send_on_conn(
    session: &Session,
    conn: &Arc<Conn>,
    op: Op,
    payload: Vec<u8>,
    timeout: Duration,
    kind: PendingKind,
) -> Result<Reply, GuestdError> {
    let id = session.next_req_id.fetch_add(1, Ordering::Relaxed) + 1;
    let frame = Frame::Request { id, op };
    let bytes =
        encode_frame(&frame, &payload).map_err(|error| GuestdError::Protocol(error.to_string()))?;
    let (tx, rx) = oneshot::channel();
    conn.pending_lock().insert(id, PendingReq { tx, kind });
    // RAII: future bị hủy từ bên ngoài (vd. timeout bọc ngoài) vẫn gỡ pending.
    let _guard = PendingGuard { conn, id };
    let send = tokio::select! {
        () = conn.cancel.cancelled() => Err(GuestdError::Disconnected),
        result = tokio::time::timeout(timeout, conn.write_tx.send(bytes)) => match result {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err(GuestdError::Disconnected),
            Err(_) => Err(GuestdError::Timeout),
        },
    };
    send?;
    tokio::select! {
        biased;
        result = tokio::time::timeout(timeout, rx) => match result {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(GuestdError::Disconnected),
            Err(_) => Err(GuestdError::Timeout),
        },
        () = conn.cancel.cancelled() => Err(GuestdError::Disconnected),
    }
}

pub(super) struct PendingGuard<'a> {
    pub(super) conn: &'a Conn,
    pub(super) id: u64,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        self.conn.pending_lock().remove(&self.id);
    }
}

pub(super) fn create_handle(
    session: &Arc<Session>,
    exec_id: String,
    pid: u32,
    existing: bool,
) -> Result<(ExecHandle, u64), GuestdError> {
    let (user_tx, user_rx) = mpsc::channel(EVENT_QUEUE_CHUNKS);
    let (internal_tx, internal_rx) = mpsc::unbounded_channel();
    let pending_bytes = Arc::new(AtomicU64::new(0));
    let pending_events = Arc::new(AtomicU64::new(0));
    let entry_id = {
        let mut state = session.lock_state();
        if state.handles.contains_key(&exec_id) {
            return Err(GuestdError::Protocol(format!(
                "exec '{exec_id}' đã có handle sống trên hub"
            )));
        }
        state.next_handle_id = state.next_handle_id.wrapping_add(1);
        let id = state.next_handle_id;
        state.handles.insert(
            exec_id.clone(),
            HandleEntry {
                id,
                tx: internal_tx,
                stdout_next: 0,
                stderr_next: 0,
                exited: false,
                pending_bytes: Arc::clone(&pending_bytes),
                pending_events: Arc::clone(&pending_events),
                overflowed: false,
                dropped_bytes: 0,
                tail: VecDeque::new(),
            },
        );
        id
    };
    tokio::spawn(forward_events(internal_rx, user_tx));
    let handle = ExecHandle {
        exec_id: exec_id.clone(),
        pid,
        existing,
        events: user_rx,
        pending_bytes,
        pending_events,
        _guard: HandleGuard {
            session: Arc::clone(session),
            exec_id,
            entry_id,
        },
    };
    Ok((handle, entry_id))
}

pub(super) async fn forward_events(
    mut rx: mpsc::UnboundedReceiver<ExecEvent>,
    tx: mpsc::Sender<ExecEvent>,
) {
    while let Some(event) = rx.recv().await {
        // Kênh giới hạn đầy thì chờ ở task riêng này, không chặn vòng đọc.
        if tx.send(event).await.is_err() {
            break;
        }
    }
}

pub(super) fn claim_buffered_events(session: &Session, exec_id: &str, entry_id: u64) {
    let mut state = session.lock_state();
    state.pending_handle_ids.remove(exec_id);
    let Some(buffered) = state.buffered_events.remove(exec_id) else {
        return;
    };
    let Some(entry) = state.handles.get_mut(exec_id) else {
        return;
    };
    if entry.id != entry_id {
        return;
    }
    let mut marker_sent = false;
    for (event, payload) in buffered.events {
        match event {
            Event::Output { stream, offset, .. } => {
                if !entry.exited {
                    deliver_output(entry, stream, offset, payload);
                }
            }
            Event::Exit { exit, .. } => {
                if !entry.exited {
                    if buffered.overflowed && !marker_sent {
                        send_truncated_marker(entry, buffered.dropped_bytes);
                        marker_sent = true;
                    }
                    entry.exited = true;
                    let _ = entry.tx.send(ExecEvent::Exit(exit));
                }
            }
        }
    }
    if buffered.overflowed && !marker_sent && !entry.exited {
        send_truncated_marker(entry, buffered.dropped_bytes);
    }
}

pub(super) fn send_truncated_marker(entry: &mut HandleEntry, dropped_bytes: u64) {
    let _ = entry.tx.send(ExecEvent::Output {
        stream: Stream::Stdout,
        offset: entry.stdout_next,
        data: truncated_marker(dropped_bytes),
    });
}
