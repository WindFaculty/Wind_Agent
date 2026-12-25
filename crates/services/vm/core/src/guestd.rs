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

use crate::display::{random_token, token_matches};

/// How long a transfer waits for the guest to take one more part.
const STDIN_DRAIN_TIMEOUT: Duration = Duration::from_secs(60);
const STDIN_DRAIN_POLL: Duration = Duration::from_millis(20);

mod connection;
mod hub;
pub mod install;
mod session;

pub mod test_support;

#[cfg(test)]
pub(crate) mod tests;

use self::connection::accept_loop;
use self::session::{
    Conn, PendingKind, Session, SessionState, claim_buffered_events, create_handle,
    detach_connection, handle_incoming, install_connection, send_on_conn,
    spawn_orphan_terminal_cleanup, spawn_reattach, wait_for_connection,
};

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
