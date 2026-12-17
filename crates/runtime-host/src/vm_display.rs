//! Màn hình máy ảo trực tiếp (G6 D2): x11vnc trong guest nối ngược tới
//! listener loopback của phiên (cổng `VmSpec.screen_port`), relay chuyển byte
//! hai chiều giữa TCP đó và WebSocket loopback có token cho noVNC trong app.
//!
//! Bảo mật: listener màn hình chỉ bind `127.0.0.1` và chỉ nhận peer
//! `127.0.0.1` (guest thấy host qua gateway `10.0.0.1`, nvx chuyển vào loopback
//! host). WebSocket chỉ bind `127.0.0.1`, bắt buộc `?token=<64 hex>` sinh từ
//! 32 byte ngẫu nhiên, so sánh hằng thời gian; sai/thiếu token trả 403.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use axum::Router;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade, close_code};
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

/// Tên dịch vụ nền guest dùng cho `VmManager::start_service`.
pub const DISPLAY_SERVICE_NAME: &str = "display";
pub const DISPLAY_DEFAULT_WIDTH: u32 = 1280;
pub const DISPLAY_DEFAULT_HEIGHT: u32 = 720;
/// Mã thoát script guest khi thiếu gói và không phải root.
pub const DISPLAY_SCRIPT_EXIT_NOT_ROOT: i32 = 78;
/// Mã thoát script guest khi apt không cài được gói màn hình.
pub const DISPLAY_SCRIPT_EXIT_PACKAGES: i32 = 79;
/// Hạn viewer chờ guest nối tới relay (`vm/display_open` trả về trước khi
/// x11vnc kịp cài gói/nối ngược).
pub const DISPLAY_WAIT_GUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// Gateway của mạng guest nhìn từ trong máy ảo (nvx chuyển tới loopback host).
const GUEST_GATEWAY_HOST: &str = "10.0.0.1";
const IO_BUFFER_BYTES: usize = 16 * 1024;
const ACCEPT_RETRY_DELAY: Duration = Duration::from_millis(50);

const REASON_REPLACED: &str = "Đã có viewer mới thay thế.";
const REASON_GUEST_GONE: &str = "Máy ảo đã ngắt kết nối màn hình.";
const REASON_TIMEOUT: &str = "Máy ảo chưa kết nối màn hình trong 60 giây.";

/// Script chạy bằng root trong guest: cài gói GUI nếu thiếu, dựng Xvfb `:1`
/// kèm openbox rồi lặp x11vnc reverse về cổng màn hình của host.
///
/// Chọn `-listen tcp` cho Xvfb: mỗi exec có `/tmp` riêng nên socket Unix
/// `/tmp/.X11-unix/X1` không dùng chung được; Xvfb vẫn nghe abstract socket
/// mặc định nên `DISPLAY=:1` hoạt động từ exec khác, và TCP 6001 trong guest
/// cho `DISPLAY=127.0.0.1:1` (ingress của nvx đã chặn nên chỉ trong guest).
#[must_use]
pub fn display_guest_script(width: u32, height: u32, screen_port: u16, existing_x: bool) -> String {
    let mut script = String::with_capacity(1800);
    if existing_x {
        // Phiên GUI đã dựng Xvfb `:1` + openbox: dùng chung màn hình X,
        // không cài gói và không dựng Xvfb thứ hai.
        let _ = write!(
            script,
            r#"set -u
export DISPLAY=:1
i=0
while [ "$i" -lt 40 ]; do
  if xdpyinfo -display :1 >/dev/null 2>&1; then
    break
  fi
  sleep 0.5
  i=$((i + 1))
done
"#
        );
    } else {
        let _ = write!(
            script,
            r#"set -u
# Màn hình máy ảo cần Xvfb + x11vnc + openbox; thiếu gói thì cài bằng apt
# (chỉ root trong guest mới cài được — nếu không root, thoát mã riêng).
if ! command -v Xvfb >/dev/null 2>&1 || ! command -v x11vnc >/dev/null 2>&1 || ! command -v openbox >/dev/null 2>&1; then
  if [ "$(id -u)" != "0" ]; then
    echo "Màn hình máy ảo cần root trong guest để cài xvfb, openbox, x11vnc." >&2
    exit {not_root}
  fi
  export DEBIAN_FRONTEND=noninteractive
  apt-get -o APT::Sandbox::User=root -q update || true
  apt-get -o APT::Sandbox::User=root -q install -y --no-install-recommends xvfb openbox x11vnc xterm xdotool || {{
    echo "Không cài được gói màn hình (xvfb, openbox, x11vnc) trong máy ảo." >&2
    exit {no_packages}
  }}
fi
export DISPLAY=:1
Xvfb :1 -screen 0 {width}x{height}x24 -listen tcp -ac >/tmp/xvfb.log 2>&1 &
sleep 1
openbox >/tmp/openbox.log 2>&1 &
sleep 1
"#,
            not_root = DISPLAY_SCRIPT_EXIT_NOT_ROOT,
            no_packages = DISPLAY_SCRIPT_EXIT_PACKAGES,
            width = width,
            height = height,
        );
    }
    let _ = write!(
        script,
        r#"while :; do
  x11vnc -display :1 -rfbport 0 -nopw -shared -connect_or_exit {gateway}:{port} -o /tmp/x11vnc.log
  sleep 1
done
"#,
        gateway = GUEST_GATEWAY_HOST,
        port = screen_port,
    );
    script
}

/// Thông tin trả về khi mở màn hình (`vm/display_open`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayOpen {
    pub ws_url: String,
    pub guest_connected: bool,
}

/// Trạng thái kết nối của relay màn hình một phiên.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DisplayStatus {
    pub guest_connected: bool,
    pub viewer_connected: bool,
}

/// Quản lý màn hình theo phiên VM. Listener TCP nhận reverse VNC được giữ
/// mở suốt đời phiên (từ lúc gắn VM tới khi cleanup) để cổng không bị chiếm.
#[derive(Default)]
pub struct DisplayHub {
    sessions: StdMutex<HashMap<String, Arc<DisplaySession>>>,
    wait_guest_timeout: Option<Duration>,
}

impl DisplayHub {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    fn with_wait_timeout(timeout: Duration) -> Self {
        Self {
            sessions: StdMutex::new(HashMap::new()),
            wait_guest_timeout: Some(timeout),
        }
    }

    fn lock_sessions(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<DisplaySession>>> {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn session(&self, session_id: &str) -> Option<Arc<DisplaySession>> {
        self.lock_sessions().get(session_id).cloned()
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
            inner: StdMutex::new(DisplayInner::default()),
            guest_id: AtomicU64::new(0),
            viewer_id: AtomicU64::new(0),
            next_guest_id: AtomicU64::new(0),
            next_viewer_id: AtomicU64::new(0),
            wait_guest_timeout: self
                .wait_guest_timeout
                .unwrap_or(DISPLAY_WAIT_GUEST_TIMEOUT),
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

    /// Bắt đầu WebSocket relay cho phiên (sinh token mới, bind cổng động
    /// loopback, chạy vòng nhận reverse VNC). Gọi lặp khi đang mở trả lại URL
    /// hiện tại. Lỗi trả về là thông điệp tiếng Việt sẵn sàng hiển thị.
    pub async fn open(&self, session_id: &str) -> Result<DisplayOpen, String> {
        let Some(session) = self.session(session_id) else {
            return Err("Phiên này không có màn hình máy ảo đang gắn.".to_string());
        };
        {
            let inner = session.lock();
            if let Some(ws) = inner.ws.as_ref() {
                return Ok(DisplayOpen {
                    ws_url: format!("ws://127.0.0.1:{}/?token={}", ws.port, ws.token),
                    guest_connected: session.guest_id.load(Ordering::Acquire) != 0,
                });
            }
        }
        let token =
            random_token().map_err(|error| format!("không sinh được token màn hình: {error}"))?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|error| format!("không mở được cổng WebSocket loopback: {error}"))?;
        let port = listener
            .local_addr()
            .map_err(|error| format!("không đọc được cổng WebSocket loopback: {error}"))?
            .port();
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
            token: token.clone(),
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
            ws_url: format!("ws://127.0.0.1:{port}/?token={token}"),
            guest_connected: session.guest_id.load(Ordering::Acquire) != 0,
        })
    }

    /// Đóng relay/WS và kết nối viewer/guest hiện tại nhưng vẫn giữ listener
    /// nhận reverse VNC của phiên để cổng không bị chiếm.
    pub async fn close(&self, session_id: &str) {
        if let Some(session) = self.session(session_id) {
            session.shutdown();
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
}

#[derive(Default)]
struct DisplayInner {
    ws: Option<WsServer>,
    accept_cancel: Option<CancellationToken>,
    accept_task: Option<tokio::task::JoinHandle<()>>,
    pending_guest: Option<GuestConn>,
    viewer: Option<ViewerSlot>,
}

struct WsServer {
    port: u16,
    token: String,
    shutdown: CancellationToken,
    task: tokio::task::JoinHandle<()>,
}

struct ViewerSlot {
    id: u64,
    cancel: CancellationToken,
    guest_tx: Option<oneshot::Sender<GuestConn>>,
}

struct DisplaySession {
    listener: Arc<TcpListener>,
    screen_port: u16,
    root_workload: bool,
    inner: StdMutex<DisplayInner>,
    guest_id: AtomicU64,
    viewer_id: AtomicU64,
    next_guest_id: AtomicU64,
    next_viewer_id: AtomicU64,
    wait_guest_timeout: Duration,
}

impl DisplaySession {
    fn lock(&self) -> std::sync::MutexGuard<'_, DisplayInner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn shutdown(&self) {
        let (ws, accept_cancel, accept_task, viewer, pending_guest) = {
            let mut inner = self.lock();
            (
                inner.ws.take(),
                inner.accept_cancel.take(),
                inner.accept_task.take(),
                inner.viewer.take(),
                inner.pending_guest.take(),
            )
        };
        self.guest_id.store(0, Ordering::Release);
        self.viewer_id.store(0, Ordering::Release);
        if let Some(cancel) = accept_cancel {
            cancel.cancel();
        }
        if let Some(task) = accept_task {
            task.abort();
        }
        if let Some(ws) = ws {
            ws.shutdown.cancel();
            ws.task.abort();
        }
        if let Some(viewer) = viewer {
            viewer.cancel.cancel();
            drop(viewer);
        }
        drop(pending_guest);
    }

    fn attach_guest(&self, guest: GuestConn) {
        let mut inner = self.lock();
        if let Some(slot) = inner.viewer.as_mut()
            && let Some(tx) = slot.guest_tx.take()
        {
            let old = inner.pending_guest.take();
            drop(inner);
            drop(old);
            let _ = tx.send(guest);
            return;
        }
        let old = inner.pending_guest.replace(guest);
        drop(inner);
        drop(old);
    }

    fn clear_viewer_slot(&self, viewer_id: u64) {
        let mut inner = self.lock();
        if inner
            .viewer
            .as_ref()
            .is_some_and(|slot| slot.id == viewer_id)
        {
            inner.viewer = None;
        }
    }

    fn expected_token(&self) -> Option<String> {
        self.lock().ws.as_ref().map(|ws| ws.token.clone())
    }
}

impl Drop for DisplaySession {
    fn drop(&mut self) {
        self.shutdown();
    }
}

enum ConnKind {
    Guest,
    Viewer,
}

/// Gỡ cờ kết nối khi stream đóng; so id để không xóa nhầm kết nối mới hơn.
struct ConnGuard {
    session: Arc<DisplaySession>,
    kind: ConnKind,
    id: u64,
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        let slot = match self.kind {
            ConnKind::Guest => &self.session.guest_id,
            ConnKind::Viewer => &self.session.viewer_id,
        };
        let _ = slot.compare_exchange(self.id, 0, Ordering::AcqRel, Ordering::Acquire);
    }
}

struct GuestConn {
    stream: TcpStream,
    _guard: ConnGuard,
}

async fn accept_loop(session: Arc<DisplaySession>, cancel: CancellationToken) {
    loop {
        let accepted = tokio::select! {
            () = cancel.cancelled() => break,
            accepted = session.listener.accept() => accepted,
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
        let id = session.next_guest_id.fetch_add(1, Ordering::Relaxed) + 1;
        session.guest_id.store(id, Ordering::Release);
        let guard = ConnGuard {
            session: Arc::clone(&session),
            kind: ConnKind::Guest,
            id,
        };
        session.attach_guest(GuestConn {
            stream,
            _guard: guard,
        });
    }
}

#[derive(Deserialize)]
struct WsQuery {
    token: Option<String>,
}

async fn ws_route(
    ws: WebSocketUpgrade,
    State(session): State<Arc<DisplaySession>>,
    Query(query): Query<WsQuery>,
) -> Response {
    let Some(provided) = query.token.as_deref() else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let Some(expected) = session.expected_token() else {
        return StatusCode::FORBIDDEN.into_response();
    };
    if !token_matches(&expected, provided) {
        return StatusCode::FORBIDDEN.into_response();
    }
    ws.on_upgrade(move |socket| run_viewer(socket, session))
}

async fn run_viewer(mut socket: WebSocket, session: Arc<DisplaySession>) {
    let viewer_id = session.next_viewer_id.fetch_add(1, Ordering::Relaxed) + 1;
    session.viewer_id.store(viewer_id, Ordering::Release);
    let _guard = ConnGuard {
        session: Arc::clone(&session),
        kind: ConnKind::Viewer,
        id: viewer_id,
    };
    let cancel = CancellationToken::new();
    let mut wait_rx: Option<oneshot::Receiver<GuestConn>> = None;
    let (old_viewer, direct_guest) = {
        let mut inner = session.lock();
        let old = inner.viewer.replace(ViewerSlot {
            id: viewer_id,
            cancel: cancel.clone(),
            guest_tx: None,
        });
        let guest = inner.pending_guest.take();
        if guest.is_none() {
            let (tx, rx) = oneshot::channel();
            if let Some(slot) = inner.viewer.as_mut()
                && slot.id == viewer_id
            {
                slot.guest_tx = Some(tx);
            }
            wait_rx = Some(rx);
        }
        (old, guest)
    };
    if let Some(old) = old_viewer {
        old.cancel.cancel();
    }
    let guest = match direct_guest {
        Some(guest) => guest,
        None => {
            let rx = wait_rx.expect("viewer chờ guest phải có kênh oneshot");
            let received = tokio::select! {
                () = cancel.cancelled() => None,
                result = tokio::time::timeout(session.wait_guest_timeout, rx) => match result {
                    Ok(Ok(guest)) => Some(guest),
                    _ => None,
                },
            };
            let Some(guest) = received else {
                let reason = if cancel.is_cancelled() {
                    REASON_REPLACED
                } else {
                    REASON_TIMEOUT
                };
                close_with_reason(&mut socket, close_code::AGAIN, reason).await;
                session.clear_viewer_slot(viewer_id);
                return;
            };
            guest
        }
    };
    let end = bridge(&mut socket, guest, &cancel).await;
    match end {
        BridgeEnd::ViewerClosed => {}
        BridgeEnd::Replaced => {
            close_with_reason(&mut socket, close_code::AWAY, REASON_REPLACED).await;
        }
        BridgeEnd::GuestGone => {
            close_with_reason(&mut socket, close_code::AWAY, REASON_GUEST_GONE).await;
        }
    }
    session.clear_viewer_slot(viewer_id);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BridgeEnd {
    ViewerClosed,
    Replaced,
    GuestGone,
}

async fn bridge(socket: &mut WebSocket, guest: GuestConn, cancel: &CancellationToken) -> BridgeEnd {
    let GuestConn { stream, _guard } = guest;
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (mut tcp_read, mut tcp_write) = stream.into_split();
    let mut buffer = vec![0u8; IO_BUFFER_BYTES];
    let end = tokio::select! {
        () = cancel.cancelled() => BridgeEnd::Replaced,
        result = async {
            loop {
                match tcp_read.read(&mut buffer).await {
                    Ok(0) | Err(_) => return BridgeEnd::GuestGone,
                    Ok(n) => {
                        let frame = Message::Binary(buffer[..n].to_vec().into());
                        if ws_tx.send(frame).await.is_err() {
                            return BridgeEnd::ViewerClosed;
                        }
                    }
                }
            }
        } => result,
        result = async {
            loop {
                match ws_rx.next().await {
                    Some(Ok(Message::Binary(bytes))) => {
                        if tcp_write.write_all(&bytes).await.is_err() {
                            return BridgeEnd::GuestGone;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => {
                        return BridgeEnd::ViewerClosed;
                    }
                    Some(Ok(Message::Text(_) | Message::Ping(_) | Message::Pong(_))) => {}
                }
            }
        } => result,
    };
    end
}

async fn close_with_reason(socket: &mut WebSocket, code: u16, reason: &str) {
    let frame = CloseFrame {
        code,
        reason: reason.to_string().into(),
    };
    let _ = socket.send(Message::Close(Some(frame))).await;
    let _ = socket.flush().await;
}

/// Token 32 byte ngẫu nhiên dạng hex thường (64 ký tự).
pub(crate) fn random_token() -> Result<String, getrandom::Error> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)?;
    let mut token = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        token.push(HEX[usize::from(byte >> 4)] as char);
        token.push(HEX[usize::from(byte & 0x0f)] as char);
    }
    Ok(token)
}

/// So sánh hằng thời gian cho token độ dài cố định (64 hex).
pub(crate) fn token_matches(expected: &str, provided: &str) -> bool {
    let expected = expected.as_bytes();
    let provided = provided.as_bytes();
    if expected.len() != provided.len() {
        return false;
    }
    let mut diff = 0u8;
    for (left, right) in expected.iter().zip(provided) {
        diff |= left ^ right;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::timeout;
    use tokio_tungstenite::connect_async;
    use tokio_tungstenite::tungstenite::Error as WsError;
    use tokio_tungstenite::tungstenite::Message as WsMessage;

    #[test]
    fn script_guest_kiem_tra_root_cai_goi_va_chay_reverse_vnc() {
        let script = display_guest_script(1024, 768, 45678, false);
        assert!(script.contains("id -u"), "{script}");
        assert!(script.contains(&format!("exit {DISPLAY_SCRIPT_EXIT_NOT_ROOT}")));
        assert!(script.contains("command -v Xvfb"));
        assert!(script.contains("command -v x11vnc"));
        assert!(script.contains("command -v openbox"));
        assert!(script.contains("apt-get -o APT::Sandbox::User=root -q update || true"));
        assert!(
            script.contains("install -y --no-install-recommends xvfb openbox x11vnc xterm xdotool")
        );
        assert!(script.contains("Xvfb :1 -screen 0 1024x768x24 -listen tcp"));
        assert!(script.contains("export DISPLAY=:1"));
        assert!(script.contains("openbox"));
        assert!(script.contains("while :; do"));
        assert!(script.contains(
            "x11vnc -display :1 -rfbport 0 -nopw -shared -connect_or_exit 10.0.0.1:45678 -o /tmp/x11vnc.log"
        ));
        assert!(script.contains("sleep 1"));
        assert!(script.contains(&format!("exit {DISPLAY_SCRIPT_EXIT_PACKAGES}")));
    }

    #[test]
    fn script_dung_chung_x_cua_phien_gui_khong_dung_xvfb_hay_cai_goi() {
        let script = display_guest_script(1024, 768, 45678, true);
        assert!(script.contains("xdpyinfo -display :1"), "{script}");
        assert!(script.contains("export DISPLAY=:1"), "{script}");
        assert!(
            script.contains("x11vnc -display :1 -rfbport 0 -nopw -shared -connect_or_exit 10.0.0.1:45678 -o /tmp/x11vnc.log"),
            "{script}"
        );
        assert!(!script.contains("apt-get"), "{script}");
        assert!(!script.contains("Xvfb :1"), "{script}");
        assert!(!script.contains("openbox >"), "{script}");
        assert!(!script.contains(&format!("exit {DISPLAY_SCRIPT_EXIT_NOT_ROOT}")));
    }

    #[test]
    fn token_so_sanh_dung_va_khac_deu_tu_choi() {
        let token = random_token().expect("token");
        assert_eq!(token.len(), 64);
        assert!(token.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert!(token_matches(&token, &token));
        let mut wrong = token.clone();
        wrong.replace_range(63..64, if token.ends_with('0') { "1" } else { "0" });
        assert!(!token_matches(&token, &wrong));
        assert!(!token_matches(&token, "ngắn"));
        assert!(!token_matches(&token, ""));
    }

    fn token_from_url(url: &str) -> &str {
        url.split("token=").nth(1).expect("token trong ws_url")
    }

    async fn wait_status<F>(hub: &DisplayHub, session_id: &str, check: F)
    where
        F: Fn(DisplayStatus) -> bool,
    {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            if check(hub.status(session_id)) {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "trạng thái relay không đạt: {:?}",
                hub.status(session_id)
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn relay_chuyen_byte_rfb_qua_websocket_va_tu_choi_token_sai() {
        let hub = DisplayHub::new();
        let screen_port = hub.bind_session("s1", None, true).await.expect("bind");
        let opened = hub.open("s1").await.expect("open");
        assert!(
            opened.ws_url.starts_with("ws://127.0.0.1:") && opened.ws_url.contains("/?token="),
            "{}",
            opened.ws_url
        );
        assert_eq!(token_from_url(&opened.ws_url).len(), 64);

        let port = opened
            .ws_url
            .trim_start_matches("ws://127.0.0.1:")
            .split('/')
            .next()
            .expect("cổng ws");
        let bad_url = format!("ws://127.0.0.1:{port}/?token=deadbeef");
        let rejected = connect_async(&bad_url)
            .await
            .expect_err("token sai phải bị từ chối");
        match rejected {
            WsError::Http(response) => assert_eq!(response.status().as_u16(), 403),
            other => panic!("mong đợi HTTP 403, nhận {other:?}"),
        }

        let mut guest = TcpStream::connect((Ipv4Addr::LOCALHOST, screen_port))
            .await
            .expect("guest nối listener màn hình");
        guest
            .write_all(b"RFB 003.008\n")
            .await
            .expect("guest gửi bản chào");
        wait_status(&hub, "s1", |status| status.guest_connected).await;

        let (mut ws, _) = connect_async(&opened.ws_url).await.expect("ws viewer");
        let first = timeout(Duration::from_secs(3), ws.next())
            .await
            .expect("hạn nhận RFB")
            .expect("ws cần message")
            .expect("message hợp lệ");
        match first {
            WsMessage::Binary(bytes) => assert_eq!(bytes.as_ref(), b"RFB 003.008\n"),
            other => panic!("mong đợi binary, nhận {other:?}"),
        }
        wait_status(&hub, "s1", |status| status.viewer_connected).await;

        ws.send(WsMessage::Binary(b"client-key".to_vec().into()))
            .await
            .expect("ws gửi ngược");
        let mut reply = [0u8; 10];
        timeout(Duration::from_secs(3), guest.read_exact(&mut reply))
            .await
            .expect("hạn nhận phản hồi")
            .expect("guest đọc phản hồi");
        assert_eq!(&reply, b"client-key");

        hub.close("s1").await;
        assert_eq!(hub.status("s1"), DisplayStatus::default());
        hub.unregister_session("s1").await;
    }

    #[tokio::test]
    async fn viewer_thu_hai_thay_viewer_cu_va_guest_noi_lai_duoc() {
        let hub = DisplayHub::new();
        let screen_port = hub.bind_session("s1", None, true).await.expect("bind");
        let opened = hub.open("s1").await.expect("open");

        let mut guest1 = TcpStream::connect((Ipv4Addr::LOCALHOST, screen_port))
            .await
            .expect("guest 1");
        guest1.write_all(b"RFB-1\n").await.expect("gửi 1");
        let (mut ws1, _) = connect_async(&opened.ws_url).await.expect("ws 1");
        let first = timeout(Duration::from_secs(3), ws1.next())
            .await
            .expect("hạn 1")
            .expect("msg 1")
            .expect("ok 1");
        assert!(matches!(first, WsMessage::Binary(bytes) if bytes.as_ref() == b"RFB-1\n"));

        let (mut ws2, _) = connect_async(&opened.ws_url).await.expect("ws 2");
        // Viewer cũ phải bị đóng (Close hoặc hết stream).
        let closed = timeout(Duration::from_secs(3), async {
            loop {
                match ws1.next().await {
                    None | Some(Err(_)) => break,
                    Some(Ok(WsMessage::Close(_))) => break,
                    Some(Ok(_)) => continue,
                }
            }
        })
        .await;
        assert!(
            closed.is_ok(),
            "viewer cũ phải được đóng khi viewer mới vào"
        );

        let mut guest2 = TcpStream::connect((Ipv4Addr::LOCALHOST, screen_port))
            .await
            .expect("guest 2 nối lại");
        guest2.write_all(b"RFB-2\n").await.expect("gửi 2");
        let second = timeout(Duration::from_secs(3), ws2.next())
            .await
            .expect("hạn 2")
            .expect("msg 2")
            .expect("ok 2");
        assert!(matches!(second, WsMessage::Binary(bytes) if bytes.as_ref() == b"RFB-2\n"));

        // Guest ngắt: viewer bị đóng kèm lý do, relay về trạng thái rỗng.
        drop(guest2);
        let close = timeout(Duration::from_secs(3), ws2.next())
            .await
            .expect("hạn đóng")
            .expect("có close");
        match close {
            Ok(WsMessage::Close(Some(frame))) => {
                assert_eq!(u16::from(frame.code), close_code::AWAY);
                assert_eq!(frame.reason.as_str(), REASON_GUEST_GONE);
            }
            other => panic!("mong đợi Close có lý do, nhận {other:?}"),
        }
        wait_status(&hub, "s1", |status| {
            !status.guest_connected && !status.viewer_connected
        })
        .await;

        hub.unregister_session("s1").await;
    }

    #[tokio::test]
    async fn viewer_cho_guest_qua_han_thi_dong_voi_ly_do() {
        let hub = DisplayHub::with_wait_timeout(Duration::from_millis(80));
        hub.bind_session("s1", None, true).await.expect("bind");
        let opened = hub.open("s1").await.expect("open");
        let (mut ws, _) = connect_async(&opened.ws_url).await.expect("ws");
        let close = timeout(Duration::from_secs(3), ws.next())
            .await
            .expect("hạn chờ close")
            .expect("có close");
        match close {
            Ok(WsMessage::Close(Some(frame))) => {
                assert_eq!(u16::from(frame.code), close_code::AGAIN);
                assert_eq!(frame.reason.as_str(), REASON_TIMEOUT);
            }
            other => panic!("mong đợi Close có lý do, nhận {other:?}"),
        }
        hub.unregister_session("s1").await;
    }
}
