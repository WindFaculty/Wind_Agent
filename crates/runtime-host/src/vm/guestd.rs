//! Phía host của giao thức `windagent-guestd` (G6 agent-vm): mỗi phiên VM có
//! một listener TCP loopback; daemon trong guest nối NGƯỢC về cổng đó và xác
//! thực bằng token phiên. Hub ghép kênh request/response theo `id`, định tuyến
//! event output/exit cho từng `ExecHandle`, và tự `Attach` lại các exec còn mở
//! khi daemon nối lại cùng `boot_id`.
//!
//! Giai đoạn P2 chỉ cung cấp API + test; chưa nối vào `VmService`/`run_command`.
//!
//! Thiết kế backpressure: kênh ra của `ExecHandle` có giới hạn 256 khúc; hub
//! đẩy event vào một hàng đợi nội bộ không chặn (theo thứ tự) rồi một task
//! chuyển tiếp riêng chuyển sang kênh giới hạn (`send().await`). Nhờ vậy một
//! handle chậm không chặn vòng đọc của kết nối và các exec khác; khi handle bị
//! drop, kênh nhận đóng và task chuyển tiếp tự thoát.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use windagent_guestd_proto::{
    Capability, ErrorCode, Event, ExecState, ExitInfo, Frame, FrameDecoder, HELLO_TIMEOUT_MS,
    Hello, HelloAck, OUTPUT_CHUNK_BYTES, Op, OpError, OpResult, PROTO_VERSION, Reply, Signal,
    Stream, SyncCopyRequest, SyncCopyResult, encode_frame,
};

use crate::vm::display::{random_token, token_matches};

/// Hạn mặc định cho một request và cho việc chờ kết nối.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Số khúc event tối đa xếp hàng trong kênh ra của mỗi `ExecHandle`.
const EVENT_QUEUE_CHUNKS: usize = 256;
/// Số khung request tối đa chờ ghi ra socket.
const WRITE_QUEUE_FRAMES: usize = 64;
const READ_BUFFER_BYTES: usize = 64 * 1024;
const HANDSHAKE_READ_BUFFER: usize = 8 * 1024;
const ACCEPT_RETRY_DELAY: Duration = Duration::from_millis(50);
/// Tổng byte output đang chờ trong hàng đợi của một handle trước khi bị coi
/// là tràn và bỏ bớt output (Exit vẫn phải tới được).
const MAX_HANDLE_PENDING_BYTES: u64 = 8 * 1024 * 1024;
/// Số khúc output tối đa đang chờ của một handle (chặn guest gửi hàng triệu
/// khúc 1 byte dù tổng byte chưa vượt giới hạn).
const MAX_HANDLE_PENDING_EVENTS: u64 = 4096;
/// Tổng byte event đệm cho exec chưa có handle (giữa `Spawned` và lúc host
/// đăng ký handle); vượt thì bỏ output và đánh dấu bị cắt.
const MAX_BUFFERED_EVENT_BYTES: usize = 8 * 1024 * 1024;
/// Số event tối đa đệm cho một exec chưa có handle (chặn Output rỗng/Exit lặp).
const MAX_BUFFERED_EVENT_COUNT: usize = 1024;
/// Nhãn exec của terminal PTY do host mở; không terminal nào sống qua restart.
const TERMINAL_TAG: &str = "terminal";

fn truncated_marker(dropped_bytes: u64) -> Vec<u8> {
    format!("[... output bị cắt do vượt giới hạn hàng đợi host: bỏ {dropped_bytes} byte ...]\n")
        .into_bytes()
}

const REASON_HELLO_TIMEOUT: &str = "Hết hạn chờ khung Hello.";
const REASON_FIRST_NOT_HELLO: &str = "Khung đầu tiên phải là Hello.";
const REASON_BAD_VERSION: &str = "Sai phiên bản giao thức guestd.";
const REASON_BAD_TOKEN: &str = "Token phiên không hợp lệ.";
const REASON_BAD_SESSION: &str = "Sai phiên máy ảo.";
const REASON_GUEST_REBOOT: &str = "Máy ảo đã khởi động lại nên tiến trình cũ không còn tồn tại.";
const REASON_ATTACH_NOT_FOUND: &str = "Tiến trình không còn trong sổ của guest sau khi nối lại.";
const REASON_SESSION_GONE: &str = "Phiên máy ảo đã được gỡ khỏi host.";

/// Kết quả cấp phát listener phiên cho guestd.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestdBinding {
    pub port: u16,
    pub token: String,
}

/// Trạng thái kết nối guestd của một phiên.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GuestdStatus {
    pub connected: bool,
    pub boot_id: Option<String>,
    pub guestd_version: Option<String>,
    pub reconnects: u32,
    pub capabilities: Vec<Capability>,
    pub last_error: Option<String>,
}

/// Lỗi của các thao tác qua `GuestdHub`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuestdError {
    /// Phiên chưa được `bind_session`.
    NotBound,
    /// Chưa có daemon nối tới trong hạn chờ.
    NotConnected,
    /// Hết hạn chờ phản hồi.
    Timeout,
    /// Kết nối hiện tại bị đóng khi request đang chờ.
    Disconnected,
    /// Guest trả `OpError`.
    Rejected(OpError),
    /// Vi phạm giao thức / khung hỏng.
    Protocol(String),
    /// Lỗi vào/ra khác.
    Io(String),
}

impl std::fmt::Display for GuestdError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GuestdError::NotBound => write!(f, "Phiên chưa có listener guestd."),
            GuestdError::NotConnected => write!(f, "Guestd chưa kết nối tới phiên."),
            GuestdError::Timeout => write!(f, "Hết hạn chờ phản hồi từ guestd."),
            GuestdError::Disconnected => write!(f, "Guestd đã ngắt kết nối."),
            GuestdError::Rejected(error) => write!(f, "Guestd từ chối: {}", error.message),
            GuestdError::Protocol(message) => write!(f, "Lỗi giao thức guestd: {message}"),
            GuestdError::Io(message) => write!(f, "Lỗi vào/ra guestd: {message}"),
        }
    }
}

impl std::error::Error for GuestdError {}

/// Event mà hub đẩy tới `ExecHandle`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecEvent {
    Output {
        stream: Stream,
        offset: u64,
        data: Vec<u8>,
    },
    Exit(ExitInfo),
    Lost {
        reason: String,
    },
}

/// Handle theo dõi một exec trong guest.
pub struct ExecHandle {
    pub exec_id: String,
    pub pid: u32,
    pub existing: bool,
    events: mpsc::Receiver<ExecEvent>,
    pending_bytes: Arc<AtomicU64>,
    pending_events: Arc<AtomicU64>,
    _guard: HandleGuard,
}

impl ExecHandle {
    pub async fn next_event(&mut self) -> Option<ExecEvent> {
        let event = self.events.recv().await?;
        if let ExecEvent::Output { data, .. } = &event {
            release_pending_bytes(&self.pending_bytes, data.len() as u64);
            release_pending_bytes(&self.pending_events, 1);
        }
        Some(event)
    }
}

fn release_pending_bytes(counter: &AtomicU64, bytes: u64) {
    let _ = counter.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
        Some(value.saturating_sub(bytes))
    });
}

impl Drop for HandleGuard {
    fn drop(&mut self) {
        self.session.forget_handle(&self.exec_id, self.entry_id);
    }
}

struct HandleGuard {
    session: Arc<Session>,
    exec_id: String,
    entry_id: u64,
}

/// Hub quản lý listener/kết nối guestd theo từng phiên VM. Clone rẻ (Arc),
/// dùng chung được giữa các task (`Send + Sync`).
#[derive(Clone)]
pub struct GuestdHub {
    inner: Arc<HubInner>,
}

struct HubInner {
    sessions: StdMutex<HashMap<String, Arc<Session>>>,
    request_timeout: Duration,
    hello_timeout: Duration,
}

impl Default for GuestdHub {
    fn default() -> Self {
        Self::new()
    }
}

impl GuestdHub {
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(HubInner {
                sessions: StdMutex::new(HashMap::new()),
                request_timeout: REQUEST_TIMEOUT,
                hello_timeout: Duration::from_millis(HELLO_TIMEOUT_MS),
            }),
        }
    }

    #[cfg(test)]
    fn with_timeouts(request_timeout: Duration, hello_timeout: Duration) -> Self {
        Self {
            inner: Arc::new(HubInner {
                sessions: StdMutex::new(HashMap::new()),
                request_timeout,
                hello_timeout,
            }),
        }
    }

    fn lock_sessions(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<Session>>> {
        self.inner
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn session_opt(&self, session_id: &str) -> Option<Arc<Session>> {
        self.lock_sessions().get(session_id).cloned()
    }

    fn session(&self, session_id: &str) -> Result<Arc<Session>, GuestdError> {
        self.session_opt(session_id).ok_or(GuestdError::NotBound)
    }

    /// Binding hiện có của phiên (nếu đã bind), không tạo listener mới.
    #[must_use]
    pub fn binding(&self, session_id: &str) -> Option<GuestdBinding> {
        self.session_opt(session_id).map(|session| GuestdBinding {
            port: session.port,
            token: session.token.clone(),
        })
    }

    /// Cấp listener loopback cho phiên. Gọi lại khi phiên đã có thì giữ nguyên
    /// cổng và token cũ.
    pub async fn bind_session(&self, session_id: &str) -> std::io::Result<GuestdBinding> {
        self.bind_session_at(session_id, None).await
    }

    /// Như [`Self::bind_session`] nhưng có thể buộc dùng đúng `preferred_port`
    /// (gắn lại VM đang chạy sau khi host khởi động lại phải trùng cổng mà
    /// chính sách mạng đã mở). Cổng bận → lỗi; phiên đã có listener thì giữ
    /// nguyên cổng/token cũ.
    pub async fn bind_session_at(
        &self,
        session_id: &str,
        preferred_port: Option<u16>,
    ) -> std::io::Result<GuestdBinding> {
        self.bind_session_inner(session_id, preferred_port, None)
            .await
    }

    /// Bind phiên với đúng cổng và token cho trước (token phiên đã lưu qua
    /// host khởi động lại để daemon cũ nối lại được). Token phải là 64 ký tự
    /// hex; cổng khác 0. Phiên đã bind thì giữ nguyên cổng/token hiện có.
    pub async fn bind_session_with(
        &self,
        session_id: &str,
        port: u16,
        token: String,
    ) -> std::io::Result<GuestdBinding> {
        if port == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "cổng guestd không hợp lệ",
            ));
        }
        if !valid_session_token(&token) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "token guestd không hợp lệ",
            ));
        }
        self.bind_session_inner(session_id, Some(port), Some(token))
            .await
    }

    async fn bind_session_inner(
        &self,
        session_id: &str,
        preferred_port: Option<u16>,
        fixed_token: Option<String>,
    ) -> std::io::Result<GuestdBinding> {
        if let Some(existing) = self.session_opt(session_id) {
            return Ok(GuestdBinding {
                port: existing.port,
                token: existing.token.clone(),
            });
        }
        let token = match fixed_token {
            Some(token) => token,
            None => random_token().map_err(|error| std::io::Error::other(error.to_string()))?,
        };
        let listener = match preferred_port {
            Some(port) => TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?,
            None => TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?,
        };
        let port = listener.local_addr()?.port();
        let cancel = CancellationToken::new();
        let (gen_tx, _gen_rx) = watch::channel(0u64);
        let session = Arc::new(Session {
            session_id: session_id.to_string(),
            token: token.clone(),
            port,
            cancel: cancel.clone(),
            next_req_id: AtomicU64::new(0),
            conn_gen: gen_tx,
            state: StdMutex::new(SessionState::default()),
            accept_task: StdMutex::new(None),
            request_timeout: self.inner.request_timeout,
            hello_timeout: self.inner.hello_timeout,
        });
        {
            let mut sessions = self.lock_sessions();
            if let Some(existing) = sessions.get(session_id) {
                return Ok(GuestdBinding {
                    port: existing.port,
                    token: existing.token.clone(),
                });
            }
            sessions.insert(session_id.to_string(), Arc::clone(&session));
        }
        let task = tokio::spawn(accept_loop(Arc::clone(&session), listener, cancel));
        *session
            .accept_task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(task);
        Ok(GuestdBinding { port, token })
    }

    /// Gỡ phiên: đóng listener, kết nối và báo `Lost` cho mọi handle còn mở.
    pub async fn unregister_session(&self, session_id: &str) {
        let removed = self.lock_sessions().remove(session_id);
        if let Some(session) = removed {
            session.shutdown().await;
        }
    }

    /// Gỡ toàn bộ phiên đang bind trên hub (dùng khi host tắt để nhả cổng TCP
    /// mà không dừng tiến trình máy ảo).
    pub async fn unregister_all(&self) {
        let sessions: Vec<Arc<Session>> = self
            .lock_sessions()
            .drain()
            .map(|(_, session)| session)
            .collect();
        for session in sessions {
            session.shutdown().await;
        }
    }

    /// Hủy đồng bộ toàn bộ listener/kết nối đang mở (dùng trong `Drop` để
    /// tránh rò rỉ cổng TCP khi service bị drop trực tiếp trong test).
    pub fn cancel_all_sync(&self) {
        let sessions: Vec<Arc<Session>> = self
            .lock_sessions()
            .drain()
            .map(|(_, session)| session)
            .collect();
        for session in sessions {
            session.cancel.cancel();
            if let Some(task) = session
                .accept_task
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
            {
                task.abort();
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn has_handle(&self, session_id: &str, exec_id: &str) -> bool {
        self.session_opt(session_id)
            .is_some_and(|session| session.has_handle(exec_id))
    }

    #[must_use]
    pub fn status(&self, session_id: &str) -> GuestdStatus {
        let Some(session) = self.session_opt(session_id) else {
            return GuestdStatus::default();
        };
        let state = session.lock_state();
        let info = state.info.as_ref();
        GuestdStatus {
            connected: state.active.is_some(),
            boot_id: info.map(|info| info.boot_id.clone()),
            guestd_version: info.map(|info| info.guestd_version.clone()),
            reconnects: info.map_or(0, |info| info.reconnects),
            capabilities: info
                .map(|info| info.capabilities.clone())
                .unwrap_or_default(),
            last_error: state.last_error.clone(),
        }
    }

    /// Chờ tới khi có daemon hợp lệ kết nối tới phiên.
    pub async fn wait_connected(
        &self,
        session_id: &str,
        timeout: Duration,
    ) -> Result<(), GuestdError> {
        let session = self.session(session_id)?;
        let deadline = Instant::now() + timeout;
        loop {
            if session.cancel.is_cancelled() {
                return Err(GuestdError::NotBound);
            }
            let mut rx = session.conn_gen.subscribe();
            if session.has_active_connection() {
                return Ok(());
            }
            let remaining = match deadline.checked_duration_since(Instant::now()) {
                Some(remaining) if !remaining.is_zero() => remaining,
                _ => return Err(GuestdError::Timeout),
            };
            tokio::select! {
                () = session.cancel.cancelled() => return Err(GuestdError::NotBound),
                result = tokio::time::timeout(remaining, rx.changed()) => match result {
                    Ok(Ok(())) => continue,
                    Ok(Err(_)) | Err(_) => return Err(GuestdError::Timeout),
                },
            }
        }
    }

    pub async fn spawn(
        &self,
        session_id: &str,
        req: windagent_guestd_proto::SpawnRequest,
    ) -> Result<ExecHandle, GuestdError> {
        let session = self.session(session_id)?;
        let deadline = Instant::now() + self.inner.request_timeout;
        let conn = wait_for_connection(&session, deadline).await?;
        let timeout = self.inner.request_timeout;
        let reply = send_on_conn(
            &session,
            &conn,
            Op::Spawn(req),
            Vec::new(),
            timeout,
            PendingKind::Spawn,
        )
        .await?;
        let Reply::Spawned {
            exec_id,
            pid,
            existing,
        } = reply
        else {
            return Err(unexpected_reply("spawn", &reply));
        };
        // Host luôn sinh request_id mới (uuid) cho mỗi lần spawn: guest trả
        // `existing: true` nghĩa là nó đang dùng lại request_id cũ hoặc
        // ledger lệch → coi là lỗi giao thức, không tạo handle.
        if existing {
            return Err(GuestdError::Protocol(format!(
                "guest báo exec '{exec_id}' đã tồn tại cho spawn mới"
            )));
        }
        let (handle, entry_id) = match create_handle(&session, exec_id.clone(), pid, existing) {
            Ok(created) => created,
            Err(error) => {
                let mut state = session.lock_state();
                state.pending_handle_ids.remove(&exec_id);
                state.buffered_events.remove(&exec_id);
                return Err(error);
            }
        };
        claim_buffered_events(&session, &exec_id, entry_id);
        Ok(handle)
    }

    pub async fn write_stdin(
        &self,
        session_id: &str,
        exec_id: &str,
        data: &[u8],
        close: bool,
    ) -> Result<(), GuestdError> {
        let reply = self
            .call(
                session_id,
                Op::WriteStdin {
                    exec_id: exec_id.to_string(),
                    close,
                },
                data.to_vec(),
            )
            .await?;
        expect_done(reply)
    }

    pub async fn signal(
        &self,
        session_id: &str,
        exec_id: &str,
        signal: Signal,
    ) -> Result<(), GuestdError> {
        let reply = self
            .call(
                session_id,
                Op::Signal {
                    exec_id: exec_id.to_string(),
                    signal,
                },
                Vec::new(),
            )
            .await?;
        expect_done(reply)
    }

    pub async fn resize(
        &self,
        session_id: &str,
        exec_id: &str,
        rows: u16,
        cols: u16,
    ) -> Result<(), GuestdError> {
        let reply = self
            .call(
                session_id,
                Op::Resize {
                    exec_id: exec_id.to_string(),
                    rows,
                    cols,
                },
                Vec::new(),
            )
            .await?;
        expect_done(reply)
    }

    /// Gắn lại một exec đã tồn tại trong guest theo `exec_id`.
    pub async fn attach(&self, session_id: &str, exec_id: &str) -> Result<ExecHandle, GuestdError> {
        self.attach_from(session_id, exec_id, 0, 0).await
    }

    /// Gắn exec theo `exec_id` từ offset tuyệt đối chỉ định của mỗi luồng
    /// (phát lại phần còn trong ring rồi stream tiếp).
    pub async fn attach_from(
        &self,
        session_id: &str,
        exec_id: &str,
        stdout_offset: u64,
        stderr_offset: u64,
    ) -> Result<ExecHandle, GuestdError> {
        let session = self.session(session_id)?;
        if session.has_handle(exec_id) {
            return Err(GuestdError::Protocol(
                "exec đã được theo dõi trên hub".to_string(),
            ));
        }
        let deadline = Instant::now() + self.inner.request_timeout;
        let conn = wait_for_connection(&session, deadline).await?;
        let (handle, entry_id) = create_handle(&session, exec_id.to_string(), 0, true)?;
        let timeout = self.inner.request_timeout;
        let result = send_on_conn(
            &session,
            &conn,
            Op::Attach {
                exec_id: exec_id.to_string(),
                stdout_offset,
                stderr_offset,
            },
            Vec::new(),
            timeout,
            PendingKind::Attach {
                exec_id: exec_id.to_string(),
                entry_id,
            },
        )
        .await;
        match result {
            Ok(Reply::Attached { .. }) => Ok(handle),
            Ok(other) => {
                session.forget_handle(exec_id, entry_id);
                Err(unexpected_reply("attach", &other))
            }
            Err(error) => {
                session.forget_handle(exec_id, entry_id);
                Err(error)
            }
        }
    }

    pub async fn list_execs(
        &self,
        session_id: &str,
    ) -> Result<Vec<windagent_guestd_proto::ExecRecord>, GuestdError> {
        match self.call(session_id, Op::ListExecs, Vec::new()).await? {
            Reply::Execs { execs } => Ok(execs),
            other => Err(unexpected_reply("list_execs", &other)),
        }
    }

    pub async fn forget(&self, session_id: &str, exec_id: &str) -> Result<(), GuestdError> {
        let reply = self
            .call(
                session_id,
                Op::Forget {
                    exec_id: exec_id.to_string(),
                },
                Vec::new(),
            )
            .await?;
        expect_done(reply)
    }

    pub async fn watch_start(
        &self,
        session_id: &str,
        root: &str,
        exclude_dirs: &[String],
    ) -> Result<String, GuestdError> {
        let reply = self
            .call(
                session_id,
                Op::WatchStart {
                    root: root.to_string(),
                    exclude_dirs: exclude_dirs.to_vec(),
                },
                Vec::new(),
            )
            .await?;
        match reply {
            Reply::Watching { watch_id } => Ok(watch_id),
            other => Err(unexpected_reply("watch_start", &other)),
        }
    }

    pub async fn drain_changes(
        &self,
        session_id: &str,
        watch_id: &str,
    ) -> Result<(Vec<String>, bool), GuestdError> {
        let reply = self
            .call(
                session_id,
                Op::DrainChanges {
                    watch_id: watch_id.to_string(),
                },
                Vec::new(),
            )
            .await?;
        match reply {
            Reply::Changes { paths, overflow } => Ok((paths, overflow)),
            other => Err(unexpected_reply("drain_changes", &other)),
        }
    }

    pub async fn watch_stop(&self, session_id: &str, watch_id: &str) -> Result<(), GuestdError> {
        let reply = self
            .call(
                session_id,
                Op::WatchStop {
                    watch_id: watch_id.to_string(),
                },
                Vec::new(),
            )
            .await?;
        expect_done(reply)
    }

    pub async fn sync_copy(
        &self,
        session_id: &str,
        req: SyncCopyRequest,
    ) -> Result<SyncCopyResult, GuestdError> {
        match self.call(session_id, Op::SyncCopy(req), Vec::new()).await? {
            Reply::Synced(result) => Ok(result),
            other => Err(unexpected_reply("sync_copy", &other)),
        }
    }

    pub async fn health(
        &self,
        session_id: &str,
    ) -> Result<windagent_guestd_proto::HealthInfo, GuestdError> {
        match self.call(session_id, Op::Health, Vec::new()).await? {
            Reply::Health(info) => Ok(info),
            other => Err(unexpected_reply("health", &other)),
        }
    }

    async fn call(&self, session_id: &str, op: Op, payload: Vec<u8>) -> Result<Reply, GuestdError> {
        let session = self.session(session_id)?;
        let deadline = Instant::now() + self.inner.request_timeout;
        let conn = wait_for_connection(&session, deadline).await?;
        let timeout = self.inner.request_timeout;
        send_on_conn(&session, &conn, op, payload, timeout, PendingKind::Normal).await
    }
}

/// Token phiên guestd: 64 ký tự hex (khớp [`random_token`]).
fn valid_session_token(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn unexpected_reply(op: &str, reply: &Reply) -> GuestdError {
    GuestdError::Protocol(format!(
        "kết quả trả lời không mong đợi cho {op}: {reply:?}"
    ))
}

fn expect_done(reply: Reply) -> Result<(), GuestdError> {
    match reply {
        Reply::Done => Ok(()),
        other => Err(unexpected_reply("lệnh đơn giản", &other)),
    }
}

// ---------------------------------------------------------------- phiên

#[derive(Default)]
struct SessionState {
    active: Option<Arc<Conn>>,
    info: Option<ConnInfo>,
    last_error: Option<String>,
    handles: HashMap<String, HandleEntry>,
    next_conn_id: u64,
    next_handle_id: u64,
    /// `exec_id` có Response `Spawned` đã tới nhưng người gọi chưa kịp đăng
    /// ký handle; event tới sớm được giữ lại ở đây (có giới hạn byte).
    pending_handle_ids: HashSet<String>,
    buffered_events: HashMap<String, BufferedEvents>,
    /// Đã phát hiện reconnect sau host restart nhưng chưa dọn xong terminal
    /// mồ côi; nối lại tiếp theo sẽ thử lại.
    pending_terminal_cleanup: bool,
}

#[derive(Default)]
struct BufferedEvents {
    events: Vec<(Event, Vec<u8>)>,
    bytes: usize,
    overflowed: bool,
    dropped_bytes: u64,
    saw_exit: bool,
}

struct ConnInfo {
    boot_id: String,
    guestd_version: String,
    reconnects: u32,
    capabilities: Vec<Capability>,
}

struct Session {
    session_id: String,
    token: String,
    port: u16,
    cancel: CancellationToken,
    next_req_id: AtomicU64,
    conn_gen: watch::Sender<u64>,
    state: StdMutex<SessionState>,
    accept_task: StdMutex<Option<tokio::task::JoinHandle<()>>>,
    request_timeout: Duration,
    hello_timeout: Duration,
}

impl Session {
    fn lock_state(&self) -> std::sync::MutexGuard<'_, SessionState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn bump_gen(&self) {
        self.conn_gen
            .send_modify(|value| *value = value.wrapping_add(1));
    }

    fn has_active_connection(&self) -> bool {
        self.lock_state().active.is_some()
    }

    fn active_conn(&self) -> Option<Arc<Conn>> {
        self.lock_state().active.clone()
    }

    fn has_handle(&self, exec_id: &str) -> bool {
        self.lock_state().handles.contains_key(exec_id)
    }

    fn set_last_error(&self, message: String) {
        self.lock_state().last_error = Some(message);
    }

    fn forget_handle(&self, exec_id: &str, entry_id: u64) {
        let mut state = self.lock_state();
        if state
            .handles
            .get(exec_id)
            .is_some_and(|entry| entry.id == entry_id)
        {
            state.handles.remove(exec_id);
        }
    }

    async fn shutdown(self: &Arc<Self>) {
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

struct HandleEntry {
    id: u64,
    tx: mpsc::UnboundedSender<ExecEvent>,
    stdout_next: u64,
    stderr_next: u64,
    exited: bool,
    /// Tổng byte output đã đẩy vào hàng đợi của handle nhưng người đọc chưa
    /// lấy ra (gồm cả event còn trong kênh nội bộ và kênh người dùng).
    pending_bytes: Arc<AtomicU64>,
    pending_events: Arc<AtomicU64>,
    /// Đã từng bỏ output vì vượt giới hạn hàng đợi; lần đầu gửi marker báo cắt.
    overflowed: bool,
    dropped_bytes: u64,
}

struct ReattachItem {
    exec_id: String,
    entry_id: u64,
    stdout_offset: u64,
    stderr_offset: u64,
}

// ---------------------------------------------------------------- kết nối

struct Conn {
    id: u64,
    write_tx: mpsc::Sender<Vec<u8>>,
    pending: StdMutex<HashMap<u64, PendingReq>>,
    cancel: CancellationToken,
}

struct PendingReq {
    tx: oneshot::Sender<Result<Reply, GuestdError>>,
    kind: PendingKind,
}

#[derive(Clone, PartialEq, Eq)]
enum PendingKind {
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
    fn pending_lock(&self) -> std::sync::MutexGuard<'_, HashMap<u64, PendingReq>> {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn fail_pending(&self, error: GuestdError) {
        let mut pending = self.pending_lock();
        for (_, req) in pending.drain() {
            let _ = req.tx.send(Err(error.clone()));
        }
    }
}

async fn accept_loop(session: Arc<Session>, listener: TcpListener, cancel: CancellationToken) {
    loop {
        let accepted = tokio::select! {
            () = cancel.cancelled() => break,
            result = listener.accept() => result,
        };
        let (stream, peer) = match accepted {
            Ok(pair) => pair,
            Err(_) => {
                tokio::time::sleep(ACCEPT_RETRY_DELAY).await;
                continue;
            }
        };
        if peer.ip() != IpAddr::V4(Ipv4Addr::LOCALHOST) {
            continue;
        }
        let _ = stream.set_nodelay(true);
        let task_session = Arc::clone(&session);
        tokio::spawn(async move {
            run_guest_connection(task_session, stream).await;
        });
    }
}

async fn run_guest_connection(session: Arc<Session>, stream: TcpStream) {
    let Some((stream, decoder, hello)) = handshake(&session, stream).await else {
        return;
    };
    let (read_half, write_half) = stream.into_split();
    let (write_tx, write_rx) = mpsc::channel::<Vec<u8>>(WRITE_QUEUE_FRAMES);
    let conn_id = {
        let mut state = session.lock_state();
        state.next_conn_id = state.next_conn_id.wrapping_add(1);
        state.next_conn_id
    };
    let conn = Arc::new(Conn {
        id: conn_id,
        write_tx,
        pending: StdMutex::new(HashMap::new()),
        cancel: session.cancel.child_token(),
    });
    tokio::spawn(run_writer(
        Arc::clone(&session),
        Arc::clone(&conn),
        write_half,
        write_rx,
    ));
    let outcome = install_connection(&session, &conn, &hello);
    if let Some(old) = outcome.old_conn {
        old.cancel.cancel();
        old.fail_pending(GuestdError::Disconnected);
    }
    for entry in outcome.lost_entries {
        if !entry.exited {
            let _ = entry.tx.send(ExecEvent::Lost {
                reason: REASON_GUEST_REBOOT.to_string(),
            });
        }
    }
    for item in outcome.reattach {
        spawn_reattach(&session, &conn, item);
    }
    if outcome.cleanup_orphan_terminals {
        spawn_orphan_terminal_cleanup(Arc::clone(&session), Arc::clone(&conn));
    }
    run_connection_reader(session, conn, read_half, decoder).await;
}

async fn handshake(
    session: &Session,
    mut stream: TcpStream,
) -> Option<(TcpStream, FrameDecoder, Hello)> {
    let deadline = Instant::now() + session.hello_timeout;
    let mut decoder = FrameDecoder::new();
    let mut buf = vec![0u8; HANDSHAKE_READ_BUFFER];
    let first = loop {
        match decoder.next_frame() {
            Ok(Some((frame, _payload))) => break frame,
            Ok(None) => {}
            Err(_) => return None,
        }
        let remaining = match deadline.checked_duration_since(Instant::now()) {
            Some(remaining) if !remaining.is_zero() => remaining,
            _ => {
                if !session.cancel.is_cancelled() {
                    session.set_last_error(REASON_HELLO_TIMEOUT.to_string());
                    let _ = send_hello_ack(&mut stream, false, Some(REASON_HELLO_TIMEOUT)).await;
                }
                return None;
            }
        };
        let read = tokio::select! {
            () = session.cancel.cancelled() => return None,
            result = tokio::time::timeout(remaining, stream.read(&mut buf)) => result,
        };
        match read {
            Err(_) => {
                if !session.cancel.is_cancelled() {
                    session.set_last_error(REASON_HELLO_TIMEOUT.to_string());
                    let _ = send_hello_ack(&mut stream, false, Some(REASON_HELLO_TIMEOUT)).await;
                }
                return None;
            }
            Ok(Err(_)) => return None,
            Ok(Ok(0)) => return None,
            Ok(Ok(n)) => decoder.push(&buf[..n]),
        }
    };
    let Frame::Hello(hello) = first else {
        session.set_last_error(REASON_FIRST_NOT_HELLO.to_string());
        let _ = send_hello_ack(&mut stream, false, Some(REASON_FIRST_NOT_HELLO)).await;
        return None;
    };
    if hello.proto_version != PROTO_VERSION {
        session.set_last_error(REASON_BAD_VERSION.to_string());
        let _ = send_hello_ack(&mut stream, false, Some(REASON_BAD_VERSION)).await;
        return None;
    }
    if !token_matches(&session.token, &hello.token) {
        session.set_last_error(REASON_BAD_TOKEN.to_string());
        let _ = send_hello_ack(&mut stream, false, Some(REASON_BAD_TOKEN)).await;
        return None;
    }
    if hello.session_id != session.session_id {
        session.set_last_error(REASON_BAD_SESSION.to_string());
        let _ = send_hello_ack(&mut stream, false, Some(REASON_BAD_SESSION)).await;
        return None;
    }
    if send_hello_ack(&mut stream, true, None).await.is_err() {
        return None;
    }
    Some((stream, decoder, hello))
}

async fn send_hello_ack(
    stream: &mut TcpStream,
    accepted: bool,
    reason: Option<&str>,
) -> std::io::Result<()> {
    let frame = Frame::HelloAck(HelloAck {
        accepted,
        reason: reason.map(str::to_string),
    });
    let bytes = encode_frame(&frame, &[])
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error.to_string()))?;
    stream.write_all(&bytes).await?;
    stream.flush().await
}

struct InstallOutcome {
    old_conn: Option<Arc<Conn>>,
    reattach: Vec<ReattachItem>,
    lost_entries: Vec<HandleEntry>,
    cleanup_orphan_terminals: bool,
}

fn install_connection(session: &Session, conn: &Arc<Conn>, hello: &Hello) -> InstallOutcome {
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

fn detach_connection(session: &Session, conn_id: u64, error: Option<String>) {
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

async fn run_writer(
    session: Arc<Session>,
    conn: Arc<Conn>,
    mut write_half: OwnedWriteHalf,
    mut rx: mpsc::Receiver<Vec<u8>>,
) {
    loop {
        let message = tokio::select! {
            () = conn.cancel.cancelled() => break,
            message = rx.recv() => match message {
                Some(message) => message,
                None => break,
            },
        };
        if write_half.write_all(&message).await.is_err() {
            session.set_last_error("lỗi ghi kết nối guestd".to_string());
            conn.cancel.cancel();
            break;
        }
    }
    let _ = write_half.shutdown().await;
}

async fn run_connection_reader(
    session: Arc<Session>,
    conn: Arc<Conn>,
    mut read_half: OwnedReadHalf,
    mut decoder: FrameDecoder,
) {
    let mut buf = vec![0u8; READ_BUFFER_BYTES];
    let mut protocol_error: Option<String> = None;
    'outer: loop {
        let read = tokio::select! {
            () = conn.cancel.cancelled() => break,
            result = read_half.read(&mut buf) => result,
        };
        let n = match read {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) => {
                protocol_error = Some(format!("lỗi đọc kết nối guestd: {error}"));
                break;
            }
        };
        decoder.push(&buf[..n]);
        loop {
            match decoder.next_frame() {
                Ok(Some((frame, payload))) => {
                    if !handle_incoming(&session, &conn, frame, payload) {
                        protocol_error = Some("guest gửi khung không hợp lệ".to_string());
                        conn.cancel.cancel();
                        break 'outer;
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    protocol_error = Some(format!("lỗi giao thức guestd: {error}"));
                    conn.cancel.cancel();
                    break 'outer;
                }
            }
        }
    }
    conn.cancel.cancel();
    conn.fail_pending(GuestdError::Disconnected);
    detach_connection(&session, conn.id, protocol_error);
}

fn handle_incoming(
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

fn handle_response(session: &Session, conn: &Conn, id: u64, result: OpResult) {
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

fn handle_event(session: &Session, conn: &Conn, event: Event, payload: Vec<u8>) {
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
fn deliver_output(entry: &mut HandleEntry, stream: Stream, offset: u64, data: Vec<u8>) {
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

fn send_marker(entry: &mut HandleEntry, stream: Stream, dropped: u64) {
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

fn lose_handle(session: &Session, exec_id: &str, entry_id: u64, reason: String) {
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

fn spawn_reattach(session: &Arc<Session>, conn: &Arc<Conn>, item: ReattachItem) {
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
fn spawn_orphan_terminal_cleanup(session: Arc<Session>, conn: Arc<Conn>) {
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

// ---------------------------------------------------------------- request

async fn wait_for_connection(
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

async fn send_on_conn(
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

struct PendingGuard<'a> {
    conn: &'a Conn,
    id: u64,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        self.conn.pending_lock().remove(&self.id);
    }
}

// ---------------------------------------------------------------- handle

fn create_handle(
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

async fn forward_events(mut rx: mpsc::UnboundedReceiver<ExecEvent>, tx: mpsc::Sender<ExecEvent>) {
    while let Some(event) = rx.recv().await {
        // Kênh giới hạn đầy thì chờ ở task riêng này, không chặn vòng đọc.
        if tx.send(event).await.is_err() {
            break;
        }
    }
}

fn claim_buffered_events(session: &Session, exec_id: &str, entry_id: u64) {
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

fn send_truncated_marker(entry: &mut HandleEntry, dropped_bytes: u64) {
    let _ = entry.tx.send(ExecEvent::Output {
        stream: Stream::Stdout,
        offset: entry.stdout_next,
        data: truncated_marker(dropped_bytes),
    });
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use tokio::net::TcpStream;
    use windagent_guestd_proto::{
        ExecRecord, ExecState, HealthInfo, MAX_HEADER_BYTES, SpawnRequest,
    };

    pub(crate) const WAIT: Duration = Duration::from_secs(2);

    pub(crate) struct Wire {
        stream: TcpStream,
        decoder: FrameDecoder,
    }

    impl Wire {
        pub(crate) async fn connect(port: u16) -> Self {
            let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
                .await
                .expect("nối cổng guestd");
            Self {
                stream,
                decoder: FrameDecoder::new(),
            }
        }

        pub(crate) async fn send(&mut self, frame: Frame, payload: &[u8]) {
            let bytes = encode_frame(&frame, payload).expect("mã hóa khung");
            self.stream.write_all(&bytes).await.expect("ghi khung");
            self.stream.flush().await.expect("flush khung");
        }

        pub(crate) async fn recv(&mut self, wait: Duration) -> Option<(Frame, Vec<u8>)> {
            let deadline = Instant::now() + wait;
            loop {
                match self.decoder.next_frame() {
                    Ok(Some(frame)) => return Some(frame),
                    Ok(None) => {}
                    Err(error) => panic!("khung từ hub hỏng: {error}"),
                }
                let remaining = deadline
                    .checked_duration_since(Instant::now())
                    .filter(|remaining| !remaining.is_zero())?;
                let mut buf = [0u8; 16 * 1024];
                match tokio::time::timeout(remaining, self.stream.read(&mut buf)).await {
                    Ok(Ok(0)) | Ok(Err(_)) | Err(_) => return None,
                    Ok(Ok(n)) => self.decoder.push(&buf[..n]),
                }
            }
        }

        pub(crate) async fn expect_frame(&mut self, wait: Duration) -> (Frame, Vec<u8>) {
            self.recv(wait).await.expect("hết hạn chờ khung từ hub")
        }

        pub(crate) async fn expect_request(&mut self, wait: Duration) -> (u64, Op, Vec<u8>) {
            match self.expect_frame(wait).await {
                (Frame::Request { id, op }, payload) => (id, op, payload),
                (other, _) => panic!("mong đợi Request, nhận {other:?}"),
            }
        }

        pub(crate) async fn reply_ok(&mut self, id: u64, reply: Reply) {
            self.send(
                Frame::Response {
                    id,
                    result: OpResult::Ok(reply),
                },
                &[],
            )
            .await;
        }

        pub(crate) async fn reply_err(&mut self, id: u64, error: OpError) {
            self.send(
                Frame::Response {
                    id,
                    result: OpResult::Err(error),
                },
                &[],
            )
            .await;
        }

        pub(crate) async fn expect_closed(&mut self, wait: Duration) -> bool {
            let mut buf = [0u8; 64];
            matches!(
                tokio::time::timeout(wait, self.stream.read(&mut buf)).await,
                Ok(Ok(0) | Err(_))
            )
        }
    }

    fn make_hello(
        session_id: &str,
        token: &str,
        boot_id: &str,
        reconnects: u32,
        version: &str,
    ) -> Hello {
        Hello {
            proto_version: PROTO_VERSION,
            token: token.to_string(),
            session_id: session_id.to_string(),
            guestd_version: version.to_string(),
            boot_id: boot_id.to_string(),
            reconnects,
            capabilities: vec![
                Capability::Exec,
                Capability::Pty,
                Capability::Watch,
                Capability::SyncCopy,
                Capability::Health,
            ],
        }
    }

    pub(crate) async fn handshake_ok(
        port: u16,
        session_id: &str,
        token: &str,
        boot_id: &str,
        reconnects: u32,
    ) -> Wire {
        let mut wire = Wire::connect(port).await;
        wire.send(
            Frame::Hello(make_hello(
                session_id,
                token,
                boot_id,
                reconnects,
                "0.1.0-test",
            )),
            &[],
        )
        .await;
        match wire.expect_frame(WAIT).await.0 {
            Frame::HelloAck(ack) => assert!(ack.accepted, "phải chấp nhận Hello: {ack:?}"),
            other => panic!("mong đợi HelloAck, nhận {other:?}"),
        }
        wire
    }

    async fn expect_rejected_and_closed(wire: &mut Wire) {
        match wire.expect_frame(WAIT).await.0 {
            Frame::HelloAck(ack) => {
                assert!(!ack.accepted, "phải từ chối: {ack:?}");
                assert!(
                    ack.reason
                        .as_deref()
                        .is_some_and(|reason| !reason.is_empty()),
                    "phải có lý do từ chối: {ack:?}"
                );
            }
            other => panic!("mong đợi HelloAck từ chối, nhận {other:?}"),
        }
        assert!(
            wire.expect_closed(WAIT).await,
            "kết nối bị từ chối phải được đóng"
        );
    }

    fn spawn_req(request_id: &str) -> SpawnRequest {
        SpawnRequest {
            request_id: request_id.to_string(),
            command: "echo hi".to_string(),
            cwd: "/tmp/work".to_string(),
            env: Vec::new(),
            stdin: false,
            pty: None,
            timeout_ms: None,
            tag: None,
        }
    }

    fn exit_code(code: i32) -> ExitInfo {
        ExitInfo {
            code: Some(code),
            signal: None,
            duration_ms: 5,
            timed_out: false,
        }
    }

    fn sample_health() -> HealthInfo {
        HealthInfo {
            uptime_ms: 1234,
            running_execs: 1,
            mem_total_kib: 2048,
            mem_available_kib: 1024,
            load1_x100: 50,
            online_cpus: 2,
        }
    }

    async fn next_event(handle: &mut ExecHandle) -> ExecEvent {
        tokio::time::timeout(WAIT, handle.next_event())
            .await
            .expect("hết hạn chờ event")
            .expect("handle còn event")
    }

    async fn collect_until_exit(
        handle: &mut ExecHandle,
    ) -> (Vec<(Stream, u64, Vec<u8>)>, ExitInfo) {
        let deadline = Instant::now() + WAIT;
        let mut outputs = Vec::new();
        loop {
            let event = tokio::time::timeout_at(deadline, handle.next_event())
                .await
                .expect("hết hạn chờ event")
                .expect("handle còn event");
            match event {
                ExecEvent::Output {
                    stream,
                    offset,
                    data,
                } => outputs.push((stream, offset, data)),
                ExecEvent::Exit(exit) => return (outputs, exit),
                ExecEvent::Lost { reason } => panic!("nhận Lost bất ngờ: {reason}"),
            }
        }
    }

    #[tokio::test]
    async fn bind_cong_co_dinh_giu_nguyen_va_bao_loi_khi_cong_ban() {
        let probe = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("cổng tạm");
        let port = probe.local_addr().expect("addr").port();
        drop(probe);
        let hub = GuestdHub::new();
        let binding = hub
            .bind_session_at("s1", Some(port))
            .await
            .expect("bind cổng cố định");
        assert_eq!(binding.port, port);
        assert_eq!(
            hub.bind_session_at("s1", None).await.expect("bind lại"),
            binding,
            "phiên đã có listener thì giữ nguyên cổng/token cũ"
        );
        let other = GuestdHub::new();
        assert!(
            other.bind_session_at("s2", Some(port)).await.is_err(),
            "cổng đã bị giữ thì bind cố định phải lỗi"
        );
        hub.unregister_session("s1").await;
    }

    #[tokio::test]
    async fn bind_va_guest_hop_le_ket_noi() {
        let hub = GuestdHub::new();
        let binding = hub.bind_session("s1").await.expect("bind");
        assert_ne!(binding.port, 0);
        assert_eq!(binding.token.len(), 64);
        assert!(binding.token.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_eq!(hub.bind_session("s1").await.expect("bind lại"), binding);

        let _guest = handshake_ok(binding.port, "s1", &binding.token, "boot-1", 0).await;
        hub.wait_connected("s1", WAIT).await.expect("đã kết nối");
        let status = hub.status("s1");
        assert!(status.connected);
        assert_eq!(status.boot_id.as_deref(), Some("boot-1"));
        assert_eq!(status.guestd_version.as_deref(), Some("0.1.0-test"));
        assert_eq!(status.reconnects, 0);
        assert_eq!(status.capabilities.len(), 5);
        assert!(status.capabilities.contains(&Capability::Exec));
        assert_eq!(hub.status("phiên-khác"), GuestdStatus::default());
        hub.unregister_session("s1").await;
    }

    #[tokio::test]
    async fn bat_tay_tu_choi_sai_va_hub_van_nhan_guest_dung() {
        let hub = GuestdHub::with_timeouts(Duration::from_millis(500), Duration::from_millis(120));
        let binding = hub.bind_session("s1").await.expect("bind");
        let port = binding.port;
        let token = binding.token.clone();

        // Token sai.
        let mut wire = Wire::connect(port).await;
        wire.send(
            Frame::Hello(make_hello("s1", "deadbeef", "boot-1", 0, "0.1")),
            &[],
        )
        .await;
        expect_rejected_and_closed(&mut wire).await;

        // Session sai.
        let mut wire = Wire::connect(port).await;
        wire.send(
            Frame::Hello(make_hello("s2", &token, "boot-1", 0, "0.1")),
            &[],
        )
        .await;
        expect_rejected_and_closed(&mut wire).await;

        // Sai phiên bản giao thức.
        let mut wrong = make_hello("s1", &token, "boot-1", 0, "0.1");
        wrong.proto_version = PROTO_VERSION + 1;
        let mut wire = Wire::connect(port).await;
        wire.send(Frame::Hello(wrong), &[]).await;
        expect_rejected_and_closed(&mut wire).await;

        // Không gửi Hello trong hạn.
        let mut wire = Wire::connect(port).await;
        expect_rejected_and_closed(&mut wire).await;

        // Khung quá lớn bị đóng không cần HelloAck.
        let mut wire = Wire::connect(port).await;
        let header = ((MAX_HEADER_BYTES as u32) + 1).to_be_bytes();
        wire.stream.write_all(&header).await.expect("ghi header");
        wire.stream
            .write_all(&0u32.to_be_bytes())
            .await
            .expect("ghi payload len");
        wire.stream.flush().await.expect("flush");
        assert!(
            wire.expect_closed(WAIT).await,
            "khung quá lớn phải đóng kết nối"
        );

        // Sau tất cả các lỗi, guest đúng vẫn kết nối được.
        let _guest = handshake_ok(port, "s1", &token, "boot-1", 0).await;
        hub.wait_connected("s1", WAIT).await.expect("đã kết nối");
        hub.unregister_session("s1").await;
    }

    #[tokio::test]
    async fn spawn_hai_exec_xen_ke_van_dung_handle() {
        let hub = GuestdHub::new();
        let binding = hub.bind_session("s1").await.expect("bind");
        let port = binding.port;
        let token = binding.token.clone();
        let guest = tokio::spawn(async move {
            let mut wire = handshake_ok(port, "s1", &token, "boot-1", 0).await;
            let mut ids = Vec::new();
            for _ in 0..2 {
                let (id, op, _) = wire.expect_request(WAIT).await;
                let Op::Spawn(req) = op else {
                    panic!("mong đợi Spawn, nhận {op:?}");
                };
                ids.push(id);
                wire.reply_ok(
                    id,
                    Reply::Spawned {
                        exec_id: format!("e-{}", req.request_id),
                        pid: 100 + id as u32,
                        existing: false,
                    },
                )
                .await;
            }
            assert!(ids[1] > ids[0], "id request phải tăng dần theo phiên");
            wire.send(
                Frame::Event(Event::Output {
                    exec_id: "e-r1".into(),
                    stream: Stream::Stdout,
                    offset: 0,
                }),
                b"one ",
            )
            .await;
            wire.send(
                Frame::Event(Event::Output {
                    exec_id: "e-r2".into(),
                    stream: Stream::Stderr,
                    offset: 0,
                }),
                b"A",
            )
            .await;
            wire.send(
                Frame::Event(Event::Output {
                    exec_id: "e-r1".into(),
                    stream: Stream::Stdout,
                    offset: 4,
                }),
                b"two",
            )
            .await;
            wire.send(
                Frame::Event(Event::Output {
                    exec_id: "e-r2".into(),
                    stream: Stream::Stderr,
                    offset: 1,
                }),
                b"B",
            )
            .await;
            wire.send(
                Frame::Event(Event::Exit {
                    exec_id: "e-r1".into(),
                    exit: exit_code(0),
                }),
                &[],
            )
            .await;
            wire.send(
                Frame::Event(Event::Exit {
                    exec_id: "e-r2".into(),
                    exit: exit_code(3),
                }),
                &[],
            )
            .await;
        });

        let (h1, h2) = tokio::join!(
            hub.spawn("s1", spawn_req("r1")),
            hub.spawn("s1", spawn_req("r2"))
        );
        let mut h1 = h1.expect("spawn 1");
        let mut h2 = h2.expect("spawn 2");
        assert_eq!(h1.exec_id, "e-r1");
        assert_eq!(h2.exec_id, "e-r2");
        assert!(!h1.existing);
        let (outs1, exit1) = collect_until_exit(&mut h1).await;
        let (outs2, exit2) = collect_until_exit(&mut h2).await;
        assert_eq!(
            outs1,
            vec![
                (Stream::Stdout, 0, b"one ".to_vec()),
                (Stream::Stdout, 4, b"two".to_vec()),
            ]
        );
        assert_eq!(
            outs2,
            vec![
                (Stream::Stderr, 0, b"A".to_vec()),
                (Stream::Stderr, 1, b"B".to_vec()),
            ]
        );
        assert_eq!(exit1.code, Some(0));
        assert_eq!(exit2.code, Some(3));
        guest.await.expect("guest giả không panic");
        hub.unregister_session("s1").await;
    }

    #[tokio::test]
    async fn noi_lai_cung_boot_id_tu_attach_va_bo_trung() {
        let hub = GuestdHub::with_timeouts(Duration::from_millis(800), Duration::from_millis(300));
        let binding = hub.bind_session("s1").await.expect("bind");
        let port = binding.port;
        let token = binding.token.clone();
        let token1 = token.clone();
        let guest1 = tokio::spawn(async move {
            let mut wire = handshake_ok(port, "s1", &token1, "boot-1", 0).await;
            let (id, op, _) = wire.expect_request(WAIT).await;
            let Op::Spawn(_) = op else {
                panic!("mong đợi Spawn");
            };
            wire.reply_ok(
                id,
                Reply::Spawned {
                    exec_id: "e1".into(),
                    pid: 7,
                    existing: false,
                },
            )
            .await;
            wire.send(
                Frame::Event(Event::Output {
                    exec_id: "e1".into(),
                    stream: Stream::Stdout,
                    offset: 0,
                }),
                b"abc",
            )
            .await;
        });
        let mut handle = hub.spawn("s1", spawn_req("r1")).await.expect("spawn");
        guest1.await.expect("guest 1 không panic");
        assert_eq!(
            next_event(&mut handle).await,
            ExecEvent::Output {
                stream: Stream::Stdout,
                offset: 0,
                data: b"abc".to_vec(),
            }
        );

        let token2 = token.clone();
        let guest2 = tokio::spawn(async move {
            let mut wire = handshake_ok(port, "s1", &token2, "boot-1", 1).await;
            let (id, op, _) = wire.expect_request(WAIT).await;
            match op {
                Op::Attach {
                    exec_id,
                    stdout_offset,
                    stderr_offset,
                } => {
                    assert_eq!(exec_id, "e1");
                    assert_eq!(stdout_offset, 3);
                    assert_eq!(stderr_offset, 0);
                }
                other => panic!("mong đợi Attach, nhận {other:?}"),
            }
            wire.reply_ok(
                id,
                Reply::Attached {
                    state: ExecState::Running,
                    dropped_stdout: 0,
                    dropped_stderr: 0,
                },
            )
            .await;
            // Phát lại cả phần trùng (kể cả khúc chồng một phần) rồi phần mới.
            wire.send(
                Frame::Event(Event::Output {
                    exec_id: "e1".into(),
                    stream: Stream::Stdout,
                    offset: 0,
                }),
                b"abc",
            )
            .await;
            wire.send(
                Frame::Event(Event::Output {
                    exec_id: "e1".into(),
                    stream: Stream::Stdout,
                    offset: 2,
                }),
                b"cdef",
            )
            .await;
            wire.send(
                Frame::Event(Event::Output {
                    exec_id: "e1".into(),
                    stream: Stream::Stdout,
                    offset: 6,
                }),
                b"g",
            )
            .await;
            wire.send(
                Frame::Event(Event::Exit {
                    exec_id: "e1".into(),
                    exit: exit_code(0),
                }),
                &[],
            )
            .await;
        });

        let (outs, exit) = collect_until_exit(&mut handle).await;
        assert_eq!(
            outs,
            vec![
                (Stream::Stdout, 3, b"def".to_vec()),
                (Stream::Stdout, 6, b"g".to_vec()),
            ]
        );
        assert_eq!(exit, exit_code(0));
        guest2.await.expect("guest 2 không panic");
        hub.unregister_session("s1").await;
    }

    #[tokio::test]
    async fn noi_lai_khac_boot_id_bao_lost() {
        let hub = GuestdHub::with_timeouts(Duration::from_millis(500), Duration::from_millis(300));
        let binding = hub.bind_session("s1").await.expect("bind");
        let port = binding.port;
        let token = binding.token.clone();
        let token1 = token.clone();
        let guest1 = tokio::spawn(async move {
            let mut wire = handshake_ok(port, "s1", &token1, "boot-1", 0).await;
            let (id, op, _) = wire.expect_request(WAIT).await;
            let Op::Spawn(_) = op else {
                panic!("mong đợi Spawn");
            };
            wire.reply_ok(
                id,
                Reply::Spawned {
                    exec_id: "e1".into(),
                    pid: 7,
                    existing: false,
                },
            )
            .await;
        });
        let mut handle = hub.spawn("s1", spawn_req("r1")).await.expect("spawn");
        guest1.await.expect("guest 1 không panic");

        let guest2 = tokio::spawn(async move {
            let mut wire = handshake_ok(port, "s1", &token, "boot-2", 1).await;
            assert!(
                wire.recv(Duration::from_millis(200)).await.is_none(),
                "hub không được Attach khi guest đổi boot_id"
            );
        });
        match next_event(&mut handle).await {
            ExecEvent::Lost { reason } => {
                assert!(
                    reason.contains("khởi động lại"),
                    "lý do Lost phải bằng tiếng Việt: {reason}"
                );
            }
            other => panic!("mong đợi Lost, nhận {other:?}"),
        }
        guest2.await.expect("guest 2 không panic");
        hub.unregister_session("s1").await;
    }

    #[tokio::test]
    async fn request_timeout_va_chua_ket_noi() {
        let hub = GuestdHub::with_timeouts(Duration::from_millis(120), Duration::from_millis(200));
        let binding = hub.bind_session("s1").await.expect("bind");
        let port = binding.port;
        let token = binding.token.clone();

        let start = Instant::now();
        let error = hub.health("s1").await.expect_err("chưa có guest");
        assert!(matches!(error, GuestdError::NotConnected), "nhận {error:?}");
        let elapsed = start.elapsed();
        assert!(
            elapsed >= Duration::from_millis(80) && elapsed < WAIT,
            "phải chờ hết hạn rồi NotConnected, elapsed={elapsed:?}"
        );

        let error = hub.health("phiên-chưa-bind").await.expect_err("chưa bind");
        assert!(matches!(error, GuestdError::NotBound));

        let guest = tokio::spawn(async move {
            let mut wire = handshake_ok(port, "s1", &token, "boot-1", 0).await;
            let _ = wire.expect_request(WAIT).await;
            tokio::time::sleep(Duration::from_millis(600)).await;
        });
        hub.wait_connected("s1", WAIT).await.expect("đã kết nối");
        let start = Instant::now();
        let error = hub.health("s1").await.expect_err("guest im lặng");
        assert!(matches!(error, GuestdError::Timeout), "nhận {error:?}");
        assert!(start.elapsed() >= Duration::from_millis(80));
        guest.abort();
        hub.unregister_session("s1").await;
    }

    #[tokio::test]
    async fn cac_op_tra_dung_kieu_va_loi_thanh_rejected() {
        let hub = GuestdHub::with_timeouts(Duration::from_millis(800), Duration::from_millis(300));
        let binding = hub.bind_session("s1").await.expect("bind");
        let port = binding.port;
        let token = binding.token.clone();
        let record = ExecRecord {
            exec_id: "e1".into(),
            request_id: "r0".into(),
            tag: Some("call_1".into()),
            pid: 42,
            command: "echo hi".into(),
            cwd: "/tmp/work".into(),
            started_ms: 1000,
            state: ExecState::Running,
            stdout_len: 5,
            stderr_len: 2,
            pty: false,
            stdin_open: true,
        };
        let record_guest = record.clone();
        let guest = tokio::spawn(async move {
            let mut wire = handshake_ok(port, "s1", &token, "boot-1", 0).await;
            for _ in 0..11 {
                let (id, op, payload) = wire.expect_request(WAIT).await;
                match op {
                    Op::WriteStdin { exec_id, close } => {
                        assert_eq!(exec_id, "e1");
                        assert!(close);
                        assert_eq!(payload, b"in\n");
                        wire.reply_ok(id, Reply::Done).await;
                    }
                    Op::Signal { exec_id, signal } => {
                        assert_eq!(exec_id, "e1");
                        assert_eq!(signal, Signal::Term);
                        wire.reply_ok(id, Reply::Done).await;
                    }
                    Op::Resize {
                        exec_id,
                        rows,
                        cols,
                    } => {
                        assert_eq!(exec_id, "e1");
                        assert_eq!((rows, cols), (24, 80));
                        wire.reply_ok(id, Reply::Done).await;
                    }
                    Op::ListExecs => {
                        wire.reply_ok(
                            id,
                            Reply::Execs {
                                execs: vec![record_guest.clone()],
                            },
                        )
                        .await;
                    }
                    Op::WatchStart { root, exclude_dirs } => {
                        assert_eq!(root, "/work");
                        assert_eq!(exclude_dirs, vec!["node_modules".to_string()]);
                        wire.reply_ok(
                            id,
                            Reply::Watching {
                                watch_id: "w1".into(),
                            },
                        )
                        .await;
                    }
                    Op::DrainChanges { watch_id } => {
                        assert_eq!(watch_id, "w1");
                        wire.reply_ok(
                            id,
                            Reply::Changes {
                                paths: vec!["a/b".into()],
                                overflow: false,
                            },
                        )
                        .await;
                    }
                    Op::WatchStop { watch_id } => {
                        assert_eq!(watch_id, "w1");
                        wire.reply_ok(id, Reply::Done).await;
                    }
                    Op::SyncCopy(req) => {
                        assert_eq!(req.src_root, "/work");
                        assert_eq!(req.dst_root, "/tmp/work");
                        assert_eq!(req.paths, vec!["a".to_string()]);
                        assert_eq!(req.delete, vec!["b".to_string()]);
                        wire.reply_ok(
                            id,
                            Reply::Synced(SyncCopyResult {
                                copied: 2,
                                deleted: 1,
                                errors: vec![("bad".into(), "lỗi".into())],
                            }),
                        )
                        .await;
                    }
                    Op::Health => {
                        wire.reply_ok(id, Reply::Health(sample_health())).await;
                    }
                    Op::Forget { exec_id } => {
                        assert_eq!(exec_id, "e1");
                        wire.reply_err(
                            id,
                            OpError {
                                code: ErrorCode::NotFound,
                                message: "không có exec".into(),
                            },
                        )
                        .await;
                    }
                    Op::Attach {
                        exec_id,
                        stdout_offset,
                        stderr_offset,
                    } => {
                        assert_eq!(exec_id, "e9");
                        assert_eq!((stdout_offset, stderr_offset), (0, 0));
                        wire.reply_ok(
                            id,
                            Reply::Attached {
                                state: ExecState::Running,
                                dropped_stdout: 5,
                                dropped_stderr: 0,
                            },
                        )
                        .await;
                        wire.send(
                            Frame::Event(Event::Output {
                                exec_id: "e9".into(),
                                stream: Stream::Stdout,
                                offset: 5,
                            }),
                            b"tail",
                        )
                        .await;
                        wire.send(
                            Frame::Event(Event::Exit {
                                exec_id: "e9".into(),
                                exit: exit_code(0),
                            }),
                            &[],
                        )
                        .await;
                    }
                    other => panic!("op bất ngờ: {other:?}"),
                }
            }
        });

        hub.wait_connected("s1", WAIT).await.expect("đã kết nối");
        hub.write_stdin("s1", "e1", b"in\n", true)
            .await
            .expect("write_stdin");
        hub.signal("s1", "e1", Signal::Term).await.expect("signal");
        hub.resize("s1", "e1", 24, 80).await.expect("resize");
        assert_eq!(
            hub.list_execs("s1").await.expect("list_execs"),
            vec![record]
        );
        let watch_id = hub
            .watch_start("s1", "/work", &["node_modules".to_string()])
            .await
            .expect("watch_start");
        assert_eq!(watch_id, "w1");
        let (paths, overflow) = hub.drain_changes("s1", "w1").await.expect("drain_changes");
        assert_eq!(paths, vec!["a/b".to_string()]);
        assert!(!overflow);
        hub.watch_stop("s1", "w1").await.expect("watch_stop");
        let synced = hub
            .sync_copy(
                "s1",
                SyncCopyRequest {
                    src_root: "/work".into(),
                    dst_root: "/tmp/work".into(),
                    paths: vec!["a".into()],
                    delete: vec!["b".into()],
                },
            )
            .await
            .expect("sync_copy");
        assert_eq!(
            synced,
            SyncCopyResult {
                copied: 2,
                deleted: 1,
                errors: vec![("bad".into(), "lỗi".into())],
            }
        );
        assert_eq!(hub.health("s1").await.expect("health"), sample_health());
        match hub.forget("s1", "e1").await.expect_err("phải Rejected") {
            GuestdError::Rejected(error) => assert_eq!(error.code, ErrorCode::NotFound),
            other => panic!("mong đợi Rejected, nhận {other:?}"),
        }
        let mut attached = hub.attach("s1", "e9").await.expect("attach");
        assert_eq!(attached.exec_id, "e9");
        assert!(attached.existing);
        let (outs, exit) = collect_until_exit(&mut attached).await;
        assert_eq!(outs.len(), 2);
        assert_eq!(outs[0].0, Stream::Stdout);
        let marker = String::from_utf8(outs[0].2.clone()).expect("marker UTF-8");
        assert!(marker.contains("mất 5 byte"), "marker: {marker}");
        assert_eq!(outs[1], (Stream::Stdout, 5, b"tail".to_vec()));
        assert_eq!(exit, exit_code(0));
        guest.await.expect("guest giả không panic");
        hub.unregister_session("s1").await;
    }

    #[tokio::test]
    async fn ket_noi_thu_hai_hop_le_thay_ket_noi_thu_nhat() {
        let hub = GuestdHub::new();
        let binding = hub.bind_session("s1").await.expect("bind");
        let port = binding.port;
        let token = binding.token.clone();
        let mut guest1 = handshake_ok(port, "s1", &token, "boot-1", 0).await;
        hub.wait_connected("s1", WAIT).await.expect("đã kết nối");

        let token2 = token.clone();
        let guest2 = tokio::spawn(async move {
            let mut wire = handshake_ok(port, "s1", &token2, "boot-1", 1).await;
            let (id, op, _) = wire.expect_request(WAIT).await;
            assert!(matches!(op, Op::Health), "mong đợi Health, nhận {op:?}");
            wire.reply_ok(id, Reply::Health(sample_health())).await;
        });
        assert!(
            guest1.expect_closed(WAIT).await,
            "kết nối cũ phải bị đóng khi có kết nối mới hợp lệ"
        );
        assert_eq!(
            hub.health("s1").await.expect("gọi qua guest 2"),
            sample_health()
        );
        guest2.await.expect("guest 2 không panic");
        hub.unregister_session("s1").await;
    }

    #[tokio::test]
    async fn unregister_bao_lost_va_dong_cong() {
        let hub = GuestdHub::new();
        let binding = hub.bind_session("s1").await.expect("bind");
        let port = binding.port;
        let token = binding.token.clone();
        let guest = tokio::spawn(async move {
            let mut wire = handshake_ok(port, "s1", &token, "boot-1", 0).await;
            let (id, op, _) = wire.expect_request(WAIT).await;
            let Op::Spawn(_) = op else {
                panic!("mong đợi Spawn");
            };
            wire.reply_ok(
                id,
                Reply::Spawned {
                    exec_id: "e1".into(),
                    pid: 9,
                    existing: false,
                },
            )
            .await;
            let _ = wire.recv(Duration::from_secs(3)).await;
        });
        let mut handle = hub.spawn("s1", spawn_req("r1")).await.expect("spawn");
        hub.unregister_session("s1").await;
        match next_event(&mut handle).await {
            ExecEvent::Lost { reason } => assert!(!reason.is_empty()),
            other => panic!("mong đợi Lost sau unregister, nhận {other:?}"),
        }
        assert!(
            TcpStream::connect((Ipv4Addr::LOCALHOST, port))
                .await
                .is_err(),
            "cổng phiên không còn nghe sau unregister"
        );
        guest.await.expect("guest giả không panic");
    }

    #[tokio::test]
    async fn attach_not_found_tra_lost() {
        let hub = GuestdHub::with_timeouts(Duration::from_millis(500), Duration::from_millis(300));
        let binding = hub.bind_session("s1").await.expect("bind");
        let port = binding.port;
        let token = binding.token.clone();
        let token1 = token.clone();
        let guest1 = tokio::spawn(async move {
            let mut wire = handshake_ok(port, "s1", &token1, "boot-1", 0).await;
            let (id, op, _) = wire.expect_request(WAIT).await;
            let Op::Spawn(_) = op else {
                panic!("mong đợi Spawn");
            };
            wire.reply_ok(
                id,
                Reply::Spawned {
                    exec_id: "e1".into(),
                    pid: 7,
                    existing: false,
                },
            )
            .await;
        });
        let mut handle = hub.spawn("s1", spawn_req("r1")).await.expect("spawn");
        guest1.await.expect("guest 1 không panic");

        let guest2 = tokio::spawn(async move {
            let mut wire = handshake_ok(port, "s1", &token, "boot-1", 1).await;
            let (id, op, _) = wire.expect_request(WAIT).await;
            assert!(
                matches!(op, Op::Attach { .. }),
                "mong đợi Attach, nhận {op:?}"
            );
            wire.reply_err(
                id,
                OpError {
                    code: ErrorCode::NotFound,
                    message: "exec đã bị quên".into(),
                },
            )
            .await;
        });
        match next_event(&mut handle).await {
            ExecEvent::Lost { reason } => {
                assert!(reason.contains("không còn"), "lý do Lost: {reason}");
            }
            other => panic!("mong đợi Lost, nhận {other:?}"),
        }
        guest2.await.expect("guest 2 không panic");
        hub.unregister_session("s1").await;
    }

    #[tokio::test]
    async fn bind_session_with_dung_cong_token_va_tu_choi_token_hong() {
        let probe = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("cổng tạm");
        let port = probe.local_addr().expect("addr").port();
        drop(probe);
        let token = "ab".repeat(32);
        let hub = GuestdHub::new();
        let binding = hub
            .bind_session_with("s1", port, token.clone())
            .await
            .expect("bind với token cho trước");
        assert_eq!(binding.port, port);
        assert_eq!(binding.token, token);
        assert_eq!(hub.binding("s1"), Some(binding.clone()));
        assert_eq!(
            hub.bind_session_with("s1", 1, "cd".repeat(32))
                .await
                .expect("phiên đã bind giữ nguyên"),
            binding
        );
        assert_eq!(hub.binding("s2"), None);

        let error = hub
            .bind_session_with("s2", port + 1, "khong-phai-token".to_string())
            .await
            .expect_err("token sai dạng phải lỗi");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        let error = hub
            .bind_session_with("s2", 0, token.clone())
            .await
            .expect_err("cổng 0 phải lỗi");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);

        // Token cũ được chấp nhận; token khác bị từ chối.
        let _guest = handshake_ok(port, "s1", &token, "boot-1", 0).await;
        hub.wait_connected("s1", WAIT).await.expect("đã kết nối");
        let other_port = {
            let probe = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
                .await
                .expect("cổng tạm 2");
            let value = probe.local_addr().expect("addr").port();
            drop(probe);
            value
        };
        let other = hub
            .bind_session_with("s3", other_port, "cd".repeat(32))
            .await
            .expect("bind phiên khác");
        let mut wrong = Wire::connect(other.port).await;
        wrong
            .send(
                Frame::Hello(make_hello("s3", &token, "boot-1", 0, "0.1")),
                &[],
            )
            .await;
        expect_rejected_and_closed(&mut wrong).await;
        handshake_ok(other.port, "s3", &other.token, "boot-1", 0).await;
        hub.unregister_session("s1").await;
        hub.unregister_session("s3").await;
    }

    #[tokio::test]
    async fn attach_from_gui_offset_chi_dinh() {
        let hub = GuestdHub::with_timeouts(Duration::from_millis(800), Duration::from_millis(300));
        let binding = hub.bind_session("s1").await.expect("bind");
        let port = binding.port;
        let token = binding.token.clone();
        let guest = tokio::spawn(async move {
            let mut wire = handshake_ok(port, "s1", &token, "boot-1", 0).await;
            let (id, op, _) = wire.expect_request(WAIT).await;
            match op {
                Op::Attach {
                    exec_id,
                    stdout_offset,
                    stderr_offset,
                } => {
                    assert_eq!(exec_id, "e9");
                    assert_eq!((stdout_offset, stderr_offset), (5, 2));
                }
                other => panic!("mong đợi Attach, nhận {other:?}"),
            }
            wire.reply_ok(
                id,
                Reply::Attached {
                    state: ExecState::Running,
                    dropped_stdout: 0,
                    dropped_stderr: 0,
                },
            )
            .await;
            wire.send(
                Frame::Event(Event::Output {
                    exec_id: "e9".into(),
                    stream: Stream::Stdout,
                    offset: 5,
                }),
                b"x",
            )
            .await;
        });
        let mut handle = hub
            .attach_from("s1", "e9", 5, 2)
            .await
            .expect("attach_from");
        assert_eq!(handle.exec_id, "e9");
        assert_eq!(
            next_event(&mut handle).await,
            ExecEvent::Output {
                stream: Stream::Stdout,
                offset: 5,
                data: b"x".to_vec(),
            }
        );
        guest.await.expect("guest không panic");
        hub.unregister_session("s1").await;
    }

    #[tokio::test]
    async fn spawn_moi_ma_guest_tra_existing_bi_coi_la_loi_giao_thuc() {
        let hub = GuestdHub::with_timeouts(Duration::from_millis(500), Duration::from_millis(300));
        let binding = hub.bind_session("s1").await.expect("bind");
        let port = binding.port;
        let token = binding.token.clone();
        let guest = tokio::spawn(async move {
            let mut wire = handshake_ok(port, "s1", &token, "boot-1", 0).await;
            let (id, op, _) = wire.expect_request(WAIT).await;
            assert!(matches!(op, Op::Spawn(_)), "mong đợi Spawn: {op:?}");
            wire.reply_ok(
                id,
                Reply::Spawned {
                    exec_id: "e-cu".into(),
                    pid: 3,
                    existing: true,
                },
            )
            .await;
            let _ = wire.recv(Duration::from_millis(200)).await;
        });
        hub.wait_connected("s1", WAIT).await.expect("connected");
        let error = hub
            .spawn("s1", spawn_req("id-moi"))
            .await
            .err()
            .expect("existing=true cho spawn mới phải lỗi");
        assert!(matches!(error, GuestdError::Protocol(_)), "nhận {error:?}");
        assert!(!hub.has_handle("s1", "e-cu"), "không được tạo handle");
        guest.await.expect("guest không panic");
        hub.unregister_session("s1").await;
    }

    #[tokio::test]
    async fn create_handle_duplicate_tra_loi_va_khong_ghi_de_handle_song() {
        let hub = GuestdHub::with_timeouts(Duration::from_millis(800), Duration::from_millis(300));
        let binding = hub.bind_session("s1").await.expect("bind");
        let port = binding.port;
        let token = binding.token.clone();
        let guest = tokio::spawn(async move {
            let mut wire = handshake_ok(port, "s1", &token, "boot-1", 0).await;
            for request in 0..2 {
                let (id, op, _) = wire.expect_request(WAIT).await;
                assert!(matches!(op, Op::Spawn(_)), "mong đợi Spawn: {op:?}");
                wire.reply_ok(
                    id,
                    Reply::Spawned {
                        exec_id: "e-trung".into(),
                        pid: 10 + request,
                        existing: false,
                    },
                )
                .await;
            }
            wire.send(
                Frame::Event(Event::Output {
                    exec_id: "e-trung".into(),
                    stream: Stream::Stdout,
                    offset: 0,
                }),
                b"ok",
            )
            .await;
            wire.send(
                Frame::Event(Event::Exit {
                    exec_id: "e-trung".into(),
                    exit: exit_code(0),
                }),
                &[],
            )
            .await;
        });
        hub.wait_connected("s1", WAIT).await.expect("connected");
        let mut first = hub.spawn("s1", spawn_req("r1")).await.expect("spawn 1");
        let error = hub
            .spawn("s1", spawn_req("r2"))
            .await
            .err()
            .expect("trùng exec_id sống phải lỗi");
        assert!(matches!(error, GuestdError::Protocol(_)), "nhận {error:?}");
        let (outs, exit) = collect_until_exit(&mut first).await;
        assert_eq!(outs, vec![(Stream::Stdout, 0, b"ok".to_vec())]);
        assert_eq!(exit.code, Some(0));
        guest.await.expect("guest không panic");
        hub.unregister_session("s1").await;
    }

    #[tokio::test]
    async fn timeout_ngoai_go_pending_khoi_conn() {
        let hub = GuestdHub::with_timeouts(Duration::from_secs(5), Duration::from_millis(300));
        let binding = hub.bind_session("s1").await.expect("bind");
        let port = binding.port;
        let token = binding.token.clone();
        let guest = tokio::spawn(async move {
            let mut wire = handshake_ok(port, "s1", &token, "boot-1", 0).await;
            let (id, op, _) = wire.expect_request(WAIT).await;
            assert!(matches!(op, Op::Health), "mong đợi Health: {op:?}");
            // Không trả lời request đầu để future bị timeout bên ngoài hủy.
            let (id2, op2, _) = wire.expect_request(WAIT).await;
            assert!(matches!(op2, Op::Health), "mong đợi Health 2: {op2:?}");
            wire.reply_ok(id2, Reply::Health(sample_health())).await;
            let _ = id;
        });
        hub.wait_connected("s1", WAIT).await.expect("connected");
        let timed = tokio::time::timeout(Duration::from_millis(50), hub.health("s1")).await;
        assert!(timed.is_err(), "request đầu phải bị timeout ngoài hủy");
        let session = hub.session_opt("s1").expect("session");
        let conn = session.active_conn().expect("còn kết nối");
        assert_eq!(
            conn.pending_lock().len(),
            0,
            "future bị hủy phải gỡ mục pending"
        );
        assert_eq!(
            hub.health("s1").await.expect("request sau"),
            sample_health()
        );
        guest.await.expect("guest không panic");
        hub.unregister_session("s1").await;
    }

    #[tokio::test]
    async fn event_output_qua_gioi_han_chunk_dong_ket_noi() {
        let hub = GuestdHub::with_timeouts(Duration::from_millis(500), Duration::from_millis(300));
        let binding = hub.bind_session("s1").await.expect("bind");
        let port = binding.port;
        let token = binding.token.clone();
        let mut wire = handshake_ok(port, "s1", &token, "boot-1", 0).await;
        hub.wait_connected("s1", WAIT).await.expect("connected");
        let too_big = vec![b'x'; windagent_guestd_proto::OUTPUT_CHUNK_BYTES + 1];
        wire.send(
            Frame::Event(Event::Output {
                exec_id: "e1".into(),
                stream: Stream::Stdout,
                offset: 0,
            }),
            &too_big,
        )
        .await;
        assert!(
            wire.expect_closed(WAIT).await,
            "guest gửi Output quá chunk phải bị đóng kết nối"
        );
        hub.unregister_session("s1").await;
    }

    #[tokio::test]
    async fn hang_doi_output_qua_gioi_han_bi_cat_nhung_exit_van_toi() {
        let hub = GuestdHub::with_timeouts(Duration::from_secs(5), Duration::from_millis(500));
        let binding = hub.bind_session("s1").await.expect("bind");
        let port = binding.port;
        let token = binding.token.clone();
        let (sent_tx, sent_rx) = oneshot::channel();
        let guest = tokio::spawn(async move {
            let mut wire = handshake_ok(port, "s1", &token, "boot-1", 0).await;
            let (id, op, _) = wire.expect_request(WAIT).await;
            assert!(matches!(op, Op::Spawn(_)), "mong đợi Spawn: {op:?}");
            wire.reply_ok(
                id,
                Reply::Spawned {
                    exec_id: "e1".into(),
                    pid: 8,
                    existing: false,
                },
            )
            .await;
            let chunk = vec![b'a'; windagent_guestd_proto::OUTPUT_CHUNK_BYTES];
            for index in 0..130u64 {
                wire.send(
                    Frame::Event(Event::Output {
                        exec_id: "e1".into(),
                        stream: Stream::Stdout,
                        offset: index * windagent_guestd_proto::OUTPUT_CHUNK_BYTES as u64,
                    }),
                    &chunk,
                )
                .await;
            }
            wire.send(
                Frame::Event(Event::Exit {
                    exec_id: "e1".into(),
                    exit: exit_code(0),
                }),
                &[],
            )
            .await;
            let _ = sent_tx.send(());
            let _ = wire.recv(Duration::from_millis(200)).await;
        });
        hub.wait_connected("s1", WAIT).await.expect("connected");
        let mut handle = hub.spawn("s1", spawn_req("r1")).await.expect("spawn");
        sent_rx.await.expect("guest gửi xong");
        let session = hub.session_opt("s1").expect("session");
        let deadline = Instant::now() + WAIT;
        loop {
            let (overflowed, exited) = session
                .lock_state()
                .handles
                .get("e1")
                .map_or((false, false), |entry| (entry.overflowed, entry.exited));
            if overflowed && exited {
                break;
            }
            assert!(Instant::now() < deadline, "host chưa xử lý hết output/exit");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let mut data_bytes = 0usize;
        let mut saw_marker = false;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let event = tokio::time::timeout_at(deadline, handle.next_event())
                .await
                .expect("hết hạn chờ event")
                .expect("còn event");
            match event {
                ExecEvent::Output { data, .. } => {
                    let text = String::from_utf8_lossy(&data);
                    if text.contains("bị cắt") {
                        saw_marker = true;
                    } else {
                        data_bytes += data.len();
                    }
                }
                ExecEvent::Exit(exit) => {
                    assert_eq!(exit.code, Some(0));
                    break;
                }
                ExecEvent::Lost { reason } => panic!("Lost bất ngờ: {reason}"),
            }
        }
        assert!(saw_marker, "phải có marker báo output bị cắt");
        assert!(
            data_bytes <= MAX_HANDLE_PENDING_BYTES as usize,
            "output đang chờ vượt giới hạn: {data_bytes}"
        );
        assert_eq!(
            data_bytes, MAX_HANDLE_PENDING_BYTES as usize,
            "chỉ phần trong giới hạn được giao"
        );
        guest.await.expect("guest không panic");
        hub.unregister_session("s1").await;
    }

    #[tokio::test]
    async fn buffered_events_bi_gioi_han_byte_va_giu_exit() {
        let hub = GuestdHub::with_timeouts(Duration::from_millis(500), Duration::from_millis(300));
        let binding = hub.bind_session("s1").await.expect("bind");
        let _guest = handshake_ok(binding.port, "s1", &binding.token, "boot-1", 0).await;
        hub.wait_connected("s1", WAIT).await.expect("connected");
        let session = hub.session_opt("s1").expect("session");
        let conn = session.active_conn().expect("conn");
        {
            let mut state = session.lock_state();
            state.pending_handle_ids.insert("e-pending".into());
        }
        let chunk = vec![b'b'; windagent_guestd_proto::OUTPUT_CHUNK_BYTES];
        for index in 0..130u64 {
            handle_event(
                session.as_ref(),
                conn.as_ref(),
                Event::Output {
                    exec_id: "e-pending".into(),
                    stream: Stream::Stdout,
                    offset: index * windagent_guestd_proto::OUTPUT_CHUNK_BYTES as u64,
                },
                chunk.clone(),
            );
        }
        handle_event(
            session.as_ref(),
            conn.as_ref(),
            Event::Exit {
                exec_id: "e-pending".into(),
                exit: exit_code(0),
            },
            Vec::new(),
        );
        {
            let state = session.lock_state();
            let buffered = state
                .buffered_events
                .get("e-pending")
                .expect("có event đệm");
            assert!(buffered.bytes <= MAX_BUFFERED_EVENT_BYTES);
            assert!(buffered.overflowed, "phải đánh dấu tràn");
            assert!(buffered.dropped_bytes > 0);
            assert!(
                buffered
                    .events
                    .iter()
                    .any(|(event, _)| matches!(event, Event::Exit { .. })),
                "Exit phải được giữ lại"
            );
        }
        hub.unregister_session("s1").await;
    }

    #[tokio::test]
    async fn noi_lai_sau_host_restart_kill_forget_terminal_khong_so_huu() {
        let hub = GuestdHub::with_timeouts(Duration::from_millis(800), Duration::from_millis(300));
        let binding = hub.bind_session("s1").await.expect("bind");
        let port = binding.port;
        let token = binding.token.clone();
        let guest = tokio::spawn(async move {
            let mut wire = handshake_ok(port, "s1", &token, "boot-1", 3).await;
            let running_term = ExecRecord {
                exec_id: "e-term".into(),
                request_id: "t1".into(),
                tag: Some("terminal".into()),
                pid: 21,
                command: "bash".into(),
                cwd: "/tmp/work".into(),
                started_ms: 10,
                state: ExecState::Running,
                stdout_len: 0,
                stderr_len: 0,
                pty: true,
                stdin_open: true,
            };
            let exited_term = ExecRecord {
                exec_id: "e-term-xong".into(),
                request_id: "t2".into(),
                tag: Some("terminal".into()),
                state: ExecState::Exited(exit_code(0)),
                ..running_term.clone()
            };
            let other = ExecRecord {
                exec_id: "e-call".into(),
                request_id: "r1".into(),
                tag: Some("call-1".into()),
                state: ExecState::Running,
                ..running_term.clone()
            };
            let (id, op, _) = wire.expect_request(WAIT).await;
            assert!(matches!(op, Op::ListExecs), "mong đợi ListExecs: {op:?}");
            wire.reply_ok(
                id,
                Reply::Execs {
                    execs: vec![other, exited_term, running_term],
                },
            )
            .await;
            let (id, op, _) = wire.expect_request(WAIT).await;
            match op {
                Op::Signal { exec_id, signal } => {
                    assert_eq!(exec_id, "e-term");
                    assert_eq!(signal, Signal::Kill);
                }
                other => panic!("mong đợi Signal Kill, nhận {other:?}"),
            }
            wire.reply_ok(id, Reply::Done).await;
            let (id, op, _) = wire.expect_request(WAIT).await;
            match op {
                Op::Forget { exec_id } => assert_eq!(exec_id, "e-term"),
                other => panic!("mong đợi Forget, nhận {other:?}"),
            }
            wire.reply_ok(id, Reply::Done).await;
            assert!(
                wire.recv(Duration::from_millis(200)).await.is_none(),
                "không được đụng exec tag khác hay terminal đã kết thúc"
            );
        });
        hub.wait_connected("s1", WAIT).await.expect("connected");
        guest.await.expect("guest không panic");
        hub.unregister_session("s1").await;
    }
}
