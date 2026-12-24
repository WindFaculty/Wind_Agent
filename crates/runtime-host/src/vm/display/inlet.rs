use super::*;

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
    pub(super) port: u16,
    pub(super) cancel: CancellationToken,
    pub(super) task: Option<tokio::task::JoinHandle<()>>,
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
