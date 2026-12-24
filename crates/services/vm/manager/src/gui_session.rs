//! Phiên GUI trong máy ảo (G6 agent-vm, P6): hằng số, biến môi trường và
//! script POSIX sh của dịch vụ nền `gui` — Xvfb `:1`, D-Bus session, AT-SPI
//! (spi bus + registryd), openbox và daemon `cua-driver` (điều khiển GUI
//! bằng cây accessibility, không gửi ảnh).
//!
//! Quy ước đã đo trong guest: mỗi exec có PID namespace và `/tmp` riêng nên
//! socket dùng chung giữa dịch vụ và exec phải nằm ở `/run/...` (D-Bus,
//! cua-driver) hoặc dùng abstract/TCP (X11). Script tự `export` toàn bộ
//! [`gui_exec_env`] và tắt telemetry/cập nhật của cua-driver.

use crate::spec::VmSpec;

/// Tên dịch vụ nền chạy phiên GUI trong guest.
pub const GUI_SERVICE_NAME: &str = "gui";
/// Màn hình X dùng cho phiên GUI.
pub const GUI_DISPLAY: &str = ":1";
/// Thư mục runtime của root trong guest.
pub const GUI_RUNTIME_DIR: &str = "/run/user/0";
/// Địa chỉ bus D-Bus phiên (socket thật ở `/run/user/0/bus`, không phải `/tmp`).
pub const GUI_DBUS_ADDRESS: &str = "unix:path=/run/user/0/bus";
/// Socket Unix của daemon cua-driver (dùng chung giữa dịch vụ và exec).
pub const CUA_DRIVER_SOCKET: &str = "/run/windagent/cua-driver.sock";
/// Tệp PID của daemon cua-driver.
pub const CUA_DRIVER_PID_FILE: &str = "/run/windagent/cua-driver.pid";
/// Tệp đánh dấu phiên GUI đã sẵn sàng.
pub const GUI_READY_MARKER: &str = "/run/windagent/gui-ready";
/// Dòng stdout báo phiên GUI sẵn sàng (host poll `service_log`).
pub const GUI_READY_LINE: &str = "@@gui-ready";
/// Tiền tố dòng stdout báo bước khởi động lỗi (`@@gui-error <bước>: <chữ>`).
pub const GUI_ERROR_PREFIX: &str = "@@gui-error ";
/// Kích thước màn hình mặc định của phiên GUI.
pub const GUI_SESSION_WIDTH: u32 = 1280;
pub const GUI_SESSION_HEIGHT: u32 = 720;
/// Mã thoát script guest riêng cho từng bước khởi động.
pub const GUI_SCRIPT_EXIT_XVFB: i32 = 81;
pub const GUI_SCRIPT_EXIT_DBUS: i32 = 82;
pub const GUI_SCRIPT_EXIT_ATSPI: i32 = 83;
pub const GUI_SCRIPT_EXIT_OPENBOX: i32 = 84;
pub const GUI_SCRIPT_EXIT_CUA: i32 = 85;

/// Biến môi trường truyền cho mọi tiến trình trong phiên GUI (exec và dịch vụ):
/// X11, D-Bus phiên, accessibility toolkit và tắt telemetry/cập nhật cua-driver.
#[must_use]
pub fn gui_exec_env() -> Vec<(String, String)> {
    gui_exec_env_for(GUI_DISPLAY, GUI_RUNTIME_DIR, GUI_DBUS_ADDRESS)
}

/// Biến môi trường GUI cho một màn hình X và runtime dir cụ thể.
#[must_use]
pub fn gui_exec_env_for(
    display: &str,
    runtime_dir: &str,
    dbus_address: &str,
) -> Vec<(String, String)> {
    [
        ("DISPLAY", display.to_string()),
        // Locale UTF-8: ở locale C, GLib/GTK không chuyển được argv/chữ có
        // dấu (đã đo: `zenity --text=Nhập tên` thoát ngay).
        ("LANG", "C.UTF-8".to_string()),
        ("LC_ALL", "C.UTF-8".to_string()),
        ("XDG_RUNTIME_DIR", runtime_dir.to_string()),
        ("DBUS_SESSION_BUS_ADDRESS", dbus_address.to_string()),
        ("GTK_MODULES", "gail:atk-bridge".to_string()),
        ("NO_AT_BRIDGE", "0".to_string()),
        ("ACCESSIBILITY_ENABLED", "1".to_string()),
        ("QT_ACCESSIBILITY", "1".to_string()),
        ("QT_LINUX_ACCESSIBILITY_ALWAYS_ON", "1".to_string()),
        // cua-driver bật telemetry + kiểm tra cập nhật mặc định; guest có
        // Internet ở preset Default nên bắt buộc tắt cho mọi tiến trình.
        ("DO_NOT_TRACK", "1".to_string()),
        ("CUA_DRIVER_RS_TELEMETRY_ENABLED", "false".to_string()),
        ("CUA_TELEMETRY_ENABLED", "false".to_string()),
        ("CUA_DRIVER_RS_UPDATE_CHECK", "false".to_string()),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_string(), value))
    .collect()
}

/// Nơi host ghi script phiên GUI trong thư mục chia sẻ `work\` (lệnh dịch vụ
/// nvx giới hạn 4096 byte nên script dài được chạy từ tệp, không truyền thẳng).
pub const GUI_SCRIPT_SHARE_REL: &str = ".windagent/gui/gui-session.sh";

/// Ghi [`gui_service_script`] vào `<work>/.windagent/gui/gui-session.sh`
/// (xuống dòng LF) để dịch vụ `gui` chạy qua [`gui_service_command`].
///
/// # Errors
/// Lỗi I/O khi tạo thư mục hoặc ghi tệp.
pub fn install_gui_script(
    work_dir: &std::path::Path,
    width: u32,
    height: u32,
) -> std::io::Result<()> {
    let path = work_dir.join(GUI_SCRIPT_SHARE_REL);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, gui_service_script(width, height))
}

/// Lệnh ngắn cho dịch vụ nvx `gui`: chạy script đã ghi trong thư mục chia sẻ.
#[must_use]
pub fn gui_service_command() -> String {
    format!(
        "exec /bin/sh {}/{GUI_SCRIPT_SHARE_REL}",
        crate::saved::GUEST_WORK_TARGET
    )
}

/// Script POSIX sh (dash) cho dịch vụ `gui`, sống suốt đời VM và giám sát các
/// thành phần con: Xvfb `:1`, D-Bus session, AT-SPI, openbox, cua-driver.
/// In `@@gui-ready` + tạo [`GUI_READY_MARKER`] khi xong; mỗi bước lỗi in
/// `@@gui-error <bước>: <chữ>` và thoát mã riêng.
#[must_use]
pub fn gui_service_script(width: u32, height: u32) -> String {
    render_gui_service_script(
        GUI_DISPLAY,
        GUI_RUNTIME_DIR,
        GUI_DBUS_ADDRESS,
        CUA_DRIVER_SOCKET,
        CUA_DRIVER_PID_FILE,
        GUI_READY_MARKER,
        "/run/windagent",
        width,
        height,
    )
}

/// Script phiên GUI trong máy ảo dùng chung: màn hình `display` (`:N`) riêng,
/// runtime dir `/agents/<sid>/run`, D-Bus/AT-SPI/openbox/cua-driver riêng của
/// phiên. Tự cài gói GUI + cua-driver lần đầu (idempotent) rồi mới chạy dịch vụ.
#[must_use]
pub fn gui_service_script_shared(
    session_id: &str,
    display: &str,
    width: u32,
    height: u32,
) -> String {
    let runtime_dir = format!("/agents/{session_id}/run");
    let dbus_address = format!("unix:path={runtime_dir}/bus");
    let socket = format!("{runtime_dir}/cua-driver.sock");
    let pid_file = format!("{runtime_dir}/cua-driver.pid");
    let ready_marker = format!("{runtime_dir}/gui-ready");
    let service_pid_file = format!("{runtime_dir}/gui.pid");
    let log_file = format!("{runtime_dir}/gui.log");
    let mut script = String::with_capacity(9_000);
    script.push_str("set -u\n");
    script.push_str(&format!("mkdir -p {runtime_dir}\n"));
    script.push_str(&format!("echo $$ > {service_pid_file}\n"));
    script.push_str(&format!("exec >> {log_file} 2>&1\n"));
    script.push_str(&format!("export PATH={}\n", crate::paths::GUEST_PATH));
    script.push_str(&shared_gui_install_function());
    script.push_str("if ! install_shared_gui; then\n");
    script.push_str(&format!(
        "  echo '{GUI_ERROR_PREFIX}cài gói GUI: không cài được gói hoặc cua-driver'\n"
    ));
    script.push_str(&format!("  exit {GUI_SCRIPT_EXIT_CUA}\n"));
    script.push_str("fi\n");
    let body = render_gui_service_script(
        display,
        &runtime_dir,
        &dbus_address,
        &socket,
        &pid_file,
        &ready_marker,
        &runtime_dir,
        width,
        height,
    );
    script.push_str(body.strip_prefix("set -u\n").unwrap_or(&body));
    script
}

/// Hàm sh cài gói GUI + cua-driver dùng chung cho phiên máy ảo dùng chung.
#[must_use]
pub fn shared_gui_install_function() -> String {
    let packages = crate::gui_template::GUI_PACKAGES.join(" ");
    format!(
        r#"install_shared_gui() {{
  # Sessions of one machine may start at the same moment.
  ( flock 9 || true; install_shared_gui_once ) 9>/run/windagent-gui-install.lock
}}
install_shared_gui_once() {{
  installed=/opt/windagent/gui-installed
  need=0
  for c in Xvfb x11vnc openbox dbus-daemon xdpyinfo zenity curl sha256sum tar cua-driver; do
    at="$(command -v "$c" 2>/dev/null)" && [ -s "$at" ] || need=1
  done
  if [ "$need" = "0" ] && [ "$(cat "$installed" 2>/dev/null)" = '{version}' ]; then
    return 0
  fi
  export DEBIAN_FRONTEND=noninteractive
  # A machine cut off before its disk caught up keeps installed files with
  # nothing in them, settings included, and still calls them installed.
  empty="$(dpkg -V 2>/dev/null | sed 's|^[^/]*||' | while read -r f; do
    if [ -f "$f" ] && [ ! -s "$f" ]; then echo "$f"; fi
  done)"
  if [ "$need" = "1" ] || [ -n "$empty" ]; then
    echo '@@gui-progress cài gói GUI và cua-driver (lần đầu có thể mất vài phút)'
    apt-get -o APT::Sandbox::User=root -q update >/dev/null 2>&1 || true
  fi
  if [ -n "$empty" ]; then
    broken="$(printf '%s\n' "$empty" | xargs -r dpkg -S 2>/dev/null | sed 's/[:,].*//' | sort -u)"
    # dpkg keeps a changed settings file when the package still ships the same one.
    printf '%s\n' "$empty" | xargs -r rm -f
    apt-get -o APT::Sandbox::User=root -o Dpkg::Options::=--force-confmiss -q install -y --reinstall $broken || return 1
  fi
  if [ "$need" = "1" ]; then
    apt-get -o APT::Sandbox::User=root -q install -y --no-install-recommends {packages} curl || return 1
  fi
  # An empty program starts as an empty script and reports success, so it has
  # to say its version.
  if [ -z "$(timeout 20 /usr/local/bin/cua-driver --version 2>/dev/null)" ]; then
    tmp=/tmp/cua-driver-$$.tar.gz
    curl -fsSL -o "$tmp" '{url}' || return 1
    echo '{sha}  '"$tmp" | sha256sum -c - >/dev/null || {{ rm -f "$tmp"; return 1; }}
    rm -rf /opt/cua-driver
    mkdir -p /opt/cua-driver
    tar xzf "$tmp" -C /opt/cua-driver || {{ rm -f "$tmp"; return 1; }}
    rm -f "$tmp"
    ln -sf /opt/cua-driver/cua-driver /usr/local/bin/cua-driver
  fi
  mkdir -p /opt/windagent
  # The mark says that all of the above is on the disk, so it goes last.
  sync
  printf '%s\n' '{version}' > /opt/windagent/gui-template
  printf '%s\n' '{version}' > "$installed"
  sync
  return 0
}}
"#,
        url = crate::gui_template::CUA_DRIVER_URL,
        sha = crate::gui_template::CUA_DRIVER_SHA256,
        version = crate::gui_template::TEMPLATE_VERSION,
    )
}

/// Script cài gói GUI + cua-driver vào máy ảo dùng chung (dùng cho
/// `vm/gui_template` khi phiên dùng chung).
#[must_use]
pub fn shared_gui_install_script() -> String {
    format!(
        "set -eu\nexport PATH={}\n{}install_shared_gui\necho '@@gui-template-ready'\n",
        crate::paths::GUEST_PATH,
        shared_gui_install_function()
    )
}

#[allow(clippy::too_many_arguments)]
fn render_gui_service_script(
    display: &str,
    runtime_dir: &str,
    dbus_address: &str,
    socket: &str,
    pid_file: &str,
    ready_marker: &str,
    log_dir: &str,
    width: u32,
    height: u32,
) -> String {
    let mut script = String::with_capacity(6_000);
    script.push_str("set -u\n");
    // Dịch vụ nền không nhận PATH layering của exec: thêm /usr/local/bin nơi
    // template đặt cua-driver (giống GUEST_PATH của exec).
    script.push_str(&format!("export PATH={}\n", crate::paths::GUEST_PATH));
    for (key, value) in gui_exec_env_for(display, runtime_dir, dbus_address) {
        script.push_str(&format!("export {key}={value}\n"));
    }
    let body = GUI_SCRIPT_TEMPLATE
        .replace("@DISPLAY@", display)
        .replace("@RUNTIME_DIR@", runtime_dir)
        .replace("@DBUS_ADDRESS@", dbus_address)
        .replace("@LOG_DIR@", log_dir)
        .replace("@SOCKET@", socket)
        .replace("@PID_FILE@", pid_file)
        .replace("@READY_MARKER@", ready_marker)
        .replace("@READY_LINE@", GUI_READY_LINE)
        .replace("@ERROR_PREFIX@", GUI_ERROR_PREFIX)
        .replace("@WIDTH@", &width.to_string())
        .replace("@HEIGHT@", &height.to_string())
        .replace("@EXIT_XVFB@", &GUI_SCRIPT_EXIT_XVFB.to_string())
        .replace("@EXIT_DBUS@", &GUI_SCRIPT_EXIT_DBUS.to_string())
        .replace("@EXIT_ATSPI@", &GUI_SCRIPT_EXIT_ATSPI.to_string())
        .replace("@EXIT_OPENBOX@", &GUI_SCRIPT_EXIT_OPENBOX.to_string())
        .replace("@EXIT_CUA@", &GUI_SCRIPT_EXIT_CUA.to_string());
    script.push_str(&body);
    script
}

const GUI_SCRIPT_TEMPLATE: &str = r#"mkdir -p @RUNTIME_DIR@ @LOG_DIR@
chmod 700 @RUNTIME_DIR@
rm -f @READY_MARKER@ @SOCKET@ @PID_FILE@

trap 'trap "" TERM INT HUP; kill -TERM 0 2>/dev/null; exit 143' TERM INT HUP

start_xvfb() {
  Xvfb @DISPLAY@ -screen 0 @WIDTH@x@HEIGHT@x24 -listen tcp -ac >>@LOG_DIR@/xvfb.log 2>&1 &
  XVFB_PID=$!
}

start_dbus() {
  dbus-daemon --session --address=@DBUS_ADDRESS@ --nofork --nopidfile >>@LOG_DIR@/dbus.log 2>&1 &
  DBUS_PID=$!
}

start_atspi() {
  "$ATSPI_LAUNCHER" --launch-immediately >>@LOG_DIR@/at-spi.log 2>&1 &
  ATSPI_PID=$!
  if [ -n "$ATSPI_REGISTRYD" ]; then
    "$ATSPI_REGISTRYD" >>@LOG_DIR@/at-spi.log 2>&1 &
    REGISTRYD_PID=$!
  else
    REGISTRYD_PID=
  fi
}

start_openbox() {
  openbox >>@LOG_DIR@/openbox.log 2>&1 &
  OPENBOX_PID=$!
}

start_cua() {
  rm -f @SOCKET@ @PID_FILE@
  cua-driver serve --socket @SOCKET@ --pid-file @PID_FILE@ --permission-mode standard >>@LOG_DIR@/cua-driver.log 2>&1 &
  CUA_PID=$!
}

start_xvfb
i=0
xvfb_ok=0
while [ "$i" -lt 40 ]; do
  if xdpyinfo -display @DISPLAY@ >/dev/null 2>&1; then
    xvfb_ok=1
    break
  fi
  sleep 0.5
  i=$((i + 1))
done
if [ "$xvfb_ok" != "1" ]; then
  echo '@ERROR_PREFIX@Xvfb: không khởi động được màn hình X @DISPLAY@'
  exit @EXIT_XVFB@
fi

start_dbus
i=0
dbus_ok=0
while [ "$i" -lt 50 ]; do
  if [ -S @RUNTIME_DIR@/bus ]; then
    dbus_ok=1
    break
  fi
  if ! kill -0 "$DBUS_PID" 2>/dev/null; then
    break
  fi
  sleep 0.1
  i=$((i + 1))
done
if [ "$dbus_ok" != "1" ]; then
  echo '@ERROR_PREFIX@D-Bus: không mở được bus phiên @DBUS_ADDRESS@'
  exit @EXIT_DBUS@
fi

ATSPI_LAUNCHER=
for candidate in /usr/libexec/at-spi-bus-launcher /usr/lib/at-spi2-core/at-spi-bus-launcher; do
  if [ -x "$candidate" ]; then
    ATSPI_LAUNCHER="$candidate"
    break
  fi
done
if [ -z "$ATSPI_LAUNCHER" ]; then
  echo '@ERROR_PREFIX@AT-SPI: không tìm thấy at-spi-bus-launcher'
  exit @EXIT_ATSPI@
fi
ATSPI_REGISTRYD=
for candidate in /usr/libexec/at-spi2-registryd /usr/lib/at-spi2-core/at-spi2-registryd; do
  if [ -x "$candidate" ]; then
    ATSPI_REGISTRYD="$candidate"
    break
  fi
done
start_atspi
if command -v gsettings >/dev/null 2>&1; then
  gsettings set org.gnome.desktop.interface toolkit-accessibility true >>@LOG_DIR@/at-spi.log 2>&1 || true
fi

if ! command -v openbox >/dev/null 2>&1; then
  echo '@ERROR_PREFIX@openbox: không có lệnh openbox trong máy ảo'
  exit @EXIT_OPENBOX@
fi
start_openbox

if ! command -v cua-driver >/dev/null 2>&1; then
  echo '@ERROR_PREFIX@cua-driver: không có cua-driver trong template GUI'
  exit @EXIT_CUA@
fi
start_cua
i=0
cua_ok=0
while [ "$i" -lt 60 ]; do
  if cua-driver status --socket @SOCKET@ >/dev/null 2>&1; then
    cua_ok=1
    break
  fi
  if ! kill -0 "$CUA_PID" 2>/dev/null; then
    break
  fi
  sleep 0.5
  i=$((i + 1))
done
if [ "$cua_ok" != "1" ]; then
  echo '@ERROR_PREFIX@cua-driver: daemon không sẵn sàng tại @SOCKET@'
  exit @EXIT_CUA@
fi

# Ghi lại env tắt telemetry/cập nhật của chính tiến trình cua-driver (exec
# khác PID namespace nên không đọc được /proc của dịch vụ).
tr '\0' '\n' < "/proc/$CUA_PID/environ" 2>/dev/null \
  | grep -E '^(DO_NOT_TRACK|CUA_DRIVER_RS_TELEMETRY_ENABLED|CUA_TELEMETRY_ENABLED|CUA_DRIVER_RS_UPDATE_CHECK)=' \
  | sed 's/^/@@cua-env /' || true
echo '@READY_LINE@'
touch @READY_MARKER@

XVFB_RESTARTS=0
DBUS_RESTARTS=0
ATSPI_RESTARTS=0
OPENBOX_RESTARTS=0
CUA_RESTARTS=0
while :; do
  sleep 1
  if ! kill -0 "$XVFB_PID" 2>/dev/null; then
    if [ "$XVFB_RESTARTS" -lt 5 ]; then
      XVFB_RESTARTS=$((XVFB_RESTARTS + 1))
      echo "giám sát: Xvfb đã dừng, khởi động lại lần $XVFB_RESTARTS"
      start_xvfb
      sleep 1
    fi
  fi
  if ! kill -0 "$DBUS_PID" 2>/dev/null; then
    if [ "$DBUS_RESTARTS" -lt 5 ]; then
      DBUS_RESTARTS=$((DBUS_RESTARTS + 1))
      echo "giám sát: D-Bus đã dừng, khởi động lại lần $DBUS_RESTARTS"
      start_dbus
      sleep 1
    fi
  fi
  if ! kill -0 "$ATSPI_PID" 2>/dev/null || { [ -n "$REGISTRYD_PID" ] && ! kill -0 "$REGISTRYD_PID" 2>/dev/null; }; then
    if [ "$ATSPI_RESTARTS" -lt 5 ]; then
      ATSPI_RESTARTS=$((ATSPI_RESTARTS + 1))
      echo "giám sát: AT-SPI đã dừng, khởi động lại lần $ATSPI_RESTARTS"
      start_atspi
      sleep 1
    fi
  fi
  if ! kill -0 "$OPENBOX_PID" 2>/dev/null; then
    if [ "$OPENBOX_RESTARTS" -lt 5 ]; then
      OPENBOX_RESTARTS=$((OPENBOX_RESTARTS + 1))
      echo "giám sát: openbox đã dừng, khởi động lại lần $OPENBOX_RESTARTS"
      start_openbox
      sleep 1
    fi
  fi
  if ! kill -0 "$CUA_PID" 2>/dev/null; then
    if [ "$CUA_RESTARTS" -lt 5 ]; then
      CUA_RESTARTS=$((CUA_RESTARTS + 1))
      echo "giám sát: cua-driver đã dừng, khởi động lại lần $CUA_RESTARTS"
      start_cua
      sleep 1
    fi
  fi
done
"#;

/// Phiên GUI dùng được không: cần bật `gui`, chạy root trong guest (cua và
/// AT-SPI cần cùng user) và template GUI đã build.
pub fn gui_supported(spec: &VmSpec, template_ready: bool) -> Result<(), String> {
    if !spec.gui {
        return Err("Phiên chưa bật GUI".to_string());
    }
    if !spec.root_workload {
        return Err("GUI cần root trong guest".to_string());
    }
    if !template_ready {
        return Err("Chưa build template GUI (vm/gui_template)".to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_gui_du_bien_va_tat_telemetry_cua_driver() {
        let env = gui_exec_env();
        let find = |key: &str| {
            env.iter()
                .find(|(k, _)| k == key)
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(find("DISPLAY"), Some(":1"));
        assert_eq!(find("XDG_RUNTIME_DIR"), Some("/run/user/0"));
        assert_eq!(
            find("DBUS_SESSION_BUS_ADDRESS"),
            Some("unix:path=/run/user/0/bus")
        );
        assert_eq!(find("GTK_MODULES"), Some("gail:atk-bridge"));
        assert_eq!(find("NO_AT_BRIDGE"), Some("0"));
        assert_eq!(find("ACCESSIBILITY_ENABLED"), Some("1"));
        assert_eq!(find("QT_ACCESSIBILITY"), Some("1"));
        assert_eq!(find("QT_LINUX_ACCESSIBILITY_ALWAYS_ON"), Some("1"));
        assert_eq!(find("DO_NOT_TRACK"), Some("1"));
        assert_eq!(find("CUA_DRIVER_RS_TELEMETRY_ENABLED"), Some("false"));
        assert_eq!(find("CUA_TELEMETRY_ENABLED"), Some("false"));
        assert_eq!(find("CUA_DRIVER_RS_UPDATE_CHECK"), Some("false"));
    }

    #[test]
    fn script_gui_du_buoc_va_khong_dung_tmp_hay_existing_profile() {
        let script = gui_service_script(1024, 768);
        for expected in [
            "set -u",
            "export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
            "export DISPLAY=:1",
            "export DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/0/bus",
            "export CUA_DRIVER_RS_TELEMETRY_ENABLED=false",
            "mkdir -p /run/user/0 /run/windagent",
            "chmod 700 /run/user/0",
            "rm -f /run/windagent/gui-ready /run/windagent/cua-driver.sock /run/windagent/cua-driver.pid",
            "Xvfb :1 -screen 0 1024x768x24 -listen tcp -ac",
            "xdpyinfo -display :1",
            "dbus-daemon --session --address=unix:path=/run/user/0/bus --nofork --nopidfile",
            "at-spi-bus-launcher",
            "/usr/libexec/at-spi-bus-launcher",
            "/usr/lib/at-spi2-core/at-spi-bus-launcher",
            "--launch-immediately",
            "at-spi2-registryd",
            "gsettings set org.gnome.desktop.interface toolkit-accessibility true",
            "openbox",
            "cua-driver serve --socket /run/windagent/cua-driver.sock --pid-file /run/windagent/cua-driver.pid --permission-mode standard",
            "cua-driver status --socket /run/windagent/cua-driver.sock",
            "@@gui-ready",
            "touch /run/windagent/gui-ready",
            "@@gui-error ",
            r#"trap "" TERM INT HUP"#,
            "kill -TERM 0",
            "exit 143",
            &format!("exit {GUI_SCRIPT_EXIT_XVFB}"),
            &format!("exit {GUI_SCRIPT_EXIT_DBUS}"),
            &format!("exit {GUI_SCRIPT_EXIT_ATSPI}"),
            &format!("exit {GUI_SCRIPT_EXIT_OPENBOX}"),
            &format!("exit {GUI_SCRIPT_EXIT_CUA}"),
        ] {
            assert!(script.contains(expected), "script thiếu: {expected}");
        }
        assert!(
            !script.contains("/tmp/"),
            "socket/log dùng chung không được ở /tmp: {script}"
        );
        assert!(!script.contains("existing-profile"), "{script}");
        assert!(!script.contains("-nolisten"), "{script}");
    }

    #[test]
    fn gui_supported_theo_gui_root_va_template() {
        let spec = VmSpec {
            gui: true,
            root_workload: true,
            ..VmSpec::default()
        };
        assert!(gui_supported(&spec, true).is_ok());

        let off = VmSpec::default();
        assert_eq!(
            gui_supported(&off, true).expect_err("tắt gui"),
            "Phiên chưa bật GUI"
        );
        let no_root = VmSpec {
            gui: true,
            root_workload: false,
            ..VmSpec::default()
        };
        assert_eq!(
            gui_supported(&no_root, true).expect_err("thiếu root"),
            "GUI cần root trong guest"
        );
        assert_eq!(
            gui_supported(&spec, false).expect_err("thiếu template"),
            "Chưa build template GUI (vm/gui_template)"
        );
    }

    #[test]
    fn lenh_dich_vu_ngan_va_script_duoc_ghi_vao_share() {
        let command = gui_service_command();
        assert!(command.len() < 4096);
        assert_eq!(command, "exec /bin/sh /work/.windagent/gui/gui-session.sh");
        let dir = std::env::temp_dir().join(format!("wa-gui-script-{}", std::process::id()));
        install_gui_script(&dir, 1280, 720).expect("ghi script");
        let written = std::fs::read_to_string(dir.join(GUI_SCRIPT_SHARE_REL)).expect("đọc");
        assert_eq!(written, gui_service_script(1280, 720));
        assert!(!written.contains('\r'));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
