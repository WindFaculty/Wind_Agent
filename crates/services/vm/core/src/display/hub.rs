use super::*;

/// Quản lý màn hình theo phiên VM. Listener TCP nhận reverse VNC được giữ
/// mở suốt đời phiên (từ lúc gắn VM tới khi cleanup) để cổng không bị chiếm.
#[derive(Default)]
pub struct DisplayHub {
    pub(super) sessions: StdMutex<HashMap<String, Arc<DisplaySession>>>,
    /// Khóa tuần tự hóa thao tác mở/đóng/đổi vé/lease theo từng phiên.
    pub(super) ops: StdMutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    pub(super) wait_guest_timeout: Option<Duration>,
    pub(super) ticket_ttl: Option<Duration>,
    pub(super) guest_preface_timeout: Option<Duration>,
}

impl DisplayHub {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub(super) fn with_wait_timeout(timeout: Duration) -> Self {
        Self::with_limits(timeout, DISPLAY_TICKET_TTL, DISPLAY_GUEST_PREFACE_TIMEOUT)
    }

    #[cfg(test)]
    pub(super) fn with_limits(
        wait_guest_timeout: Duration,
        ticket_ttl: Duration,
        guest_preface_timeout: Duration,
    ) -> Self {
        Self {
            sessions: StdMutex::new(HashMap::new()),
            ops: StdMutex::new(HashMap::new()),
            wait_guest_timeout: Some(wait_guest_timeout),
            ticket_ttl: Some(ticket_ttl),
            guest_preface_timeout: Some(guest_preface_timeout),
        }
    }

    pub(super) fn lock_sessions(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<String, Arc<DisplaySession>>> {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn session(&self, session_id: &str) -> Option<Arc<DisplaySession>> {
        self.lock_sessions().get(session_id).cloned()
    }

    /// Khóa tuần tự hóa thao tác màn hình của phiên (mở, đóng, vé, lease).
    pub async fn lock_ops(&self, session_id: &str) -> OwnedMutexGuard<()> {
        let lock = {
            let mut ops = self
                .ops
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            ops.entry(session_id.to_string())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
                .clone()
        };
        lock.lock_owned().await
    }

    /// Cấp listener loopback cho phiên và giữ nó tới khi `unregister_session`.
    /// Ưu tiên cổng đã lưu (`preferred_port`) để gắn lại sau khi host khởi
    /// động lại vẫn khớp luật mạng đã cấp cho VM đang chạy; bận thì lấy cổng
    /// động khác. Trả về cổng đã bind.
    pub async fn bind_session(
        &self,
        session_id: &str,
        preferred_port: Option<u16>,
        root_workload: bool,
    ) -> std::io::Result<u16> {
        let _guard = self.lock_ops(session_id).await;
        let listener = match preferred_port.filter(|port| *port != 0) {
            Some(port) => match TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await {
                Ok(listener) => listener,
                Err(_) => TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?,
            },
            None => TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?,
        };
        let screen_port = listener.local_addr()?.port();
        let session = Arc::new(DisplaySession {
            listener: Arc::new(listener),
            screen_port,
            root_workload,
            network: StdMutex::new(windagent_vm::VmNetworkPreset::Default),
            inner: StdMutex::new(DisplayInner::default()),
            guest_id: AtomicU64::new(0),
            guest_claim: AtomicU64::new(0),
            auth_pending: AtomicU64::new(0),
            viewer_id: AtomicU64::new(0),
            next_guest_id: AtomicU64::new(0),
            next_viewer_id: AtomicU64::new(0),
            wait_guest_timeout: self
                .wait_guest_timeout
                .unwrap_or(DISPLAY_WAIT_GUEST_TIMEOUT),
            ticket_ttl: self.ticket_ttl.unwrap_or(DISPLAY_TICKET_TTL),
            guest_preface_timeout: self
                .guest_preface_timeout
                .unwrap_or(DISPLAY_GUEST_PREFACE_TIMEOUT),
        });
        let old = self.lock_sessions().insert(session_id.to_string(), session);
        if let Some(old) = old {
            old.shutdown();
        }
        Ok(screen_port)
    }

    /// Gỡ màn hình của phiên (cleanup/xóa phiên): đóng relay, viewer, guest
    /// và nhả listener TCP.
    pub async fn unregister_session(&self, session_id: &str) {
        let _guard = self.lock_ops(session_id).await;
        let old = self.lock_sessions().remove(session_id);
        if let Some(old) = old {
            old.shutdown();
        }
    }

    #[must_use]
    pub fn screen_port(&self, session_id: &str) -> Option<u16> {
        self.session(session_id).map(|session| session.screen_port)
    }

    #[must_use]
    pub fn root_workload(&self, session_id: &str) -> Option<bool> {
        self.session(session_id)
            .map(|session| session.root_workload)
    }

    /// Ghi nhớ preset mạng của phiên (khi gắn VM / đổi preset) để
    /// `display_open` từ chối sớm ngay cả khi máy ảo chưa kịp có `vm.json`.
    pub fn set_network(&self, session_id: &str, preset: windagent_vm::VmNetworkPreset) {
        if let Some(session) = self.session(session_id) {
            *session
                .network
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = preset;
        }
    }

    /// Preset mạng đã biết của phiên (mặc định Default).
    #[must_use]
    pub fn network(&self, session_id: &str) -> Option<windagent_vm::VmNetworkPreset> {
        self.session(session_id).map(|session| {
            *session
                .network
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        })
    }

    /// Relay WebSocket của phiên có đang mở không.
    #[must_use]
    pub fn is_open(&self, session_id: &str) -> bool {
        self.session(session_id)
            .is_some_and(|session| session.lock().ws.is_some())
    }

    /// Sessions whose display relay is currently open or whose input lease is
    /// not back with the agent.
    #[must_use]
    pub fn active_sessions(&self) -> Vec<String> {
        self.lock_sessions()
            .iter()
            .filter(|(_, session)| {
                let inner = session.lock();
                inner.ws.is_some() || inner.lease != DisplayLeaseHolder::Agent
            })
            .map(|(sid, _)| sid.clone())
            .collect()
    }

    /// Bắt đầu WebSocket relay cho phiên (sinh token guest mới, bind cổng
    /// động loopback, chạy vòng nhận reverse VNC). Gọi lặp khi đang mở trả
    /// lại relay hiện tại kèm vé còn dùng được (hoặc vé mới nếu đã dùng/hết
    /// hạn). Lỗi trả về là thông điệp tiếng Việt sẵn sàng hiển thị.
    pub async fn open(&self, session_id: &str) -> Result<DisplayOpen, String> {
        let _guard = self.lock_ops(session_id).await;
        self.open_locked(session_id).await
    }

    /// Như [`Self::open`] nhưng người gọi phải đang giữ [`Self::lock_ops`]
    /// (dùng cho handler cần giữ khóa qua cả bước start/stop dịch vụ guest).
    pub async fn open_locked(&self, session_id: &str) -> Result<DisplayOpen, String> {
        let Some(session) = self.session(session_id) else {
            return Err("Phiên này không có màn hình máy ảo đang gắn.".to_string());
        };
        // Đang mở: dùng lại relay, chỉ cấp vé mới khi vé cũ đã dùng/hết hạn.
        {
            let mut inner = session.lock();
            let guest_token = inner.guest_token.clone();
            if let Some(ws) = inner.ws.as_mut() {
                let ttl = session.ticket_ttl;
                let now = Instant::now();
                let current = ws
                    .ticket
                    .as_ref()
                    .filter(|ticket| !ticket.used && now <= ticket.expires_at)
                    .map(|ticket| ticket.value.clone());
                let token = match current {
                    Some(token) => token,
                    None => {
                        let token = random_token()
                            .map_err(|error| format!("không sinh được vé màn hình: {error}"))?;
                        ws.ticket = Some(ViewerTicket {
                            value: token.clone(),
                            expires_at: now + ttl,
                            used: false,
                        });
                        token
                    }
                };
                let port = ws.port;
                let guest_token = guest_token
                    .ok_or_else(|| "Phiên màn hình chưa có token xác thực guest.".to_string())?;
                return Ok(DisplayOpen {
                    ws_url: format!("ws://127.0.0.1:{port}/?token={token}"),
                    guest_connected: session.guest_id.load(Ordering::Acquire) != 0,
                    guest_token,
                });
            }
        }
        let guest_token =
            random_token().map_err(|error| format!("không sinh được token màn hình: {error}"))?;
        let viewer_token =
            random_token().map_err(|error| format!("không sinh được vé màn hình: {error}"))?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|error| format!("không mở được cổng WebSocket loopback: {error}"))?;
        let port = listener
            .local_addr()
            .map_err(|error| format!("không đọc được cổng WebSocket loopback: {error}"))?
            .port();
        // Phiên có thể vừa bị gỡ trong lúc bind cổng: không gắn relay mồ côi.
        if !self.same_session(session_id, &session) {
            return Err("Phiên này không còn màn hình máy ảo đang gắn.".to_string());
        }
        {
            let mut inner = session.lock();
            inner.guest_token = Some(guest_token.clone());
        }
        let shutdown = CancellationToken::new();
        let app = Router::new()
            .route("/", any(ws_route))
            .with_state(Arc::clone(&session));
        let serve_shutdown = shutdown.clone().cancelled_owned();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(serve_shutdown)
                .await;
        });
        let accept_cancel = CancellationToken::new();
        let accept_task = tokio::spawn(accept_loop(Arc::clone(&session), accept_cancel.clone()));
        let mut inner = session.lock();
        if let Some(old) = inner.ws.replace(WsServer {
            port,
            ticket: Some(ViewerTicket {
                value: viewer_token.clone(),
                expires_at: Instant::now() + session.ticket_ttl,
                used: false,
            }),
            shutdown,
            task: server_task,
        }) {
            old.shutdown.cancel();
            old.task.abort();
        }
        if let Some(old_cancel) = inner.accept_cancel.replace(accept_cancel) {
            old_cancel.cancel();
        }
        if let Some(old_task) = inner.accept_task.replace(accept_task) {
            old_task.abort();
        }
        Ok(DisplayOpen {
            ws_url: format!("ws://127.0.0.1:{port}/?token={viewer_token}"),
            guest_connected: session.guest_id.load(Ordering::Acquire) != 0,
            guest_token,
        })
    }

    /// Xin vé WebSocket mới cho relay đang mở (vé cũ bị thay thế).
    pub async fn ticket(&self, session_id: &str) -> Result<String, String> {
        let _guard = self.lock_ops(session_id).await;
        let Some(session) = self.session(session_id) else {
            return Err("Phiên này không có màn hình máy ảo đang gắn.".to_string());
        };
        let mut inner = session.lock();
        let Some(ws) = inner.ws.as_mut() else {
            return Err("Màn hình máy ảo chưa mở.".to_string());
        };
        let ttl = session.ticket_ttl;
        let token =
            random_token().map_err(|error| format!("không sinh được vé màn hình: {error}"))?;
        ws.ticket = Some(ViewerTicket {
            value: token.clone(),
            expires_at: Instant::now() + ttl,
            used: false,
        });
        let port = ws.port;
        Ok(format!("ws://127.0.0.1:{port}/?token={token}"))
    }

    /// Đóng relay/WS và kết nối viewer/guest hiện tại nhưng vẫn giữ listener
    /// nhận reverse VNC của phiên để cổng không bị chiếm.
    pub async fn close(&self, session_id: &str) {
        let _guard = self.lock_ops(session_id).await;
        self.close_locked(session_id).await;
    }

    pub async fn close_locked(&self, session_id: &str) {
        if let Some(session) = self.session(session_id) {
            session.shutdown();
        }
    }

    /// Bên đang giữ quyền điều khiển màn hình của phiên (mặc định agent).
    #[must_use]
    pub fn lease(&self, session_id: &str) -> DisplayLeaseHolder {
        self.session(session_id)
            .map(|session| session.lease())
            .unwrap_or_default()
    }

    /// Đổi bên giữ quyền điều khiển (tuần tự hóa với mở/đóng/đổi vé).
    pub async fn set_lease(
        &self,
        session_id: &str,
        holder: DisplayLeaseHolder,
    ) -> Result<DisplayLeaseHolder, String> {
        let _guard = self.lock_ops(session_id).await;
        self.set_lease_locked(session_id, holder)
    }

    pub fn set_lease_locked(
        &self,
        session_id: &str,
        holder: DisplayLeaseHolder,
    ) -> Result<DisplayLeaseHolder, String> {
        let Some(session) = self.session(session_id) else {
            return Err("Phiên này không có màn hình máy ảo đang gắn.".to_string());
        };
        {
            let mut inner = session.lock();
            // Màn hình đã đóng: chỉ trả quyền về agent (idempotent để UI
            // trả quyền không lỗi); giành quyền khi chưa mở là lỗi.
            if inner.ws.is_none() && holder != DisplayLeaseHolder::Agent {
                return Err("Màn hình máy ảo chưa mở.".to_string());
            }
            inner.lease = holder;
        }
        Ok(holder)
    }

    /// Trả quyền điều khiển về agent (đóng màn hình, VM dừng/xóa).
    pub fn reset_lease(&self, session_id: &str) {
        if let Some(session) = self.session(session_id) {
            session.set_lease(DisplayLeaseHolder::Agent);
        }
    }

    #[must_use]
    pub fn status(&self, session_id: &str) -> DisplayStatus {
        let Some(session) = self.session(session_id) else {
            return DisplayStatus::default();
        };
        DisplayStatus {
            guest_connected: session.guest_id.load(Ordering::Acquire) != 0,
            viewer_connected: session.viewer_id.load(Ordering::Acquire) != 0,
        }
    }

    /// Định tuyến một kết nối reverse VNC từ tunnel của máy ảo dùng chung tới
    /// listener của đúng phiên theo token preface (`WAVNC1 <token>\n`).
    /// Token không khớp hoặc quá hạn thì đóng kết nối; listener của phiên vẫn
    /// xác thực lại preface lần nữa.
    pub async fn route_inlet_stream(&self, mut stream: TcpStream, cancel: &CancellationToken) {
        let mut line = Vec::new();
        let read = async {
            loop {
                if line.len() >= GUEST_PREFACE_MAX_BYTES {
                    return false;
                }
                let mut byte = [0u8; 1];
                match stream.read(&mut byte).await {
                    Ok(0) | Err(_) => return false,
                    Ok(_) => {}
                }
                line.push(byte[0]);
                if byte[0] == b'\n' {
                    return true;
                }
            }
        };
        let read_ok = tokio::select! {
            () = cancel.cancelled() => false,
            result = tokio::time::timeout(self.guest_preface_timeout.unwrap_or(DISPLAY_GUEST_PREFACE_TIMEOUT), read) => {
                matches!(result, Ok(true))
            }
        };
        if !read_ok {
            return;
        }
        let trimmed = line.strip_suffix(b"\n").unwrap_or(&line);
        let trimmed = trimmed.strip_suffix(b"\r").unwrap_or(trimmed);
        let Ok(text) = std::str::from_utf8(trimmed) else {
            return;
        };
        let Some(token) = text.strip_prefix(GUEST_PREFACE_PREFIX) else {
            return;
        };
        let session = {
            let sessions: Vec<Arc<DisplaySession>> =
                self.lock_sessions().values().cloned().collect();
            sessions.into_iter().find(|session| {
                session
                    .expected_guest_token()
                    .is_some_and(|expected| token_matches(&expected, token))
            })
        };
        let Some(session) = session else {
            return;
        };
        let Ok(mut target) = TcpStream::connect((Ipv4Addr::LOCALHOST, session.screen_port)).await
        else {
            return;
        };
        let _ = target.set_nodelay(true);
        if target.write_all(&line).await.is_err() {
            return;
        }
        let _ = tokio::io::copy_bidirectional(&mut stream, &mut target).await;
    }

    pub(super) fn same_session(&self, session_id: &str, session: &Arc<DisplaySession>) -> bool {
        self.session(session_id)
            .is_some_and(|current| Arc::ptr_eq(&current, session))
    }
}

#[derive(Default)]
pub(super) struct DisplayInner {
    pub(super) ws: Option<WsServer>,
    pub(super) accept_cancel: Option<CancellationToken>,
    pub(super) accept_task: Option<tokio::task::JoinHandle<()>>,
    pub(super) pending_guest: Option<GuestConn>,
    pub(super) viewer: Option<ViewerSlot>,
    pub(super) guest_token: Option<String>,
    pub(super) lease: DisplayLeaseHolder,
}

pub(super) struct WsServer {
    pub(super) port: u16,
    pub(super) ticket: Option<ViewerTicket>,
    pub(super) shutdown: CancellationToken,
    pub(super) task: tokio::task::JoinHandle<()>,
}

pub(super) struct ViewerTicket {
    pub(super) value: String,
    pub(super) expires_at: Instant,
    pub(super) used: bool,
}

pub(super) struct ViewerSlot {
    pub(super) id: u64,
    pub(super) cancel: CancellationToken,
    pub(super) guest_tx: Option<oneshot::Sender<GuestConn>>,
}
