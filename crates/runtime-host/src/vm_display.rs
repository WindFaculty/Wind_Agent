//! Màn hình máy ảo trực tiếp (G6 D2 + P7): x11vnc trong guest chỉ nghe
//! `127.0.0.1:5900`; tiến trình `windagent-guestd tunnel` nối ngược tới
//! listener loopback của phiên (cổng `VmSpec.screen_port`), gửi preface
//! `WAVNC1 <token>\n` để xác thực, rồi relay chuyển byte hai chiều giữa TCP
//! đó và WebSocket loopback cho noVNC trong app.
//!
//! Bảo mật: listener màn hình chỉ bind `127.0.0.1`; peer phải gửi đúng preface
//! trong [`DISPLAY_GUEST_PREFACE_TIMEOUT`] (so sánh hằng thời gian) và chỉ một
//! peer guest được nhận tại một thời điểm. Token guest sinh mới mỗi lần mở
//! relay (64 hex từ 32 byte ngẫu nhiên), truyền vào guest qua biến môi trường
//! dịch vụ và không được ghi log. WebSocket chỉ bind `127.0.0.1`, dùng vé một
//! lần (TTL [`DISPLAY_TICKET_TTL`]) sinh từ 32 byte ngẫu nhiên, so sánh hằng
//! thời gian; sai/thiếu/hết hạn trả 403. Quyền điều khiển (input lease) mặc
//! định thuộc agent; khi agent giữ, relay bỏ các thông điệp nhập RFB của
//! viewer (KeyEvent, PointerEvent, ClientCutText).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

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
use tokio::sync::{OwnedMutexGuard, oneshot};
use tokio_util::sync::CancellationToken;

/// Tên dịch vụ nền guest dùng cho `VmManager::start_service`.
pub const DISPLAY_SERVICE_NAME: &str = "display";
pub const DISPLAY_DEFAULT_WIDTH: u32 = 1280;
pub const DISPLAY_DEFAULT_HEIGHT: u32 = 720;
/// Mã thoát script guest khi thiếu gói và không phải root.
pub const DISPLAY_SCRIPT_EXIT_NOT_ROOT: i32 = 78;
/// Mã thoát script guest khi apt không cài được gói màn hình.
pub const DISPLAY_SCRIPT_EXIT_PACKAGES: i32 = 79;
/// Mã thoát script guest khi thiếu binary `windagent-guestd` trong share.
pub const DISPLAY_SCRIPT_EXIT_GUESTD: i32 = 80;
/// Hạn viewer chờ guest nối tới relay (`vm/display_open` trả về trước khi
/// x11vnc kịp cài gói/nối ngược).
pub const DISPLAY_WAIT_GUEST_TIMEOUT: Duration = Duration::from_secs(180);
/// Thời hạn của vé WebSocket một lần dùng.
pub const DISPLAY_TICKET_TTL: Duration = Duration::from_secs(30);
/// Hạn guest gửi xong dòng preface xác thực sau khi nối TCP tới listener.
pub const DISPLAY_GUEST_PREFACE_TIMEOUT: Duration = Duration::from_secs(5);
/// Lý do chặn `gui_act` khi người dùng giữ quyền điều khiển màn hình.
pub const HUMAN_CONTROLS_REASON: &str =
    "Người dùng đang giữ quyền điều khiển màn hình máy ảo; chờ họ trả quyền";

/// Gateway của mạng guest nhìn từ trong máy ảo (nvx chuyển tới loopback host).
const GUEST_GATEWAY_HOST: &str = "10.0.0.1";
/// Tiền tố dòng preface xác thực của tiến trình tunnel trong guest.
const GUEST_PREFACE_PREFIX: &str = "WAVNC1 ";
const GUEST_PREFACE_MAX_BYTES: usize = 128;
const IO_BUFFER_BYTES: usize = 16 * 1024;
const ACCEPT_RETRY_DELAY: Duration = Duration::from_millis(50);
/// Số peer tối đa được phép xác thực preface đồng thời.
const MAX_GUEST_AUTH_PENDING: u64 = 8;

const REASON_REPLACED: &str = "Đã có viewer mới thay thế.";
const REASON_GUEST_GONE: &str = "Máy ảo đã ngắt kết nối màn hình.";
const REASON_TIMEOUT: &str = "Máy ảo chưa kết nối màn hình trong 180 giây.";

/// Script chạy bằng root trong guest: cài gói GUI nếu thiếu, dựng Xvfb `:1`
/// kèm openbox, cho x11vnc chỉ nghe `127.0.0.1:5900` rồi lặp tunnel xác thực
/// về listener của host. Token nằm trong biến môi trường dịch vụ
/// (`WINDAGENT_DISPLAY_TOKEN`), không nằm trong script.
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
        r#"GUESTD="{work}/{bin}"
if [ ! -x "$GUESTD" ]; then
  echo "Thiếu binary windagent-guestd trong thư mục chia sẻ của máy ảo ($GUESTD)." >&2
  exit {no_guestd}
fi
x11vnc -display :1 -localhost -rfbport 5900 -nopw -forever -shared -o /tmp/x11vnc.log &
sleep 1
while :; do
  "$GUESTD" tunnel --connect {gateway}:{port} --target 127.0.0.1:5900
  sleep 1
done
"#,
        work = windagent_vm::saved::GUEST_WORK_TARGET,
        bin = windagent_guestd_proto::SHARE_BINARY_REL,
        no_guestd = DISPLAY_SCRIPT_EXIT_GUESTD,
        gateway = GUEST_GATEWAY_HOST,
        port = screen_port,
    );
    script
}

/// Script màn hình cho phiên trong máy ảo dùng chung: màn hình X `display`
/// (`:N`) riêng, x11vnc chỉ nghe loopback trong guest trên `vnc_port` riêng,
/// tunnel ngược về cổng inlet của AgentVm (`inlet_port`) với token trong env.
#[must_use]
pub fn display_guest_script_shared(
    width: u32,
    height: u32,
    display: &str,
    vnc_port: u16,
    inlet_port: u16,
    session_id: &str,
    existing_x: bool,
) -> String {
    let runtime_dir = format!("/agents/{session_id}/run");
    let log = format!("{runtime_dir}/display.log");
    let pid_file = format!("{runtime_dir}/display.pid");
    let guestd = format!(
        "{}/{}",
        windagent_vm::saved::GUEST_WORK_TARGET,
        windagent_guestd_proto::SHARE_BINARY_REL
    );
    let mut script = String::with_capacity(3_500);
    let _ = write!(
        script,
        r#"set -u
export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
mkdir -p {runtime_dir}
echo $$ > {pid_file}
exec >> {log} 2>&1
trap 'trap "" TERM INT HUP; kill -TERM 0 2>/dev/null; exit 143' TERM INT HUP
need=0
for c in Xvfb x11vnc openbox xdpyinfo xterm xdotool; do
  command -v "$c" >/dev/null 2>&1 || need=1
done
if [ "$need" = "1" ]; then
  export DEBIAN_FRONTEND=noninteractive
  apt-get -o APT::Sandbox::User=root -q update >/dev/null 2>&1 || true
  apt-get -o APT::Sandbox::User=root -q install -y --no-install-recommends xvfb openbox x11vnc xterm xdotool x11-utils || {{
    echo "Không cài được gói màn hình (xvfb, openbox, x11vnc) trong máy ảo." >&2
    exit {no_packages}
  }}
fi
export DISPLAY={display}
export LANG=C.UTF-8
export LC_ALL=C.UTF-8
export XDG_RUNTIME_DIR={runtime_dir}
export DBUS_SESSION_BUS_ADDRESS=unix:path={runtime_dir}/bus
wait_x() {{
  i=0
  while [ "$i" -lt 60 ]; do
    if xdpyinfo -display {display} >/dev/null 2>&1; then
      return 0
    fi
    sleep 0.5
    i=$((i + 1))
  done
  return 1
}}
"#,
        no_packages = DISPLAY_SCRIPT_EXIT_PACKAGES,
    );
    if existing_x {
        let _ = writeln!(script, "wait_x || true");
    }
    let _ = write!(
        script,
        r#"if ! xdpyinfo -display {display} >/dev/null 2>&1; then
  Xvfb {display} -screen 0 {width}x{height}x24 -listen tcp -ac >>{runtime_dir}/xvfb.log 2>&1 &
  sleep 1
  openbox >>{runtime_dir}/openbox.log 2>&1 &
  if ! wait_x; then
    echo "Xvfb không khởi động được màn hình X {display}" >&2
    exit {no_xvfb}
  fi
fi
GUESTD="{guestd}"
if [ ! -x "$GUESTD" ]; then
  echo "Thiếu binary windagent-guestd trong thư mục chia sẻ của máy ảo ($GUESTD)." >&2
  exit {no_guestd}
fi
x11vnc -display {display} -localhost -rfbport {vnc_port} -nopw -forever -shared -o {runtime_dir}/x11vnc.log &
sleep 1
while :; do
  "$GUESTD" tunnel --connect {gateway}:{inlet_port} --target 127.0.0.1:{vnc_port}
  sleep 1
done
"#,
        no_xvfb = DISPLAY_SCRIPT_EXIT_NOT_ROOT,
        no_guestd = DISPLAY_SCRIPT_EXIT_GUESTD,
        gateway = GUEST_GATEWAY_HOST,
    );
    script
}

/// Listener loopback của một AgentVm dùng chung nhận kết nối tunnel reverse
/// VNC từ các phiên và định tuyến theo token preface tới listener riêng của
/// phiên trong [`DisplayHub`]. Giữ cổng ổn định trong firewall của VM.
pub struct DisplayInlet {
    port: u16,
    cancel: CancellationToken,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl DisplayInlet {
    /// Bind cổng inlet loopback (ưu tiên `preferred` để giữ đúng cổng đã mở
    /// trong firewall sau khi host khởi động lại).
    pub async fn bind(hub: Arc<DisplayHub>, preferred: Option<u16>) -> std::io::Result<Arc<Self>> {
        let listener = match preferred.filter(|port| *port != 0) {
            Some(port) => match TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await {
                Ok(listener) => listener,
                Err(_) => TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?,
            },
            None => TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?,
        };
        let port = listener.local_addr()?.port();
        let cancel = CancellationToken::new();
        let cancel_bg = cancel.clone();
        let pending = Arc::new(AtomicU64::new(0));
        let task = tokio::spawn(async move {
            loop {
                let accepted = tokio::select! {
                    () = cancel_bg.cancelled() => break,
                    accepted = listener.accept() => accepted,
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
                let in_flight = pending.fetch_add(1, Ordering::AcqRel) + 1;
                if in_flight > MAX_GUEST_AUTH_PENDING {
                    pending.fetch_sub(1, Ordering::AcqRel);
                    continue;
                }
                let _ = stream.set_nodelay(true);
                let hub = Arc::clone(&hub);
                let pending = Arc::clone(&pending);
                let cancel_auth = cancel_bg.clone();
                tokio::spawn(async move {
                    hub.route_inlet_stream(stream, &cancel_auth).await;
                    pending.fetch_sub(1, Ordering::AcqRel);
                });
            }
        });
        Ok(Arc::new(Self {
            port,
            cancel,
            task: Some(task),
        }))
    }

    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }
}

impl Drop for DisplayInlet {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

/// Relay đang mở nhưng guest chưa nối và dịch vụ màn hình không chạy: relay
/// cũ đã hỏng, cần đóng để mở lại từ đầu (token guest mới, start dịch vụ).
#[must_use]
pub(crate) fn display_needs_reopen(
    was_open: bool,
    guest_connected: bool,
    service_running: bool,
) -> bool {
    was_open && !guest_connected && !service_running
}

/// Thông tin trả về khi mở màn hình (`vm/display_open`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayOpen {
    pub ws_url: String,
    pub guest_connected: bool,
    /// Token xác thực preface của guest; chỉ dùng để đặt biến môi trường
    /// dịch vụ, không trả ra RPC và không log.
    pub guest_token: String,
}

/// Trạng thái kết nối của relay màn hình một phiên.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DisplayStatus {
    pub guest_connected: bool,
    pub viewer_connected: bool,
}

/// Bên đang giữ quyền điều khiển màn hình (input lease) của phiên.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DisplayLeaseHolder {
    #[default]
    Agent,
    Human,
}

/// Quản lý màn hình theo phiên VM. Listener TCP nhận reverse VNC được giữ
/// mở suốt đời phiên (từ lúc gắn VM tới khi cleanup) để cổng không bị chiếm.
#[derive(Default)]
pub struct DisplayHub {
    sessions: StdMutex<HashMap<String, Arc<DisplaySession>>>,
    /// Khóa tuần tự hóa thao tác mở/đóng/đổi vé/lease theo từng phiên.
    ops: StdMutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    wait_guest_timeout: Option<Duration>,
    ticket_ttl: Option<Duration>,
    guest_preface_timeout: Option<Duration>,
}

impl DisplayHub {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    fn with_wait_timeout(timeout: Duration) -> Self {
        Self::with_limits(timeout, DISPLAY_TICKET_TTL, DISPLAY_GUEST_PREFACE_TIMEOUT)
    }

    #[cfg(test)]
    fn with_limits(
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

    fn lock_sessions(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<DisplaySession>>> {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn session(&self, session_id: &str) -> Option<Arc<DisplaySession>> {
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
    pub(crate) async fn open_locked(&self, session_id: &str) -> Result<DisplayOpen, String> {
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

    pub(crate) async fn close_locked(&self, session_id: &str) {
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

    pub(crate) fn set_lease_locked(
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

    fn same_session(&self, session_id: &str, session: &Arc<DisplaySession>) -> bool {
        self.session(session_id)
            .is_some_and(|current| Arc::ptr_eq(&current, session))
    }
}

#[derive(Default)]
struct DisplayInner {
    ws: Option<WsServer>,
    accept_cancel: Option<CancellationToken>,
    accept_task: Option<tokio::task::JoinHandle<()>>,
    pending_guest: Option<GuestConn>,
    viewer: Option<ViewerSlot>,
    guest_token: Option<String>,
    lease: DisplayLeaseHolder,
}

struct WsServer {
    port: u16,
    ticket: Option<ViewerTicket>,
    shutdown: CancellationToken,
    task: tokio::task::JoinHandle<()>,
}

struct ViewerTicket {
    value: String,
    expires_at: Instant,
    used: bool,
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
    network: StdMutex<windagent_vm::VmNetworkPreset>,
    inner: StdMutex<DisplayInner>,
    guest_id: AtomicU64,
    /// Id của peer guest đã xác thực và đang giữ suất kết nối.
    guest_claim: AtomicU64,
    /// Số peer đang xác thực preface đồng thời (giới hạn chống chiếm suất).
    auth_pending: AtomicU64,
    viewer_id: AtomicU64,
    next_guest_id: AtomicU64,
    next_viewer_id: AtomicU64,
    wait_guest_timeout: Duration,
    ticket_ttl: Duration,
    guest_preface_timeout: Duration,
}

impl DisplaySession {
    fn lock(&self) -> std::sync::MutexGuard<'_, DisplayInner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn shutdown(&self) {
        let (ws, accept_cancel, accept_task, viewer, pending_guest, guest_token) = {
            let mut inner = self.lock();
            inner.lease = DisplayLeaseHolder::Agent;
            (
                inner.ws.take(),
                inner.accept_cancel.take(),
                inner.accept_task.take(),
                inner.viewer.take(),
                inner.pending_guest.take(),
                inner.guest_token.take(),
            )
        };
        self.guest_id.store(0, Ordering::Release);
        self.guest_claim.store(0, Ordering::Release);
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
        drop(guest_token);
    }

    fn attach_guest(&self, guest: GuestConn) {
        let mut inner = self.lock();
        if inner.ws.is_none() {
            drop(inner);
            drop(guest);
            return;
        }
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

    fn consume_ticket(&self, provided: &str) -> bool {
        let mut inner = self.lock();
        let Some(ws) = inner.ws.as_mut() else {
            return false;
        };
        let Some(ticket) = ws.ticket.as_mut() else {
            return false;
        };
        let matched = token_matches(&ticket.value, provided);
        let valid = !ticket.used && Instant::now() <= ticket.expires_at;
        if matched && valid {
            ticket.used = true;
            true
        } else {
            false
        }
    }

    fn expected_guest_token(&self) -> Option<String> {
        self.lock().guest_token.clone()
    }

    fn lease(&self) -> DisplayLeaseHolder {
        self.lock().lease
    }

    fn set_lease(&self, holder: DisplayLeaseHolder) {
        self.lock().lease = holder;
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
        match self.kind {
            ConnKind::Guest => {
                let _ = self.session.guest_id.compare_exchange(
                    self.id,
                    0,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
                let _ = self.session.guest_claim.compare_exchange(
                    self.id,
                    0,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
            }
            ConnKind::Viewer => {
                let _ = self.session.viewer_id.compare_exchange(
                    self.id,
                    0,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
            }
        }
    }
}

struct GuestConn {
    stream: TcpStream,
    _guard: ConnGuard,
}

/// Gỡ đếm số peer đang xác thực khi tác vụ kết thúc (kể cả lỗi/hủy).
struct AuthGuard {
    session: Arc<DisplaySession>,
}

impl Drop for AuthGuard {
    fn drop(&mut self) {
        self.session.auth_pending.fetch_sub(1, Ordering::AcqRel);
    }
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
        let pending = session.auth_pending.fetch_add(1, Ordering::AcqRel) + 1;
        if pending > MAX_GUEST_AUTH_PENDING {
            session.auth_pending.fetch_sub(1, Ordering::AcqRel);
            // Quá nhiều peer đang chờ xác thực: đóng ngay, không giữ suất.
            continue;
        }
        let id = session.next_guest_id.fetch_add(1, Ordering::Relaxed) + 1;
        let session_auth = Arc::clone(&session);
        let cancel_auth = cancel.clone();
        tokio::spawn(async move {
            let _auth_guard = AuthGuard {
                session: Arc::clone(&session_auth),
            };
            let mut stream = stream;
            let authenticated = match session_auth.expected_guest_token() {
                Some(expected) => {
                    authenticate_guest(
                        &mut stream,
                        &expected,
                        session_auth.guest_preface_timeout,
                        &cancel_auth,
                    )
                    .await
                }
                None => false,
            };
            if !authenticated || cancel_auth.is_cancelled() {
                return;
            }
            if session_auth
                .guest_claim
                .compare_exchange(0, id, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                // Đã có guest khác xác thực xong và đang giữ suất: đóng peer mới.
                return;
            }
            let guard = ConnGuard {
                session: Arc::clone(&session_auth),
                kind: ConnKind::Guest,
                id,
            };
            session_auth.guest_id.store(id, Ordering::Release);
            session_auth.attach_guest(GuestConn {
                stream,
                _guard: guard,
            });
        });
    }
}

async fn authenticate_guest(
    stream: &mut TcpStream,
    expected: &str,
    timeout: Duration,
    cancel: &CancellationToken,
) -> bool {
    let read_preface = async {
        let mut line = Vec::new();
        loop {
            if line.len() >= GUEST_PREFACE_MAX_BYTES {
                return false;
            }
            let mut byte = [0u8; 1];
            match stream.read(&mut byte).await {
                Ok(0) | Err(_) => return false,
                Ok(_) => {}
            }
            if byte[0] == b'\n' {
                break;
            }
            line.push(byte[0]);
        }
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        let Ok(text) = std::str::from_utf8(&line) else {
            return false;
        };
        let Some(token) = text.strip_prefix(GUEST_PREFACE_PREFIX) else {
            return false;
        };
        token_matches(expected, token)
    };
    tokio::select! {
        () = cancel.cancelled() => false,
        ok = tokio::time::timeout(timeout, read_preface) => matches!(ok, Ok(true)),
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
    if !session.consume_ticket(provided) {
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
    let end = bridge(&mut socket, guest, &cancel, &session).await;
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

async fn bridge(
    socket: &mut WebSocket,
    guest: GuestConn,
    cancel: &CancellationToken,
    session: &DisplaySession,
) -> BridgeEnd {
    let GuestConn { stream, _guard } = guest;
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (mut tcp_read, mut tcp_write) = stream.into_split();
    let mut buffer = vec![0u8; IO_BUFFER_BYTES];
    let mut filter = RfbClientFilter::default();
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
                        let allow_input = session.lease() == DisplayLeaseHolder::Human;
                        match filter.push(&bytes, allow_input) {
                            Ok(filtered) => {
                                if !filtered.is_empty()
                                    && tcp_write.write_all(&filtered).await.is_err()
                                {
                                    return BridgeEnd::GuestGone;
                                }
                            }
                            // Dòng RFB hỏng/không nhận dạng được: đóng cả hai phía
                            // thay vì chuyển tiếp byte không kiểm soát.
                            Err(()) => return BridgeEnd::ViewerClosed,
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

/// Bộ lọc luồng RFB client→server: kiểm nội dung 14 byte bắt tay
/// (12 byte ProtocolVersion phải là `RFB 003.008\n` hoặc `RFB 003.007\n`,
/// byte 13 phải chọn security None (`1`), byte 14 là ClientInit shared flag),
/// sai bất kỳ byte nào thì đóng kết nối bất kể lease; sau đó phân tích thông
/// điệp theo loại (0, 2, 3, 4, 5, 6) kể cả khi bị cắt giữa các frame
/// WebSocket. Khi agent giữ quyền điều khiển, bỏ KeyEvent (4), PointerEvent
/// (5), ClientCutText (6); vẫn chuyển SetPixelFormat (0), SetEncodings (2),
/// FramebufferUpdateRequest (3). Khi người dùng giữ quyền, mọi thông điệp
/// được chuyển nguyên vẹn (trừ bắt tay hỏng vẫn bị từ chối).
#[derive(Debug, Clone)]
struct RfbClientFilter {
    handshake: Vec<u8>,
    header: Vec<u8>,
    body_left: usize,
    forward_body: bool,
    desynced: bool,
}

const RFB_HANDSHAKE_BYTES: usize = 14;
const RFB_PROTOCOL_VERSIONS: [&[u8; 12]; 2] = [b"RFB 003.008\n", b"RFB 003.007\n"];
const RFB_SECURITY_NONE: u8 = 1;

impl Default for RfbClientFilter {
    fn default() -> Self {
        Self {
            handshake: Vec::new(),
            header: Vec::new(),
            body_left: 0,
            forward_body: true,
            desynced: false,
        }
    }
}

impl RfbClientFilter {
    fn push(&mut self, bytes: &[u8], allow_input: bool) -> Result<Vec<u8>, ()> {
        let mut out = Vec::with_capacity(bytes.len());
        let mut index = 0;
        while index < bytes.len() {
            if self.handshake.len() < RFB_HANDSHAKE_BYTES {
                let position = self.handshake.len();
                let byte = bytes[index];
                let valid = match position {
                    0..12 => RFB_PROTOCOL_VERSIONS
                        .iter()
                        .any(|version| version[position] == byte),
                    12 => byte == RFB_SECURITY_NONE,
                    // Byte 14 là ClientInit (shared flag): chuyển tiếp nguyên vẹn.
                    _ => true,
                };
                if !valid {
                    return Err(());
                }
                // Bắt tay RFB là tương tác (client gửi version rồi chờ server
                // trả danh sách security): chuyển tiếp ngay từng byte đã kiểm,
                // không gom đủ 14 byte. Byte sai bị từ chối trước khi đi tiếp.
                self.handshake.push(byte);
                out.push(byte);
                index += 1;
                continue;
            }
            if self.desynced {
                if allow_input {
                    out.extend_from_slice(&bytes[index..]);
                    return Ok(out);
                }
                // Ở chế độ chỉ xem không thể biết ranh giới thông điệp lạ:
                // đóng kết nối (fail closed) thay vì để lọt input.
                return Err(());
            }
            if self.body_left > 0 {
                let take = self.body_left.min(bytes.len() - index);
                if self.forward_body {
                    out.extend_from_slice(&bytes[index..index + take]);
                }
                index += take;
                self.body_left -= take;
                continue;
            }
            if self.header.is_empty() {
                let msg_type = bytes[index];
                if !matches!(msg_type, 0 | 2 | 3 | 4 | 5 | 6) {
                    if allow_input {
                        out.extend_from_slice(&bytes[index..]);
                        self.desynced = true;
                        return Ok(out);
                    }
                    return Err(());
                }
            }
            let expected_header = match self.header.first() {
                None => match bytes[index] {
                    0 => 20,
                    2 => 4,
                    3 => 10,
                    4 => 8,
                    5 => 6,
                    6 => 8,
                    _ => return Err(()),
                },
                Some(0) => 20,
                Some(2) => 4,
                Some(3) => 10,
                Some(4) => 8,
                Some(5) => 6,
                Some(6) => 8,
                Some(_) => return Err(()),
            };
            let take = (expected_header - self.header.len()).min(bytes.len() - index);
            self.header.extend_from_slice(&bytes[index..index + take]);
            index += take;
            if self.header.len() < expected_header {
                continue;
            }
            let msg_type = self.header[0];
            self.forward_body = match msg_type {
                0 | 2 | 3 => true,
                4..=6 => allow_input,
                _ => return Err(()),
            };
            let body_len = match msg_type {
                2 => {
                    let count = u16::from_be_bytes([
                        *self.header.get(2).ok_or(())?,
                        *self.header.get(3).ok_or(())?,
                    ]);
                    usize::from(count) * 4
                }
                6 => {
                    let bytes = [
                        *self.header.get(4).ok_or(())?,
                        *self.header.get(5).ok_or(())?,
                        *self.header.get(6).ok_or(())?,
                        *self.header.get(7).ok_or(())?,
                    ];
                    usize::try_from(u32::from_be_bytes(bytes)).map_err(|_| ())?
                }
                _ => 0,
            };
            if self.forward_body {
                out.extend_from_slice(&self.header);
            }
            self.header.clear();
            self.body_left = body_len;
        }
        Ok(out)
    }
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
    fn script_guest_kiem_tra_root_cai_goi_va_tunnel_reverse() {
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
        assert!(
            script.contains("x11vnc -display :1 -localhost -rfbport 5900 -nopw -forever -shared"),
            "{script}"
        );
        assert!(
            script.contains("\"$GUESTD\" tunnel --connect 10.0.0.1:45678 --target 127.0.0.1:5900"),
            "{script}"
        );
        assert!(
            script.contains("/work/.windagent/bin/windagent-guestd"),
            "{script}"
        );
        assert!(script.contains(&format!("exit {DISPLAY_SCRIPT_EXIT_GUESTD}")));
        assert!(script.contains("sleep 1"));
        assert!(script.contains(&format!("exit {DISPLAY_SCRIPT_EXIT_PACKAGES}")));
    }

    #[test]
    fn script_dung_chung_x_cua_phien_gui_khong_dung_xvfb_hay_cai_goi() {
        let script = display_guest_script(1024, 768, 45678, true);
        assert!(script.contains("xdpyinfo -display :1"), "{script}");
        assert!(script.contains("export DISPLAY=:1"), "{script}");
        assert!(
            script.contains(
                "x11vnc -display :1 -localhost -rfbport 5900 -nopw -forever -shared -o /tmp/x11vnc.log"
            ),
            "{script}"
        );
        assert!(
            script.contains("\"$GUESTD\" tunnel --connect 10.0.0.1:45678 --target 127.0.0.1:5900"),
            "{script}"
        );
        assert!(!script.contains("apt-get"), "{script}");
        assert!(!script.contains("Xvfb :1"), "{script}");
        assert!(!script.contains("openbox >"), "{script}");
        assert!(!script.contains(&format!("exit {DISPLAY_SCRIPT_EXIT_NOT_ROOT}")));
    }

    #[test]
    fn script_man_hinh_dung_chung_dung_display_cong_vnc_va_inlet_rieng() {
        let script = display_guest_script_shared(1024, 768, ":5", 5905, 45678, "sess-a", false);
        for expected in [
            "mkdir -p /agents/sess-a/run",
            "echo $$ > /agents/sess-a/run/display.pid",
            "exec >> /agents/sess-a/run/display.log 2>&1",
            "export DISPLAY=:5",
            "Xvfb :5 -screen 0 1024x768x24 -listen tcp",
            "x11vnc -display :5 -localhost -rfbport 5905",
            "\"$GUESTD\" tunnel --connect 10.0.0.1:45678 --target 127.0.0.1:5905",
        ] {
            assert!(
                script.contains(expected),
                "script thiếu {expected}: {script}"
            );
        }
        let existing = display_guest_script_shared(1024, 768, ":5", 5905, 45678, "sess-a", true);
        assert!(existing.contains("wait_x"), "{existing}");
    }

    #[tokio::test]
    async fn inlet_dinh_tuyen_preface_token_toi_dung_listener_cua_phien() {
        let hub = Arc::new(DisplayHub::new());
        hub.bind_session("s1", None, true).await.expect("bind s1");
        hub.bind_session("s2", None, true).await.expect("bind s2");
        let opened1 = hub.open("s1").await.expect("open s1");
        let opened2 = hub.open("s2").await.expect("open s2");
        let inlet = DisplayInlet::bind(Arc::clone(&hub), None)
            .await
            .expect("bind inlet");

        let mut wrong = TcpStream::connect((Ipv4Addr::LOCALHOST, inlet.port()))
            .await
            .expect("connect inlet");
        wrong
            .write_all(b"WAVNC1 token-sai\n")
            .await
            .expect("write wrong preface");
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(!hub.status("s1").guest_connected);
        assert!(!hub.status("s2").guest_connected);

        let mut guest = TcpStream::connect((Ipv4Addr::LOCALHOST, inlet.port()))
            .await
            .expect("connect inlet");
        guest
            .write_all(format!("WAVNC1 {}\n", opened1.guest_token).as_bytes())
            .await
            .expect("write preface s1");
        wait_status(&hub, "s1", |status| status.guest_connected).await;
        assert!(!hub.status("s2").guest_connected);
        assert_eq!(opened2.guest_token.len(), 64);
        drop(inlet);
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

    fn ws_port(url: &str) -> &str {
        url.trim_start_matches("ws://127.0.0.1:")
            .split('/')
            .next()
            .expect("cổng ws")
    }

    async fn connect_guest(port: u16, token: &str) -> TcpStream {
        let mut guest = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .expect("guest nối listener màn hình");
        guest
            .write_all(format!("WAVNC1 {token}\n").as_bytes())
            .await
            .expect("guest gửi preface");
        guest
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
    async fn relay_chuyen_byte_rfb_qua_websocket_va_tu_choi_ve_sai() {
        let hub = DisplayHub::new();
        let screen_port = hub.bind_session("s1", None, true).await.expect("bind");
        let opened = hub.open("s1").await.expect("open");
        assert!(
            opened.ws_url.starts_with("ws://127.0.0.1:") && opened.ws_url.contains("/?token="),
            "{}",
            opened.ws_url
        );
        assert_eq!(token_from_url(&opened.ws_url).len(), 64);
        assert_eq!(opened.guest_token.len(), 64);

        let port = ws_port(&opened.ws_url);
        let bad_url = format!("ws://127.0.0.1:{port}/?token=deadbeef");
        let rejected = connect_async(&bad_url)
            .await
            .expect_err("vé sai phải bị từ chối");
        match rejected {
            WsError::Http(response) => assert_eq!(response.status().as_u16(), 403),
            other => panic!("mong đợi HTTP 403, nhận {other:?}"),
        }

        let mut guest = connect_guest(screen_port, &opened.guest_token).await;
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

        // Người dùng giữ quyền điều khiển: luồng RFB hợp lệ đi nguyên vẹn.
        hub.set_lease("s1", DisplayLeaseHolder::Human)
            .await
            .expect("lease human");
        let payload = concat(&[&rfb_handshake(), &key_event()]);
        ws.send(WsMessage::Binary(payload.clone().into()))
            .await
            .expect("ws gửi ngược");
        let mut reply = vec![0u8; payload.len()];
        timeout(Duration::from_secs(3), guest.read_exact(&mut reply))
            .await
            .expect("hạn nhận phản hồi")
            .expect("guest đọc phản hồi");
        assert_eq!(reply, payload);

        hub.close("s1").await;
        assert_eq!(hub.status("s1"), DisplayStatus::default());
        hub.unregister_session("s1").await;
    }

    #[tokio::test]
    async fn viewer_thu_hai_thay_viewer_cu_va_guest_noi_lai_duoc() {
        let hub = DisplayHub::new();
        let screen_port = hub.bind_session("s1", None, true).await.expect("bind");
        let opened = hub.open("s1").await.expect("open");

        let mut guest1 = connect_guest(screen_port, &opened.guest_token).await;
        guest1.write_all(b"RFB-1\n").await.expect("gửi 1");
        let (mut ws1, _) = connect_async(&opened.ws_url).await.expect("ws 1");
        let first = timeout(Duration::from_secs(3), ws1.next())
            .await
            .expect("hạn 1")
            .expect("msg 1")
            .expect("ok 1");
        assert!(matches!(first, WsMessage::Binary(bytes) if bytes.as_ref() == b"RFB-1\n"));

        let second_url = hub.ticket("s1").await.expect("vé mới");
        let (mut ws2, _) = connect_async(&second_url).await.expect("ws 2");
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
        wait_status(&hub, "s1", |status| !status.guest_connected).await;

        let mut guest2 = connect_guest(screen_port, &opened.guest_token).await;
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

    #[tokio::test]
    async fn preface_sai_hoac_cham_bi_dong_con_preface_dung_duoc_nhan() {
        let hub = DisplayHub::with_limits(
            Duration::from_secs(1),
            DISPLAY_TICKET_TTL,
            Duration::from_millis(100),
        );
        let screen_port = hub.bind_session("s1", None, true).await.expect("bind");
        let opened = hub.open("s1").await.expect("open");

        let mut wrong = TcpStream::connect((Ipv4Addr::LOCALHOST, screen_port))
            .await
            .expect("kết nối sai");
        wrong
            .write_all(b"WAVNC1 sai-token\n")
            .await
            .expect("gửi preface sai");
        let mut byte = [0u8; 1];
        let read = timeout(Duration::from_secs(2), wrong.read(&mut byte))
            .await
            .expect("hạn đọc")
            .expect("đọc được");
        assert_eq!(read, 0, "preface sai phải bị đóng");
        wait_status(&hub, "s1", |status| !status.guest_connected).await;

        // Peer chậm: không gửi preface trong hạn thì bị đóng.
        let mut slow = TcpStream::connect((Ipv4Addr::LOCALHOST, screen_port))
            .await
            .expect("kết nối chậm");
        let read = timeout(Duration::from_secs(2), slow.read(&mut byte))
            .await
            .expect("hạn đọc slow")
            .expect("đọc slow");
        assert_eq!(read, 0, "peer chậm phải bị đóng");
        wait_status(&hub, "s1", |status| !status.guest_connected).await;

        // Sau hai peer lỗi, preface đúng vẫn được nhận.
        let _guest = connect_guest(screen_port, &opened.guest_token).await;
        wait_status(&hub, "s1", |status| status.guest_connected).await;
        hub.unregister_session("s1").await;
    }

    #[tokio::test]
    async fn peer_guest_thu_hai_bi_tu_choi_cho_toi_khi_peer_dau_ngat() {
        let hub = DisplayHub::new();
        let screen_port = hub.bind_session("s1", None, true).await.expect("bind");
        let opened = hub.open("s1").await.expect("open");
        let (mut ws, _) = connect_async(&opened.ws_url).await.expect("ws");
        wait_status(&hub, "s1", |status| status.viewer_connected).await;
        let guest1 = connect_guest(screen_port, &opened.guest_token).await;
        wait_status(&hub, "s1", |status| status.guest_connected).await;

        let mut guest2 = connect_guest(screen_port, &opened.guest_token).await;
        let mut byte = [0u8; 1];
        let read = timeout(Duration::from_secs(2), guest2.read(&mut byte))
            .await
            .expect("hạn đọc peer 2");
        match read {
            Ok(0) | Err(_) => {}
            Ok(n) => panic!("peer guest thứ hai phải bị đóng, nhận {n} byte"),
        }
        assert!(hub.status("s1").guest_connected, "peer đầu vẫn giữ kết nối");

        drop(guest1);
        wait_status(&hub, "s1", |status| !status.guest_connected).await;
        let _guest3 = connect_guest(screen_port, &opened.guest_token).await;
        wait_status(&hub, "s1", |status| status.guest_connected).await;
        let _ = ws.close(None).await;
        hub.unregister_session("s1").await;
    }

    #[tokio::test]
    async fn peer_guest_thu_hai_bi_tu_choi_ke_ca_khi_peer_dau_chua_gan_viewer() {
        let hub = DisplayHub::new();
        let screen_port = hub.bind_session("s1", None, true).await.expect("bind");
        let opened = hub.open("s1").await.expect("open");
        let _guest1 = connect_guest(screen_port, &opened.guest_token).await;
        wait_status(&hub, "s1", |status| status.guest_connected).await;

        let mut guest2 = connect_guest(screen_port, &opened.guest_token).await;
        let mut byte = [0u8; 1];
        let read = timeout(Duration::from_secs(2), guest2.read(&mut byte))
            .await
            .expect("hạn đọc peer 2");
        match read {
            Ok(0) | Err(_) => {}
            Ok(n) => panic!("peer guest thứ hai phải bị đóng, nhận {n} byte"),
        }
        assert!(hub.status("s1").guest_connected, "peer đầu vẫn giữ kết nối");
        hub.unregister_session("s1").await;
    }

    #[tokio::test]
    async fn ve_chi_dung_mot_lan_het_han_va_xin_ve_moi_qua_ticket() {
        let hub = DisplayHub::with_limits(
            Duration::from_secs(1),
            Duration::from_millis(120),
            DISPLAY_GUEST_PREFACE_TIMEOUT,
        );
        hub.bind_session("s1", None, true).await.expect("bind");
        let opened = hub.open("s1").await.expect("open");

        let (mut ws, _) = connect_async(&opened.ws_url)
            .await
            .expect("vé đầu dùng được");
        let _ = ws.close(None).await;
        // Vé đã dùng: nối lại bằng URL cũ bị từ chối 403.
        let reused = connect_async(&opened.ws_url).await.expect_err("vé một lần");
        match reused {
            WsError::Http(response) => assert_eq!(response.status().as_u16(), 403),
            other => panic!("mong đợi 403, nhận {other:?}"),
        }
        // Xin vé mới qua RPC tương ứng: dùng được một lần.
        let fresh = hub.ticket("s1").await.expect("ticket");
        assert_ne!(fresh, opened.ws_url);
        let (mut ws2, _) = connect_async(&fresh).await.expect("vé mới dùng được");
        let _ = ws2.close(None).await;
        // Vé hết hạn: bị từ chối.
        let expiring = hub.ticket("s1").await.expect("ticket 2");
        tokio::time::sleep(Duration::from_millis(160)).await;
        let expired = connect_async(&expiring).await.expect_err("vé hết hạn");
        match expired {
            WsError::Http(response) => assert_eq!(response.status().as_u16(), 403),
            other => panic!("mong đợi 403, nhận {other:?}"),
        }
        hub.unregister_session("s1").await;
    }

    #[tokio::test]
    async fn loc_rfb_theo_lease_bo_nhap_khi_agent_giu_va_cho_qua_khi_nguoi_giu() {
        let hub = DisplayHub::new();
        let screen_port = hub.bind_session("s1", None, true).await.expect("bind");
        let opened = hub.open("s1").await.expect("open");
        let mut guest = connect_guest(screen_port, &opened.guest_token).await;
        guest.write_all(b"RFB 003.008\n").await.expect("banner");
        wait_status(&hub, "s1", |status| status.guest_connected).await;
        let (mut ws, _) = connect_async(&opened.ws_url).await.expect("ws");
        let _ = timeout(Duration::from_secs(2), ws.next())
            .await
            .expect("hạn banner")
            .expect("banner");
        wait_status(&hub, "s1", |status| status.viewer_connected).await;

        let handshake = rfb_handshake();
        let allowed = concat(&[
            &handshake,
            &set_pixel_format(),
            &set_encodings(&[0, 1]),
            &framebuffer_request(),
        ]);
        let key = key_event();
        let pointer = pointer_event();
        let cut = client_cut_text(b"hello");
        let mut stream = allowed.clone();
        stream.extend_from_slice(&key);
        stream.extend_from_slice(&pointer);
        stream.extend_from_slice(&cut);
        // Gửi mép đầu thông điệp bị cắt giữa hai frame WS.
        let mid = allowed.len() + 3;
        ws.send(WsMessage::Binary(stream[..mid].to_vec().into()))
            .await
            .expect("ws nửa đầu");
        ws.send(WsMessage::Binary(stream[mid..].to_vec().into()))
            .await
            .expect("ws nửa sau");

        let mut got = vec![0u8; allowed.len()];
        timeout(Duration::from_secs(2), guest.read_exact(&mut got))
            .await
            .expect("hạn nhận allowed")
            .expect("guest nhận allowed");
        assert_eq!(
            got, allowed,
            "chỉ SetPixelFormat/Encodings/FBUR/Handshake đi qua"
        );
        let mut leak = [0u8; 1];
        assert!(
            timeout(Duration::from_millis(120), guest.read(&mut leak))
                .await
                .is_err(),
            "KeyEvent/Pointer/CutText phải bị bỏ khi agent giữ quyền"
        );

        // Đổi sang người dùng giữ quyền: KeyEvent đi qua (kể cả cắt giữa frame).
        hub.set_lease("s1", DisplayLeaseHolder::Human)
            .await
            .expect("human");
        ws.send(WsMessage::Binary(key[..4].to_vec().into()))
            .await
            .expect("ws key nửa đầu");
        ws.send(WsMessage::Binary(key[4..].to_vec().into()))
            .await
            .expect("ws key nửa sau");
        let mut got_key = vec![0u8; key.len()];
        timeout(Duration::from_secs(2), guest.read_exact(&mut got_key))
            .await
            .expect("hạn nhận key")
            .expect("guest nhận key");
        assert_eq!(got_key, key);
        hub.unregister_session("s1").await;
    }

    #[test]
    fn rfb_filter_xu_ly_tung_phan_va_ca_hai_che_do_quyen() {
        let handshake = rfb_handshake();
        let allowed = concat(&[
            &handshake,
            &set_pixel_format(),
            &set_encodings(&[0, 1]),
            &framebuffer_request(),
        ]);
        let key = key_event();
        let pointer = pointer_event();
        let cut = client_cut_text(b"abc");
        let mut all = allowed.clone();
        all.extend_from_slice(&key);
        all.extend_from_slice(&pointer);
        all.extend_from_slice(&cut);

        // Agent giữ quyền: chỉ nhóm cho phép; cắt vụn mọi vị trí.
        let mut filter = RfbClientFilter::default();
        let mut out = Vec::new();
        for chunk in all.chunks(3) {
            out.extend_from_slice(&filter.push(chunk, false).expect("hợp lệ"));
        }
        assert_eq!(out, allowed);

        // Người dùng giữ quyền: toàn bộ luồng đi nguyên vẹn.
        let mut filter = RfbClientFilter::default();
        let mut out = Vec::new();
        for chunk in all.chunks(5) {
            out.extend_from_slice(&filter.push(chunk, true).expect("hợp lệ"));
        }
        assert_eq!(out, all);

        // Loại thông điệp lạ: agent giữ quyền fail closed; người dùng vẫn qua.
        let mut filter = RfbClientFilter::default();
        let out = filter.push(&handshake, false).expect("handshake hợp lệ");
        assert_eq!(out, handshake);
        assert!(filter.push(&[99, 0], false).is_err());
        let mut filter = RfbClientFilter::default();
        let enable = [handshake.as_slice(), &[150, 0, 0, 0]].concat();
        let out = filter.push(&enable, true).expect("người dùng giữ quyền");
        assert_eq!(out, enable);
    }

    fn rfb_handshake() -> Vec<u8> {
        let mut bytes = b"RFB 003.008\n".to_vec();
        bytes.push(1); // chọn security None
        bytes.push(1); // ClientInit shared
        bytes
    }

    fn set_pixel_format() -> Vec<u8> {
        let mut msg = vec![0u8; 20];
        msg[4] = 32;
        msg
    }

    fn set_encodings(encodings: &[u32]) -> Vec<u8> {
        let mut msg = vec![2u8, 0];
        msg.extend_from_slice(&u16::try_from(encodings.len()).expect("count").to_be_bytes());
        for encoding in encodings {
            msg.extend_from_slice(&encoding.to_be_bytes());
        }
        msg
    }

    fn framebuffer_request() -> Vec<u8> {
        vec![3, 0, 0, 0, 0, 0, 0x05, 0x00, 0x02, 0xd0]
    }

    fn key_event() -> Vec<u8> {
        vec![4, 0, 0, 0, 0, 0, 0, 0x61]
    }

    fn pointer_event() -> Vec<u8> {
        vec![5, 0, 10, 20, 0, 0]
    }

    fn client_cut_text(text: &[u8]) -> Vec<u8> {
        let mut msg = vec![6, 0, 0, 0];
        msg.extend_from_slice(&u32::try_from(text.len()).expect("len").to_be_bytes());
        msg.extend_from_slice(text);
        msg
    }

    fn concat(parts: &[&[u8]]) -> Vec<u8> {
        let mut out = Vec::new();
        for part in parts {
            out.extend_from_slice(part);
        }
        out
    }

    #[tokio::test]
    async fn lease_agent_mac_dinh_va_ve_agent_khi_dong_hoac_go_phien() {
        let hub = DisplayHub::new();
        hub.bind_session("s1", None, true).await.expect("bind");
        assert_eq!(
            hub.network("s1"),
            Some(windagent_vm::VmNetworkPreset::Default)
        );
        hub.set_network("s1", windagent_vm::VmNetworkPreset::Offline);
        assert_eq!(
            hub.network("s1"),
            Some(windagent_vm::VmNetworkPreset::Offline)
        );
        assert_eq!(hub.lease("s1"), DisplayLeaseHolder::Agent);
        // Màn hình chưa mở: giành quyền bị từ chối, trả quyền về agent vẫn Ok.
        assert_eq!(
            hub.set_lease("s1", DisplayLeaseHolder::Human)
                .await
                .expect_err("màn hình chưa mở"),
            "Màn hình máy ảo chưa mở."
        );
        assert_eq!(
            hub.set_lease("s1", DisplayLeaseHolder::Agent)
                .await
                .expect("agent idempotent"),
            DisplayLeaseHolder::Agent
        );
        hub.open("s1").await.expect("open");
        assert_eq!(
            hub.set_lease("s1", DisplayLeaseHolder::Human)
                .await
                .expect("set"),
            DisplayLeaseHolder::Human
        );
        assert_eq!(hub.lease("s1"), DisplayLeaseHolder::Human);
        hub.close("s1").await;
        assert_eq!(hub.lease("s1"), DisplayLeaseHolder::Agent);
        assert!(
            hub.set_lease("s1", DisplayLeaseHolder::Human)
                .await
                .is_err(),
            "đã đóng màn hình thì không giành quyền được"
        );
        assert_eq!(
            hub.set_lease("s1", DisplayLeaseHolder::Agent)
                .await
                .expect("trả quyền khi đã đóng vẫn Ok"),
            DisplayLeaseHolder::Agent
        );

        hub.open("s1").await.expect("open 2");
        hub.set_lease("s1", DisplayLeaseHolder::Human)
            .await
            .expect("set 2");
        hub.unregister_session("s1").await;
        assert_eq!(hub.lease("s1"), DisplayLeaseHolder::Agent);
        assert!(
            hub.set_lease("s1", DisplayLeaseHolder::Human)
                .await
                .is_err()
        );
        assert!(
            hub.set_lease("s1", DisplayLeaseHolder::Agent)
                .await
                .is_err()
        );
        assert!(hub.ticket("s1").await.is_err());
    }

    #[test]
    fn rfb_filter_kiem_noi_dung_bat_tay_va_tu_choi_cai_khong_hop_le() {
        // Bắt tay tương tác: 12 byte version phải đi ngay, không chờ đủ 14 byte.
        let mut interactive = RfbClientFilter::default();
        assert_eq!(
            interactive.push(b"RFB 003.008\n", false).expect("version"),
            b"RFB 003.008\n".to_vec()
        );
        assert_eq!(interactive.push(&[1], false).expect("security"), vec![1]);
        assert_eq!(interactive.push(&[1], false).expect("client init"), vec![1]);
        // 3.8 hợp lệ cắt từng byte; 3.007 cũng chấp nhận.
        for version in [b"RFB 003.008\n".as_slice(), b"RFB 003.007\n".as_slice()] {
            let mut stream = version.to_vec();
            stream.push(1); // security None
            stream.push(1); // ClientInit shared
            stream.extend_from_slice(&framebuffer_request());
            let mut filter = RfbClientFilter::default();
            let mut out = Vec::new();
            for byte in &stream {
                out.extend_from_slice(
                    &filter
                        .push(std::slice::from_ref(byte), false)
                        .expect("bắt tay hợp lệ"),
                );
            }
            assert_eq!(out, stream);
        }

        // Security type khác None (2 = VNC auth) bị từ chối bất kể lease.
        let mut wrong_security = rfb_handshake();
        wrong_security[12] = 2;
        for allow_input in [false, true] {
            assert!(
                RfbClientFilter::default()
                    .push(&wrong_security, allow_input)
                    .is_err(),
                "security 2 phải bị từ chối (allow_input={allow_input})"
            );
        }

        // Phiên bản rác / không hỗ trợ bị từ chối.
        let mut wrong_version = rfb_handshake();
        wrong_version[..12].copy_from_slice(b"RFB 003.003\n");
        assert!(
            RfbClientFilter::default()
                .push(&wrong_version, true)
                .is_err()
        );
        let mut garbage = b"KHONG-PHAI-RFB".to_vec();
        garbage.push(1);
        garbage.push(1);
        assert!(RfbClientFilter::default().push(&garbage, false).is_err());

        // Lỗi giữa chừng khi bắt tay bị cắt nhiều frame.
        let mut filter = RfbClientFilter::default();
        assert!(filter.push(b"RFB 003.008\n", true).is_ok());
        assert!(filter.push(&[2, 1], true).is_err());
    }

    #[tokio::test]
    async fn dong_relay_hoi_song_roi_mo_lai_doi_token_guest() {
        assert!(!display_needs_reopen(false, false, false));
        assert!(display_needs_reopen(true, false, false));
        assert!(!display_needs_reopen(true, true, false));
        assert!(!display_needs_reopen(true, false, true));

        let hub = DisplayHub::new();
        let screen_port = hub.bind_session("s1", None, true).await.expect("bind");
        let first = hub.open("s1").await.expect("open");
        assert!(hub.is_open("s1"));
        hub.close("s1").await;
        assert!(!hub.is_open("s1"));
        let second = hub.open("s1").await.expect("open lại");
        assert!(hub.is_open("s1"));
        assert_ne!(
            second.guest_token, first.guest_token,
            "mở lại phải sinh token guest mới"
        );

        // Token guest cũ không còn dùng được.
        let mut old = TcpStream::connect((Ipv4Addr::LOCALHOST, screen_port))
            .await
            .expect("kết nối token cũ");
        old.write_all(format!("WAVNC1 {}\n", first.guest_token).as_bytes())
            .await
            .expect("gửi preface cũ");
        let mut byte = [0u8; 1];
        let read = timeout(Duration::from_secs(2), old.read(&mut byte))
            .await
            .expect("hạn đọc");
        match read {
            Ok(0) | Err(_) => {}
            Ok(n) => panic!("preface với token cũ phải bị đóng, nhận {n} byte"),
        }
        wait_status(&hub, "s1", |status| !status.guest_connected).await;

        let _guest = connect_guest(screen_port, &second.guest_token).await;
        wait_status(&hub, "s1", |status| status.guest_connected).await;
        hub.unregister_session("s1").await;
    }

    #[tokio::test]
    async fn peer_im_lang_khong_chan_tunnel_that_gui_preface_dung_ngay_sau() {
        let hub = DisplayHub::new();
        let screen_port = hub.bind_session("s1", None, true).await.expect("bind");
        let opened = hub.open("s1").await.expect("open");

        let silent = TcpStream::connect((Ipv4Addr::LOCALHOST, screen_port))
            .await
            .expect("peer im lặng");
        tokio::time::sleep(Duration::from_millis(50)).await;

        let _guest = connect_guest(screen_port, &opened.guest_token).await;
        wait_status(&hub, "s1", |status| status.guest_connected).await;
        drop(silent);
        hub.unregister_session("s1").await;
    }

    #[tokio::test]
    async fn qua_gioi_han_peer_cho_xac_thuc_thi_bi_dong_ngay() {
        let hub = DisplayHub::new();
        let screen_port = hub.bind_session("s1", None, true).await.expect("bind");
        let _opened = hub.open("s1").await.expect("open");
        let mut silent = Vec::new();
        for _ in 0..MAX_GUEST_AUTH_PENDING {
            silent.push(
                TcpStream::connect((Ipv4Addr::LOCALHOST, screen_port))
                    .await
                    .expect("peer chờ"),
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let mut extra = TcpStream::connect((Ipv4Addr::LOCALHOST, screen_port))
            .await
            .expect("peer thứ chín");
        let mut byte = [0u8; 1];
        let read = timeout(Duration::from_secs(2), extra.read(&mut byte))
            .await
            .expect("hạn đọc peer thứ chín");
        match read {
            Ok(0) | Err(_) => {}
            Ok(n) => panic!("peer quá giới hạn phải bị đóng, nhận {n} byte"),
        }
        drop(silent);
        hub.unregister_session("s1").await;
    }

    #[tokio::test]
    async fn bind_session_cho_khoa_thao_tac_cua_phien() {
        let hub = Arc::new(DisplayHub::new());
        let guard = hub.lock_ops("s1").await;
        let hub2 = Arc::clone(&hub);
        let mut task = tokio::spawn(async move { hub2.bind_session("s1", None, true).await });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(
            !task.is_finished(),
            "bind_session phải chờ lock_ops của phiên"
        );
        drop(guard);
        let port = timeout(Duration::from_secs(2), &mut task)
            .await
            .expect("hạn bind")
            .expect("join")
            .expect("bind");
        assert_ne!(port, 0);
        hub.unregister_session("s1").await;
    }

    #[tokio::test]
    async fn mo_hai_lan_song_song_khong_ro_ri_va_tra_cung_relay() {
        let hub = Arc::new(DisplayHub::new());
        let screen_port = hub.bind_session("s1", None, true).await.expect("bind");
        let h1 = Arc::clone(&hub);
        let h2 = Arc::clone(&hub);
        let (first, second) = tokio::join!(
            tokio::spawn(async move { h1.open("s1").await }),
            tokio::spawn(async move { h2.open("s1").await }),
        );
        let first = first.expect("join 1").expect("open 1");
        let second = second.expect("join 2").expect("open 2");
        assert_eq!(ws_port(&first.ws_url), ws_port(&second.ws_url));
        assert_eq!(first.ws_url, second.ws_url, "relay đang mở dùng chung vé");
        assert_eq!(first.guest_token, second.guest_token);

        let _guest = connect_guest(screen_port, &first.guest_token).await;
        wait_status(&hub, "s1", |status| status.guest_connected).await;
        let (ws, _) = connect_async(&first.ws_url).await.expect("ws");
        // Đóng và mở song song không được để lại relay/task mồ côi.
        let h3 = Arc::clone(&hub);
        let h4 = Arc::clone(&hub);
        let _ = tokio::join!(
            tokio::spawn(async move { h3.close("s1").await }),
            tokio::spawn(async move { h4.open("s1").await }),
        );
        drop(ws);
        hub.close("s1").await;
        assert_eq!(hub.status("s1"), DisplayStatus::default());
        assert_eq!(hub.lease("s1"), DisplayLeaseHolder::Agent);
        hub.unregister_session("s1").await;
    }
}
