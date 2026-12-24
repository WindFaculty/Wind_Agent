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

mod hub;
mod inlet;
mod relay;
mod session;

#[cfg(test)]
mod tests;

pub use self::hub::DisplayHub;
use self::hub::{DisplayInner, ViewerSlot};
pub(crate) use self::inlet::display_needs_reopen;
pub use self::inlet::{DisplayInlet, display_guest_script, display_guest_script_shared};
use self::relay::ws_route;
pub(crate) use self::relay::{random_token, token_matches};
use self::session::{ConnGuard, ConnKind, DisplaySession, GuestConn, accept_loop};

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

const RFB_HANDSHAKE_BYTES: usize = 14;

const RFB_PROTOCOL_VERSIONS: [&[u8; 12]; 2] = [b"RFB 003.008\n", b"RFB 003.007\n"];

const RFB_SECURITY_NONE: u8 = 1;
