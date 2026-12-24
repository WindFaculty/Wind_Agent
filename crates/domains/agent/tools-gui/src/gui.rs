//! Công cụ GUI trong máy ảo của phiên (G6 agent-vm, P8): `gui_observe` và
//! `gui_act` gọi daemon cua-driver qua socket trong guest, chỉ dùng cây
//! accessibility (không bao giờ đưa ảnh chụp cho model).

mod steps;

use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::io::AsyncReadExt;
use windagent_policy_api::Action;
use windagent_session_api::ToolKind;

use windagent_agent_api::tool::{
    DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, params_schema, truncate_bytes,
};
use windagent_agent_api::vm_exec::{VmExec, VmExecRequest};

/// Socket Unix của daemon cua-driver trong guest (khớp `windagent_vm::gui_session::CUA_DRIVER_SOCKET`).
pub const GUI_DRIVER_SOCKET: &str = "/run/windagent/cua-driver.sock";
/// Tên hai công cụ GUI được đăng ký khi phiên có GUI.
pub const GUI_TOOL_NAMES: [&str; 2] = ["gui_observe", "gui_act"];

const GUI_DRIVER_TIMEOUT: Duration = Duration::from_secs(60);
const GUI_TREE_LIMIT: usize = 8 * 1024;
const GUI_WINDOWS_LIMIT: usize = 8 * 1024;
const GUI_DELIVERY_LIMIT: usize = 3 * 1024;
const GUI_ERROR_LIMIT: usize = 1024;

/// Một phiên GUI vừa bật cần vài giây để daemon nghe; chờ chừng ấy thay vì
/// báo lỗi cho model.
const GUI_START_WAIT: Duration = Duration::from_secs(15);
const GUI_START_POLL: Duration = Duration::from_millis(500);

const HOST_ONLY_MESSAGE: &str = "Công cụ GUI chỉ dùng được trong phiên máy ảo có GUI";

/// Các tool cua-driver được phép gọi từ công cụ GUI.
const DRIVER_TOOL_NAMES: [&str; 13] = [
    "get_desktop_state",
    "list_windows",
    "get_window_state",
    "click",
    "double_click",
    "right_click",
    "type_text",
    "press_key",
    "hotkey",
    "scroll",
    "set_value",
    "launch_app",
    "bring_to_front",
];

/// Tool cua-driver nhận tham số `session`. Snapshot (`element_token`) thuộc
/// về session đã đọc nó, còn mỗi lời gọi CLI không đặt tên là một session
/// riêng kết thúc cùng lời gọi (đã đo trên VM: `stale_element_token`), nên
/// mọi lời gọi của một phiên WindAgent phải mang cùng nhãn.
const DRIVER_SESSION_TOOLS: &[&str] = &[
    "get_window_state",
    "click",
    "double_click",
    "right_click",
    "type_text",
    "press_key",
    "hotkey",
    "scroll",
    "set_value",
];

/// Nhãn session cua-driver ổn định cho một phiên WindAgent: `wa-` + tối đa
/// 24 ký tự chữ/số thường của id phiên.
#[must_use]
pub fn driver_session_label(session_id: &str) -> String {
    let body: String = session_id
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .take(24)
        .collect();
    if body.is_empty() {
        "wa-session".to_string()
    } else {
        format!("wa-{body}")
    }
}

/// Thêm `session` vào tham số của tool nhận nó (giữ nguyên tool khác).
#[must_use]
pub fn with_driver_session(tool: &str, args: &Value, label: &str) -> Value {
    let mut args = args.clone();
    if DRIVER_SESSION_TOOLS.contains(&tool)
        && let Value::Object(map) = &mut args
    {
        map.insert("session".to_string(), Value::String(label.to_string()));
    }
    args
}

/// Tool cua-driver nhận `delivery_mode`.
const DRIVER_DELIVERY_TOOLS: &[&str] = &[
    "click",
    "double_click",
    "right_click",
    "type_text",
    "press_key",
    "hotkey",
    "scroll",
    "set_value",
    "bring_to_front",
];

/// Tham số thử lại với `delivery_mode:"foreground"` khi driver từ chối với
/// `code: "background_unavailable"`; `None` nếu không áp dụng.
#[must_use]
pub fn foreground_retry_args(tool: &str, args: &Value, stdout: &str) -> Option<Value> {
    if !DRIVER_DELIVERY_TOOLS.contains(&tool) || args.get("delivery_mode").is_some() {
        return None;
    }
    let reply: Value = serde_json::from_str(stdout.trim()).ok()?;
    if reply.get("code").and_then(Value::as_str) != Some("background_unavailable") {
        return None;
    }
    let mut args = args.clone();
    args.as_object_mut()?
        .insert("delivery_mode".to_string(), json!("foreground"));
    Some(args)
}

/// Mã hóa base64 chuẩn (có padding) — không thêm crate chỉ cho một hàm.
fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let combined = (b0 << 16) | (b1 << 8) | b2;
        out.push(char::from(TABLE[((combined >> 18) & 63) as usize]));
        out.push(char::from(TABLE[((combined >> 12) & 63) as usize]));
        if chunk.len() > 1 {
            out.push(char::from(TABLE[((combined >> 6) & 63) as usize]));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(char::from(TABLE[(combined & 63) as usize]));
        } else {
            out.push('=');
        }
    }
    out
}

/// Kiểm tra tên tool nằm trong allow-list và tuần tự hóa JSON tham số.
fn driver_payload(tool: &str, args: &Value) -> String {
    assert!(
        DRIVER_TOOL_NAMES.contains(&tool),
        "tool cua-driver không hợp lệ: {tool}"
    );
    serde_json::to_string(args).unwrap_or_else(|_| "{}".to_string())
}

const DRIVER_COMMAND_PREFIX: &str = "cua-driver call ";

/// Dựng lệnh shell gọi một tool cua-driver. JSON truyền qua base64 để không
/// phải trích dẫn shell thủ công; tên tool chỉ nhận từ danh sách cố định.
#[must_use]
pub fn driver_call_command(tool: &str, args: &Value) -> String {
    let payload = driver_payload(tool, args);
    let encoded = base64_encode(payload.as_bytes());
    format!(
        "{DRIVER_COMMAND_PREFIX}{tool} \"$(printf %s '{encoded}' | base64 -d)\" --socket {GUI_DRIVER_SOCKET}"
    )
}

fn is_image_blob(text: &str) -> bool {
    text.len() >= 128 || text.starts_with("data:image/") || text.starts_with("iVBORw0KGgo")
}

fn is_image_field(key: &str, value: &Value) -> bool {
    let key = key.to_ascii_lowercase();
    if key == "image" || key == "png" || key.ends_with("_b64") {
        return true;
    }
    if key.ends_with("_image") || key.ends_with("_png") {
        return true;
    }
    key.contains("screenshot") && value.as_str().is_some_and(is_image_blob)
}

/// Lọc bỏ mọi trường ảnh (base64/PNG) trong JSON trả về của driver, đệ quy.
#[must_use]
pub fn sanitize_driver_output(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let image_object = map.get("type").and_then(Value::as_str) == Some("image");
            let mut out = Map::new();
            for (key, item) in map {
                if is_image_field(&key, &item) || (image_object && key == "data") {
                    continue;
                }
                out.insert(key, sanitize_driver_output(item));
            }
            Value::Object(out)
        }
        Value::Array(items) => {
            Value::Array(items.into_iter().map(sanitize_driver_output).collect())
        }
        other => other,
    }
}

fn bound_json(value: Value, limit: usize) -> (Value, bool) {
    let serialized = value.to_string();
    if serialized.len() <= limit {
        return (value, false);
    }
    let (preview, _) = truncate_bytes(&serialized, limit);
    (json!({ "truncated": true, "preview": preview }), true)
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuiObserveParams {
    /// PID tiến trình của cửa sổ; bỏ trống để liệt kê các cửa sổ đang mở.
    #[serde(default)]
    pub pid: Option<u64>,
    /// ID cửa sổ (từ gui_observe/list_windows) khi tiến trình có nhiều cửa sổ.
    #[serde(default)]
    pub window_id: Option<u64>,
    /// Lọc cây theo chuỗi con (không phân biệt hoa thường; `a|b` ứng với một trong hai).
    #[serde(default)]
    pub query: Option<String>,
    /// `snapshot_id` cũ để chỉ nhận các dòng thay đổi (`+`/`~`/`-`).
    #[serde(default)]
    pub since: Option<String>,
    /// Trần số phần tử accessibility (1..=250, mặc định của driver 250).
    #[serde(default)]
    pub max_elements: Option<u64>,
}

use windagent_agent_api::GuiAction as GuiActAction;

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuiActParams {
    /// Hành động cần thực hiện: click, double_click, right_click, type_text, press_key, hotkey, scroll, set_value, launch_app hoặc bring_to_front.
    pub action: GuiActAction,
    /// PID tiến trình chứa cửa sổ (bắt buộc trừ action launch_app).
    #[serde(default)]
    pub pid: Option<u64>,
    /// ID cửa sổ (bắt buộc khi dùng tọa độ x,y; nên kèm `element_token`).
    #[serde(default)]
    pub window_id: Option<u64>,
    /// Token phần tử dạng `<snapshot_id>:N` từ gui_observe (ưu tiên thay cho x,y).
    #[serde(default)]
    pub element_token: Option<String>,
    /// Tọa độ x trong cửa sổ (pixel của ảnh get_window_state; chỉ dùng khi không có element_token).
    #[serde(default)]
    pub x: Option<u64>,
    /// Tọa độ y trong cửa sổ (đi cùng x).
    #[serde(default)]
    pub y: Option<u64>,
    /// Văn bản cần gõ (action type_text).
    #[serde(default)]
    pub text: Option<String>,
    /// Tên phím (action press_key), ví dụ "enter", "tab", "escape", "a".
    #[serde(default)]
    pub key: Option<String>,
    /// Tổ hợp phím (action hotkey), ví dụ ["ctrl", "c"] (ít nhất 2 phím).
    #[serde(default)]
    pub keys: Option<Vec<String>>,
    /// Hướng cuộn (action scroll): up, down, left hoặc right.
    #[serde(default)]
    pub direction: Option<String>,
    /// Số bước cuộn (action scroll, 1..=50, mặc định driver 3).
    #[serde(default)]
    pub amount: Option<u64>,
    /// Giá trị mới (action set_value).
    #[serde(default)]
    pub value: Option<String>,
    /// Tên ứng dụng/lệnh cần mở (action launch_app).
    #[serde(default)]
    pub app: Option<String>,
    /// Đối số dòng lệnh thêm cho ứng dụng (action launch_app), ví dụ đường dẫn tệp cần mở.
    #[serde(default)]
    pub args: Option<Vec<String>>,
    /// Kiểm chứng sau khi thực hiện (mặc định true): đọc lại cây và trả `effect`, `evidence`, `snapshot_id` mới.
    #[serde(default)]
    pub verify: Option<bool>,
}

const GUI_OBSERVE_DESCRIPTION: &str = "Quan sát giao diện trong máy ảo của phiên qua cây accessibility (chỉ văn bản, không bao giờ trả ảnh chụp). Quy trình Nhìn → Làm → Kiểm: trước tiên gọi gui_observe không có `pid` để liệt kê các cửa sổ, rồi gọi lại kèm `pid` (và `window_id` nếu nhiều cửa sổ) để lấy `tree_markdown` cùng `snapshot_id`. Phần tử hành động đánh dấu `[N]`; dùng `element_token` = `<snapshot_id>:N` cho gui_act, ưu tiên hơn tọa độ `x`,`y`. Sau mỗi hành động có kiểm chứng hãy đọc `effect` và `evidence`; khi `effect` là \"không thấy thay đổi\" thì gọi gui_observe lại thay vì lặp mù. Token cũ hết hạn sau mỗi snapshot mới. Truyền `since` = `snapshot_id` cũ để chỉ nhận diff (+/~/-), `query` để lọc theo chuỗi con, `max_elements` trong khoảng 1..=250.";

const GUI_ACT_DESCRIPTION: &str = "Thực hiện một hành động điều khiển GUI trong máy ảo của phiên (chỉ cây accessibility, không ảnh). Quy trình Nhìn → Làm → Kiểm: gọi gui_observe trước để lấy cây và `snapshot_id`, rồi ưu tiên `element_token` = `<snapshot_id>:N` thay vì tọa độ `x`,`y` (khi dùng x,y phải kèm `window_id`). Action: click, double_click, right_click, type_text, press_key, hotkey, scroll, set_value, launch_app, bring_to_front. Mặc định `verify: true` sẽ đọc lại cửa sổ với `since` snapshot và trả `delivery`, `effect`, `evidence` cùng `snapshot_id` mới; đọc `effect`/`evidence` để xác nhận, nếu \"không thấy thay đổi\" hãy quan sát lại thay vì lặp mù. Token cũ hết hạn sau mỗi snapshot mới nên luôn dùng `element_token` từ snapshot mới nhất.";

pub struct GuiObserve;

pub struct GuiAct;

impl Tool for GuiObserve {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "gui_observe".to_string(),
            description: GUI_OBSERVE_DESCRIPTION.to_string(),
            parameters: params_schema::<GuiObserveParams>(),
            kind: ToolKind::Read,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(&self, _args: &Value, _ctx: &ToolContext) -> Result<Vec<Action>, String> {
        // Máy ảo là ranh giới cô lập (như run_command khi có ctx.vm).
        Ok(vec![Action::Other])
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move { execute_observe(ctx, args).await })
    }
}

impl Tool for GuiAct {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "gui_act".to_string(),
            description: GUI_ACT_DESCRIPTION.to_string(),
            parameters: params_schema::<GuiActParams>(),
            kind: ToolKind::Other,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(&self, _args: &Value, _ctx: &ToolContext) -> Result<Vec<Action>, String> {
        // Máy ảo là ranh giới cô lập (như run_command khi có ctx.vm).
        Ok(vec![Action::Other])
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move { execute_act(ctx, args).await })
    }
}

/// Quyền điều khiển thuộc về agent: trả lý do chặn khi người dùng đang giữ
/// quyền điều khiển màn hình máy ảo (P7 input lease).
fn gui_input_allowed(ctx: &ToolContext) -> Result<(), String> {
    match ctx.session.gui_input_blocked() {
        Some(reason) if !reason.trim().is_empty() => Err(reason),
        _ => Ok(()),
    }
}

struct DriverRun {
    exit_code: Option<i32>,
    stdout: String,
    stderr: String,
    timed_out: bool,
    cancelled: bool,
    user_cancelled: bool,
    rejected: bool,
}

async fn read_driver_stream<R: tokio::io::AsyncRead + Unpin>(mut reader: R) -> Vec<u8> {
    let mut bytes = Vec::new();
    let _ = reader.read_to_end(&mut bytes).await;
    bytes
}

/// Chạy `cua-driver` trực tiếp trong guest-runtime (không qua `VmExec` của host).
async fn run_driver_local(
    ctx: &ToolContext,
    tool: &str,
    args: &Value,
    socket: &str,
) -> Result<DriverRun, String> {
    let payload = driver_payload(tool, args);
    let bin =
        std::env::var("WINDAGENT_CUA_DRIVER_BIN").unwrap_or_else(|_| "cua-driver".to_string());
    let is_windows_script = cfg!(windows)
        && std::path::Path::new(&bin)
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"));
    let mut command = if is_windows_script {
        let mut cmd = tokio::process::Command::new("cmd");
        cmd.arg("/C").arg(&bin);
        cmd
    } else {
        tokio::process::Command::new(&bin)
    };
    command
        .arg("call")
        .arg(tool)
        .arg(payload)
        .arg("--socket")
        .arg(socket)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    if let Some((display, _)) = ctx.session.gui_driver() {
        let runtime_dir = std::path::Path::new(socket)
            .parent()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|| "/run/user/0".to_string());
        command
            .env("DISPLAY", display)
            .env("LANG", "C.UTF-8")
            .env("LC_ALL", "C.UTF-8")
            .env("XDG_RUNTIME_DIR", &runtime_dir)
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                format!("unix:path={runtime_dir}/bus"),
            )
            .env("GTK_MODULES", "gail:atk-bridge")
            .env("NO_AT_BRIDGE", "0")
            .env("ACCESSIBILITY_ENABLED", "1")
            .env("QT_ACCESSIBILITY", "1")
            .env("QT_LINUX_ACCESSIBILITY_ALWAYS_ON", "1")
            .env("DO_NOT_TRACK", "1")
            .env("CUA_DRIVER_RS_TELEMETRY_ENABLED", "false")
            .env("CUA_TELEMETRY_ENABLED", "false")
            .env("CUA_DRIVER_RS_UPDATE_CHECK", "false");
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("Không chạy được lệnh cua-driver trong máy ảo: {error}"))?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_task = tokio::spawn(async move {
        match stdout_pipe {
            Some(pipe) => read_driver_stream(pipe).await,
            None => Vec::new(),
        }
    });
    let stderr_task = tokio::spawn(async move {
        match stderr_pipe {
            Some(pipe) => read_driver_stream(pipe).await,
            None => Vec::new(),
        }
    });
    enum WaitEnd {
        Done(std::io::Result<std::process::ExitStatus>),
        Cancelled,
        TimedOut,
    }
    let end = {
        let wait = child.wait();
        tokio::pin!(wait);
        tokio::select! {
            () = ctx.cancel.cancelled() => WaitEnd::Cancelled,
            result = tokio::time::timeout(GUI_DRIVER_TIMEOUT, &mut wait) => match result {
                Ok(done) => WaitEnd::Done(done),
                Err(_) => WaitEnd::TimedOut,
            }
        }
    };
    let mut cancelled = false;
    let mut timed_out = false;
    let status = match end {
        WaitEnd::Done(done) => done.ok(),
        WaitEnd::Cancelled => {
            cancelled = true;
            None
        }
        WaitEnd::TimedOut => {
            timed_out = true;
            None
        }
    };
    if cancelled || timed_out {
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
    let stdout = stdout_task.await.unwrap_or_default();
    let stderr = stderr_task.await.unwrap_or_default();
    Ok(DriverRun {
        exit_code: if cancelled || timed_out {
            None
        } else {
            status.and_then(|status| status.code())
        },
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
        timed_out,
        cancelled,
        user_cancelled: false,
        rejected: false,
    })
}

/// Lệnh này là lời gọi của công cụ GUI chứ không phải việc agent tự gõ.
#[must_use]
pub fn is_driver_command(command: &str) -> bool {
    command.starts_with(DRIVER_COMMAND_PREFIX) && command.ends_with(GUI_DRIVER_SOCKET)
}

async fn run_driver(
    ctx: &ToolContext,
    vm: Option<&Arc<dyn VmExec>>,
    tool: &str,
    args: &Value,
) -> Result<DriverRun, String> {
    let deadline = tokio::time::Instant::now() + GUI_START_WAIT;
    loop {
        let run = run_driver_once(ctx, vm, tool, args).await?;
        if !is_driver_starting(&run) || tokio::time::Instant::now() >= deadline {
            return Ok(run);
        }
        tokio::select! {
            () = ctx.cancel.cancelled() => return Ok(run),
            () = tokio::time::sleep(GUI_START_POLL) => {}
        }
    }
}

/// Daemon chưa nghe nên lời gọi chắc chắn chưa làm gì, gọi lại được.
fn is_driver_starting(run: &DriverRun) -> bool {
    !driver_ok(run)
        && run
            .stderr
            .to_ascii_lowercase()
            .contains("daemon is not running")
}

async fn run_driver_once(
    ctx: &ToolContext,
    vm: Option<&Arc<dyn VmExec>>,
    tool: &str,
    args: &Value,
) -> Result<DriverRun, String> {
    let args = with_driver_session(tool, args, &driver_session_label(ctx.session.id().as_str()));
    let Some(vm) = vm else {
        let socket = ctx
            .session
            .gui_driver()
            .map(|(_, socket)| socket)
            .unwrap_or_else(|| GUI_DRIVER_SOCKET.to_string());
        return run_driver_local(ctx, tool, &args, &socket).await;
    };
    let request = VmExecRequest {
        turn_id: ctx.turn_id.clone(),
        command: driver_call_command(tool, &args),
        cwd_host: ctx.workspace.display_root().to_path_buf(),
        timeout: GUI_DRIVER_TIMEOUT,
        session_id: ctx.session.id().clone(),
        tool_call_id: ctx.tool_call_id.clone(),
        progress: None,
    };
    let outcome = vm
        .exec(request, ctx.cancel.clone())
        .await
        .map_err(|error| format!("Không chạy được lệnh cua-driver trong máy ảo: {error}"))?;
    Ok(DriverRun {
        exit_code: outcome.exit_code,
        stdout: String::from_utf8_lossy(&outcome.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&outcome.stderr).into_owned(),
        timed_out: outcome.timed_out,
        cancelled: outcome.cancelled,
        user_cancelled: outcome.user_cancelled,
        rejected: outcome.rejected,
    })
}

fn driver_cancelled_or_timed_out(run: &DriverRun) -> Option<ToolOutcome> {
    if run.cancelled {
        return Some(ToolOutcome::cancelled());
    }
    if run.rejected {
        return Some(ToolOutcome::error(
            "Máy ảo từ chối lệnh cua-driver (guest agent không nhận workload này).",
        ));
    }
    if run.user_cancelled {
        return Some(ToolOutcome::error(
            "Lệnh cua-driver trong máy ảo đã bị người dùng hủy.",
        ));
    }
    if run.timed_out {
        return Some(ToolOutcome::error(
            "Gọi cua-driver trong máy ảo vượt quá thời gian cho phép và đã bị dừng.",
        ));
    }
    None
}

fn driver_ok(run: &DriverRun) -> bool {
    run.exit_code == Some(0)
}

fn is_driver_not_ready(run: &DriverRun) -> bool {
    if driver_ok(run) {
        return false;
    }
    let stderr = run.stderr.to_ascii_lowercase();
    [
        "daemon request",
        "connection refused",
        "no such file or directory",
        "failed to connect",
        "daemon is not running",
        "command not found",
    ]
    .iter()
    .any(|marker| stderr.contains(marker))
}

fn not_ready_message(run: &DriverRun) -> String {
    let stderr = run.stderr.trim();
    let detail = if stderr.is_empty() {
        "daemon cua-driver không phản hồi".to_string()
    } else {
        truncate_bytes(stderr, GUI_ERROR_LIMIT).0
    };
    format!("Phiên GUI chưa sẵn sàng (daemon cua-driver tại {GUI_DRIVER_SOCKET}): {detail}")
}

fn driver_error_detail(run: &DriverRun) -> String {
    let stderr = run.stderr.trim();
    if !stderr.is_empty() {
        return truncate_bytes(stderr, GUI_ERROR_LIMIT).0;
    }
    let stdout = run.stdout.trim();
    if !stdout.is_empty() {
        return truncate_bytes(stdout, GUI_ERROR_LIMIT).0;
    }
    format!("cua-driver thoát với mã {:?}", run.exit_code)
}

fn driver_failure_message(run: &DriverRun) -> String {
    format!(
        "cua-driver báo lỗi (exit {}): {}",
        run.exit_code
            .map(|code| code.to_string())
            .unwrap_or_else(|| "(không rõ)".to_string()),
        driver_error_detail(run)
    )
}

fn parse_driver_json(stdout: &str) -> Result<Value, String> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return Err("cua-driver không in kết quả JSON nào.".to_string());
    }
    serde_json::from_str(trimmed).map_err(|error| {
        let (snippet, _) = truncate_bytes(trimmed, GUI_ERROR_LIMIT);
        format!("cua-driver trả về output không phải JSON ({error}): {snippet}")
    })
}

fn sanitize_driver_stdout(stdout: &str) -> Value {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return Value::Null;
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(value) => sanitize_driver_output(value),
        Err(_) => Value::String(truncate_bytes(trimmed, GUI_DELIVERY_LIMIT).0),
    }
}

struct WindowStateSummary {
    payload: Value,
    snapshot_id: Option<String>,
    since_status: Option<String>,
    truncated: bool,
}

fn summarize_window_state(raw: Value) -> WindowStateSummary {
    let value = sanitize_driver_output(raw);
    let Some(obj) = value.as_object() else {
        return WindowStateSummary {
            payload: value,
            snapshot_id: None,
            since_status: None,
            truncated: false,
        };
    };
    let text = |key: &str| obj.get(key).and_then(Value::as_str).map(str::to_owned);
    let snapshot_id = text("snapshot_id");
    let since_status = text("since_status");
    let mut truncated = obj
        .get("truncated")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut out = Map::new();
    for key in ["snapshot_id", "window_id", "window_title", "app_name"] {
        if let Some(value) = obj.get(key) {
            out.insert(key.to_string(), value.clone());
        }
    }
    let mut remaining = GUI_TREE_LIMIT;
    for key in ["tree_markdown", "tree_diff"] {
        if let Some(text_value) = obj.get(key).and_then(Value::as_str) {
            let (cut_text, cut) = truncate_bytes(text_value, remaining);
            if cut {
                truncated = true;
            }
            remaining = remaining.saturating_sub(cut_text.len());
            out.insert(key.to_string(), Value::String(cut_text));
        }
    }
    if let Some(value) = obj.get("since_status") {
        out.insert("since_status".to_string(), value.clone());
    }
    if let Some(value) = obj.get("diff_counts") {
        out.insert("diff_counts".to_string(), value.clone());
    }
    out.insert("truncated".to_string(), Value::Bool(truncated));
    WindowStateSummary {
        payload: Value::Object(out),
        snapshot_id,
        since_status,
        truncated,
    }
}

fn reduced_windows(windows: &Value) -> Vec<Value> {
    windows
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|window| {
            let obj = window.as_object()?;
            let mut out = Map::new();
            for key in ["pid", "window_id", "app_name", "title", "bounds"] {
                if let Some(value) = obj.get(key) {
                    out.insert(key.to_string(), value.clone());
                }
            }
            Some(Value::Object(out))
        })
        .collect()
}

fn learn(ctx: &ToolContext, state: &Value) {
    ctx.session
        .gui_screen()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .learn(state);
}

async fn execute_observe(ctx: &ToolContext, args: Value) -> ToolOutcome {
    let params: GuiObserveParams = match serde_json::from_value(args) {
        Ok(params) => params,
        Err(error) => return ToolOutcome::error(format!("Tham số không hợp lệ: {error}")),
    };
    if let Some(pid) = params.pid
        && (pid == 0 || pid > u64::from(u32::MAX))
    {
        return ToolOutcome::error("`pid` phải là số nguyên dương trong phạm vi u32.".to_string());
    }
    if let Some(max_elements) = params.max_elements
        && !(1..=250).contains(&max_elements)
    {
        return ToolOutcome::error("`max_elements` phải trong khoảng 1..=250.".to_string());
    }
    let vm = ctx.vm.clone();
    if vm.is_none() && !ctx.session.is_guest_mode() {
        return ToolOutcome::error(HOST_ONLY_MESSAGE);
    }

    let Some(pid) = params.pid else {
        let run = match run_driver(ctx, vm.as_ref(), "list_windows", &json!({})).await {
            Ok(run) => run,
            Err(message) => return ToolOutcome::error(message),
        };
        if let Some(outcome) = driver_cancelled_or_timed_out(&run) {
            return outcome;
        }
        if !driver_ok(&run) {
            if is_driver_not_ready(&run) {
                return ToolOutcome::error(not_ready_message(&run));
            }
            return ToolOutcome::error(driver_failure_message(&run));
        }
        let raw = match parse_driver_json(&run.stdout) {
            Ok(value) => value,
            Err(message) => return ToolOutcome::error(message),
        };
        let sanitized = sanitize_driver_output(raw);
        let windows = reduced_windows(sanitized.get("windows").unwrap_or(&Value::Null));
        let (windows_value, truncated) = bound_json(Value::Array(windows), GUI_WINDOWS_LIMIT);
        let payload = json!({
            "windows": windows_value,
            "hint": "Gọi lại gui_observe với `pid` của cửa sổ để lấy cây accessibility và snapshot_id.",
            "truncated": truncated,
        });
        return ToolOutcome::ok(payload.to_string());
    };

    let mut call_args = json!({
        "pid": pid,
        "include_screenshot": false,
        "tree_format": "markdown",
    });
    if let Some(window_id) = params.window_id {
        call_args["window_id"] = json!(window_id);
    }
    if let Some(query) = params.query {
        call_args["query"] = json!(query);
    }
    if let Some(since) = params.since {
        call_args["since"] = json!(since);
    }
    if let Some(max_elements) = params.max_elements {
        call_args["max_elements"] = json!(max_elements);
    }
    let run = match run_driver(ctx, vm.as_ref(), "get_window_state", &call_args).await {
        Ok(run) => run,
        Err(message) => return ToolOutcome::error(message),
    };
    if let Some(outcome) = driver_cancelled_or_timed_out(&run) {
        return outcome;
    }
    if !driver_ok(&run) {
        if is_driver_not_ready(&run) {
            return ToolOutcome::error(not_ready_message(&run));
        }
        return ToolOutcome::error(driver_failure_message(&run));
    }
    let raw = match parse_driver_json(&run.stdout) {
        Ok(value) => value,
        Err(message) => return ToolOutcome::error(message),
    };
    learn(ctx, &raw);
    let summary = summarize_window_state(raw);
    ToolOutcome::ok(summary.payload.to_string())
}

struct ActCall {
    action: GuiActAction,
    tool: &'static str,
    args: Value,
    verify: bool,
    pid: Option<u64>,
    window_id: Option<u64>,
    baseline_snapshot: Option<String>,
    launch_app: bool,
}

fn parse_element_token(token: &str) -> Result<(String, String), String> {
    let token = token.trim();
    let Some((snapshot_id, index)) = token.split_once(':') else {
        return Err(
            "`element_token` phải có dạng <snapshot_id>:N (ví dụ s00000001:3).".to_string(),
        );
    };
    if snapshot_id.is_empty() || index.is_empty() || !index.chars().all(|c| c.is_ascii_digit()) {
        return Err(
            "`element_token` phải có dạng <snapshot_id>:N (ví dụ s00000001:3).".to_string(),
        );
    }
    Ok((token.to_string(), snapshot_id.to_string()))
}

fn ensure_allowed(
    action: GuiActAction,
    present: &[(&str, bool)],
    allowed: &[&str],
) -> Result<(), String> {
    for (name, is_present) in present {
        if *is_present && !allowed.contains(name) {
            return Err(format!(
                "Tham số `{name}` không dùng cho action `{}`.",
                action.as_str()
            ));
        }
    }
    Ok(())
}

fn validate_coordinates(
    action: GuiActAction,
    window_id: Option<u64>,
    x: Option<u64>,
    y: Option<u64>,
) -> Result<(), String> {
    match (x, y) {
        (Some(_), Some(_)) => {
            if window_id.is_none() {
                return Err(format!(
                    "Thiếu `window_id` khi dùng tọa độ `x`,`y` cho action `{}`.",
                    action.as_str()
                ));
            }
            Ok(())
        }
        (None, None) => Ok(()),
        _ => Err(format!(
            "Phải truyền đủ cả `x` và `y` cho action `{}`.",
            action.as_str()
        )),
    }
}

fn build_act_call(params: GuiActParams) -> Result<ActCall, String> {
    let GuiActParams {
        action,
        pid,
        window_id,
        element_token,
        x,
        y,
        text,
        key,
        keys,
        direction,
        amount,
        value,
        app,
        args,
        verify,
    } = params;

    if let Some(window_id) = window_id
        && window_id == 0
    {
        return Err("`window_id` phải là số nguyên dương.".to_string());
    }
    let launch_app = matches!(action, GuiActAction::LaunchApp);
    let pid = if launch_app {
        None
    } else {
        let Some(pid) = pid else {
            return Err(format!(
                "Thiếu `pid` cho action `{}`. Hãy gọi gui_observe không `pid` để tìm pid cửa sổ.",
                action.as_str()
            ));
        };
        if pid == 0 || pid > u64::from(u32::MAX) {
            return Err("`pid` phải là số nguyên dương trong phạm vi u32.".to_string());
        }
        Some(pid)
    };

    let present = [
        ("window_id", window_id.is_some()),
        ("element_token", element_token.is_some()),
        ("x", x.is_some()),
        ("y", y.is_some()),
        ("text", text.is_some()),
        ("key", key.is_some()),
        ("keys", keys.is_some()),
        ("direction", direction.is_some()),
        ("amount", amount.is_some()),
        ("value", value.is_some()),
        ("app", app.is_some()),
        ("args", args.is_some()),
    ];

    let mut map = Map::new();
    if let Some(pid) = pid {
        map.insert("pid".to_string(), json!(pid));
    }
    if let Some(window_id) = window_id {
        map.insert("window_id".to_string(), json!(window_id));
    }

    let mut baseline_snapshot = None;
    match action {
        GuiActAction::Click | GuiActAction::DoubleClick | GuiActAction::RightClick => {
            ensure_allowed(action, &present, &["window_id", "element_token", "x", "y"])?;
            let token = match element_token {
                Some(token) => Some(parse_element_token(&token)?),
                None => {
                    if x.is_none() || y.is_none() {
                        return Err(format!(
                            "Action `{}` cần `element_token` hoặc đủ `x`,`y` (kèm `window_id`).",
                            action.as_str()
                        ));
                    }
                    None
                }
            };
            if token.is_some() && (x.is_some() || y.is_some()) {
                return Err(
                    "Chỉ truyền `element_token` hoặc `x`,`y`, không truyền cả hai.".to_string(),
                );
            }
            validate_coordinates(action, window_id, x, y)?;
            if let Some((token, snapshot_id)) = token {
                map.insert("element_token".to_string(), json!(token));
                baseline_snapshot = Some(snapshot_id);
            }
            if let Some(x) = x {
                map.insert("x".to_string(), json!(x));
            }
            if let Some(y) = y {
                map.insert("y".to_string(), json!(y));
            }
        }
        GuiActAction::TypeText => {
            ensure_allowed(
                action,
                &present,
                &["window_id", "element_token", "x", "y", "text"],
            )?;
            let text = text.ok_or_else(|| "Thiếu `text` cho action type_text.".to_string())?;
            let token = element_token
                .map(|token| parse_element_token(&token))
                .transpose()?;
            if token.is_some() && (x.is_some() || y.is_some()) {
                return Err(
                    "Chỉ truyền `element_token` hoặc `x`,`y`, không truyền cả hai.".to_string(),
                );
            }
            validate_coordinates(action, window_id, x, y)?;
            if let Some((token, snapshot_id)) = token {
                map.insert("element_token".to_string(), json!(token));
                baseline_snapshot = Some(snapshot_id);
            }
            if let Some(x) = x {
                map.insert("x".to_string(), json!(x));
            }
            if let Some(y) = y {
                map.insert("y".to_string(), json!(y));
            }
            map.insert("text".to_string(), json!(text));
        }
        GuiActAction::PressKey => {
            ensure_allowed(
                action,
                &present,
                &["window_id", "element_token", "x", "y", "key"],
            )?;
            let key = key.ok_or_else(|| "Thiếu `key` cho action press_key.".to_string())?;
            let key = key.trim();
            if key.is_empty() {
                return Err("`key` không được rỗng.".to_string());
            }
            let token = element_token
                .map(|token| parse_element_token(&token))
                .transpose()?;
            if token.is_some() && (x.is_some() || y.is_some()) {
                return Err(
                    "Chỉ truyền `element_token` hoặc `x`,`y`, không truyền cả hai.".to_string(),
                );
            }
            validate_coordinates(action, window_id, x, y)?;
            if let Some((token, snapshot_id)) = token {
                map.insert("element_token".to_string(), json!(token));
                baseline_snapshot = Some(snapshot_id);
            }
            if let Some(x) = x {
                map.insert("x".to_string(), json!(x));
            }
            if let Some(y) = y {
                map.insert("y".to_string(), json!(y));
            }
            map.insert("key".to_string(), json!(key));
        }
        GuiActAction::Hotkey => {
            ensure_allowed(
                action,
                &present,
                &["window_id", "element_token", "x", "y", "keys"],
            )?;
            let keys = keys.ok_or_else(|| "Thiếu `keys` cho action hotkey.".to_string())?;
            if keys.len() < 2 {
                return Err(
                    "`keys` phải có ít nhất 2 phím (modifier + phím chính), ví dụ [\"ctrl\", \"c\"]."
                        .to_string(),
                );
            }
            let mut cleaned = Vec::with_capacity(keys.len());
            for key in keys {
                let trimmed = key.trim();
                if trimmed.is_empty() {
                    return Err("`keys` không được chứa phím rỗng.".to_string());
                }
                cleaned.push(trimmed.to_string());
            }
            let token = element_token
                .map(|token| parse_element_token(&token))
                .transpose()?;
            if token.is_some() && (x.is_some() || y.is_some()) {
                return Err(
                    "Chỉ truyền `element_token` hoặc `x`,`y`, không truyền cả hai.".to_string(),
                );
            }
            validate_coordinates(action, window_id, x, y)?;
            if let Some((token, snapshot_id)) = token {
                map.insert("element_token".to_string(), json!(token));
                baseline_snapshot = Some(snapshot_id);
            }
            if let Some(x) = x {
                map.insert("x".to_string(), json!(x));
            }
            if let Some(y) = y {
                map.insert("y".to_string(), json!(y));
            }
            map.insert("keys".to_string(), json!(cleaned));
        }
        GuiActAction::Scroll => {
            ensure_allowed(
                action,
                &present,
                &[
                    "window_id",
                    "element_token",
                    "x",
                    "y",
                    "direction",
                    "amount",
                ],
            )?;
            let direction =
                direction.ok_or_else(|| "Thiếu `direction` cho action scroll.".to_string())?;
            let direction = direction.trim().to_ascii_lowercase();
            if !matches!(direction.as_str(), "up" | "down" | "left" | "right") {
                return Err("`direction` của scroll phải là up, down, left hoặc right.".to_string());
            }
            if let Some(amount) = amount
                && !(1..=50).contains(&amount)
            {
                return Err("`amount` của scroll phải trong khoảng 1..=50.".to_string());
            }
            let token = element_token
                .map(|token| parse_element_token(&token))
                .transpose()?;
            if token.is_some() && (x.is_some() || y.is_some()) {
                return Err(
                    "Chỉ truyền `element_token` hoặc `x`,`y`, không truyền cả hai.".to_string(),
                );
            }
            validate_coordinates(action, window_id, x, y)?;
            if let Some((token, snapshot_id)) = token {
                map.insert("element_token".to_string(), json!(token));
                baseline_snapshot = Some(snapshot_id);
            }
            if let Some(x) = x {
                map.insert("x".to_string(), json!(x));
            }
            if let Some(y) = y {
                map.insert("y".to_string(), json!(y));
            }
            map.insert("direction".to_string(), json!(direction));
            if let Some(amount) = amount {
                map.insert("amount".to_string(), json!(amount));
            }
        }
        GuiActAction::SetValue => {
            ensure_allowed(action, &present, &["window_id", "element_token", "value"])?;
            let token = element_token
                .ok_or_else(|| "Thiếu `element_token` cho action set_value.".to_string())?;
            let (token, snapshot_id) = parse_element_token(&token)?;
            let value = value.ok_or_else(|| "Thiếu `value` cho action set_value.".to_string())?;
            map.insert("element_token".to_string(), json!(token));
            map.insert("value".to_string(), json!(value));
            baseline_snapshot = Some(snapshot_id);
        }
        GuiActAction::LaunchApp => {
            ensure_allowed(action, &present, &["app", "args"])?;
            let app = app.ok_or_else(|| "Thiếu `app` cho action launch_app.".to_string())?;
            let app = app.trim();
            if app.is_empty() {
                return Err("`app` không được rỗng.".to_string());
            }
            // cua-driver launch_app nhận `name`, không nhận `pid`.
            map.remove("pid");
            map.remove("window_id");
            map.insert("name".to_string(), json!(app));
            if let Some(args) = args
                && !args.is_empty()
            {
                map.insert("additional_arguments".to_string(), json!(args));
            }
        }
        GuiActAction::BringToFront => {
            ensure_allowed(action, &present, &["window_id"])?;
        }
    }

    Ok(ActCall {
        action,
        tool: action.as_str(),
        args: Value::Object(map),
        verify: verify.unwrap_or(true),
        pid,
        window_id,
        baseline_snapshot,
        launch_app,
    })
}

enum VerifyOutcome {
    Cancelled,
    Done {
        effect: String,
        evidence: Value,
        snapshot_id: Option<String>,
        truncated: bool,
    },
}

fn verify_failed(message: String) -> VerifyOutcome {
    VerifyOutcome::Done {
        effect: "không kiểm chứng được".to_string(),
        evidence: json!({ "error": message }),
        snapshot_id: None,
        truncated: false,
    }
}

async fn verify_act(
    ctx: &ToolContext,
    vm: Option<&Arc<dyn VmExec>>,
    call: &ActCall,
) -> VerifyOutcome {
    if call.launch_app {
        let run = match run_driver(ctx, vm, "list_windows", &json!({})).await {
            Ok(run) => run,
            Err(message) => {
                return verify_failed(format!("không đọc được danh sách cửa sổ: {message}"));
            }
        };
        if run.cancelled {
            return VerifyOutcome::Cancelled;
        }
        if run.timed_out || run.rejected || run.user_cancelled {
            return verify_failed(
                "không kiểm chứng được: lệnh liệt kê cửa sổ bị dừng.".to_string(),
            );
        }
        if !driver_ok(&run) {
            if is_driver_not_ready(&run) {
                return verify_failed(not_ready_message(&run));
            }
            return verify_failed(format!(
                "không đọc được danh sách cửa sổ: {}",
                driver_error_detail(&run)
            ));
        }
        let raw = match parse_driver_json(&run.stdout) {
            Ok(value) => value,
            Err(message) => return verify_failed(message),
        };
        let sanitized = sanitize_driver_output(raw);
        let windows = reduced_windows(sanitized.get("windows").unwrap_or(&Value::Null));
        let has_window = !windows.is_empty();
        let (windows_value, cut) = bound_json(Value::Array(windows), GUI_WINDOWS_LIMIT);
        return VerifyOutcome::Done {
            effect: if has_window {
                "có cửa sổ sau khi chạy launch_app".to_string()
            } else {
                "không thấy cửa sổ nào sau khi chạy launch_app".to_string()
            },
            evidence: json!({ "windows": windows_value }),
            snapshot_id: None,
            truncated: cut,
        };
    }

    let Some(pid) = call.pid else {
        return verify_failed("thiếu `pid` để kiểm chứng.".to_string());
    };
    let baseline = call.baseline_snapshot.as_deref().unwrap_or("latest");
    let mut args = json!({
        "pid": pid,
        "include_screenshot": false,
        "tree_format": "markdown",
        "since": baseline,
    });
    if let Some(window_id) = call.window_id {
        args["window_id"] = json!(window_id);
    }
    let run = match run_driver(ctx, vm, "get_window_state", &args).await {
        Ok(run) => run,
        Err(message) => {
            return verify_failed(format!(
                "không đọc được trạng thái cửa sổ để kiểm chứng: {message}"
            ));
        }
    };
    if run.cancelled {
        return VerifyOutcome::Cancelled;
    }
    if run.timed_out || run.rejected || run.user_cancelled {
        return verify_failed(
            "không kiểm chứng được: lệnh đọc trạng thái cửa sổ bị dừng.".to_string(),
        );
    }
    if !driver_ok(&run) {
        if is_driver_not_ready(&run) {
            return verify_failed(not_ready_message(&run));
        }
        return verify_failed(format!(
            "không đọc được trạng thái cửa sổ để kiểm chứng: {}",
            driver_error_detail(&run)
        ));
    }
    let raw = match parse_driver_json(&run.stdout) {
        Ok(value) => value,
        Err(message) => return verify_failed(message),
    };
    learn(ctx, &raw);
    let summary = summarize_window_state(raw);
    let WindowStateSummary {
        payload,
        snapshot_id,
        since_status,
        truncated,
    } = summary;
    let effect = match since_status.as_deref() {
        Some("no_change") => "không thấy thay đổi".to_string(),
        Some("diff") => "cây accessibility đã thay đổi".to_string(),
        Some(other) => {
            format!("không so sánh được với snapshot cũ ({other}); đã đọc lại toàn bộ cây")
        }
        None => "đã đọc lại cây accessibility".to_string(),
    };
    VerifyOutcome::Done {
        effect,
        evidence: payload,
        snapshot_id,
        truncated,
    }
}

async fn execute_act(ctx: &ToolContext, args: Value) -> ToolOutcome {
    let params: GuiActParams = match serde_json::from_value(args) {
        Ok(params) => params,
        Err(error) => return ToolOutcome::error(format!("Tham số không hợp lệ: {error}")),
    };
    if let Err(reason) = gui_input_allowed(ctx) {
        return ToolOutcome::error(reason);
    }
    let call = match build_act_call(params.clone()) {
        Ok(call) => call,
        Err(message) => return ToolOutcome::error(message),
    };
    if ctx.vm.is_none() && !ctx.session.is_guest_mode() {
        return ToolOutcome::error(HOST_ONLY_MESSAGE);
    }
    let step = steps::draft(ctx, &params);
    let outcome = perform_act(ctx, &call).await;
    steps::record(ctx, step, !outcome.is_error && !outcome.cancelled);
    outcome
}

/// Lệnh chụp cửa sổ ở kích thước gốc khi driver từ chối một điểm x,y vì chưa
/// có ảnh; kích thước gốc để x,y trùng với tọa độ mà `gui_observe` in ra.
fn window_picture_args(args: &Value, stdout: &str) -> Option<Value> {
    let refused = parse_driver_json(stdout).ok()?;
    if refused.get("code")? != "screenshot_context_missing" {
        return None;
    }
    Some(json!({
        "pid": args.get("pid")?,
        "window_id": args.get("window_id")?,
        "include_accessibility_tree": false,
        "max_image_dimension": 0,
    }))
}

async fn perform_act(ctx: &ToolContext, call: &ActCall) -> ToolOutcome {
    let vm = ctx.vm.clone();

    // Kiểm lại quyền điều khiển ngay trước mỗi lần gọi driver thực hiện hành
    // động (kể cả lần thử lại foreground): người dùng có thể giành quyền giữa chừng.
    if let Err(reason) = gui_input_allowed(ctx) {
        return ToolOutcome::error(reason);
    }
    let mut run = match run_driver(ctx, vm.as_ref(), call.tool, &call.args).await {
        Ok(run) => run,
        Err(message) => return ToolOutcome::error(message),
    };
    if let Some(outcome) = driver_cancelled_or_timed_out(&run) {
        return outcome;
    }
    if !driver_ok(&run)
        && let Some(args) = window_picture_args(&call.args, &run.stdout)
    {
        // Driver chỉ nhận điểm x,y trên một ảnh cửa sổ nó đã chụp, còn
        // `gui_observe` không chụp ảnh. Lần gọi trên bị từ chối nên chưa bấm gì.
        if let Err(message) = run_driver(ctx, vm.as_ref(), "get_window_state", &args).await {
            return ToolOutcome::error(message);
        }
        if let Err(reason) = gui_input_allowed(ctx) {
            return ToolOutcome::error(reason);
        }
        run = match run_driver(ctx, vm.as_ref(), call.tool, &call.args).await {
            Ok(run) => run,
            Err(message) => return ToolOutcome::error(message),
        };
        if let Some(outcome) = driver_cancelled_or_timed_out(&run) {
            return outcome;
        }
    }
    let mut foreground_retry = false;
    if !driver_ok(&run)
        && let Some(args) = foreground_retry_args(call.tool, &call.args, &run.stdout)
    {
        if let Err(reason) = gui_input_allowed(ctx) {
            return ToolOutcome::error(reason);
        }
        // Xvfb không có đường nhập nền (đã đo: press_key trả
        // `background_unavailable`); máy ảo là màn hình riêng của phiên nên
        // thử lại một lần ở chế độ foreground như driver khuyên.
        run = match run_driver(ctx, vm.as_ref(), call.tool, &args).await {
            Ok(run) => run,
            Err(message) => return ToolOutcome::error(message),
        };
        if let Some(outcome) = driver_cancelled_or_timed_out(&run) {
            return outcome;
        }
        foreground_retry = true;
    }
    if !driver_ok(&run) {
        if is_driver_not_ready(&run) {
            return ToolOutcome::error(not_ready_message(&run));
        }
        let (driver_result, _) =
            bound_json(sanitize_driver_stdout(&run.stdout), GUI_DELIVERY_LIMIT);
        let mut delivery = json!({
            "ok": false,
            "tool": call.tool,
            "exit_code": run.exit_code,
            "error": driver_error_detail(&run),
        });
        if !driver_result.is_null() {
            delivery["result"] = driver_result;
        }
        let payload = json!({
            "action": call.action.as_str(),
            "tool": call.tool,
            "delivery": delivery,
            "effect": "không rõ (driver báo lỗi)",
        });
        return ToolOutcome::error(payload.to_string());
    }

    let (driver_result, _) = bound_json(sanitize_driver_stdout(&run.stdout), GUI_DELIVERY_LIMIT);
    let mut payload = json!({
        "action": call.action.as_str(),
        "tool": call.tool,
        "delivery": {
            "ok": true,
            "tool": call.tool,
            "result": driver_result,
        },
    });
    if foreground_retry {
        payload["delivery"]["mode"] = json!("foreground");
    }
    if call.verify {
        match verify_act(ctx, vm.as_ref(), call).await {
            VerifyOutcome::Cancelled => return ToolOutcome::cancelled(),
            VerifyOutcome::Done {
                effect,
                evidence,
                snapshot_id,
                truncated,
            } => {
                payload["effect"] = json!(effect);
                payload["evidence"] = evidence;
                payload["truncated"] = json!(truncated);
                if let Some(snapshot_id) = snapshot_id {
                    payload["snapshot_id"] = json!(snapshot_id);
                }
            }
        }
    }
    ToolOutcome::ok(payload.to_string())
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use futures_util::future::BoxFuture;
    use serde_json::{Value, json};
    use tempfile::TempDir;
    use tokio_util::sync::CancellationToken;

    use super::*;
    use windagent_agent::session::{Session, SessionParams};
    use windagent_agent_api::sink::{MemorySink, MemoryWorkspaceSink};
    use windagent_agent_api::tool::Tool;
    use windagent_agent_api::vm_exec::{VmExec, VmExecOutcome, VmExecRequest};
    use windagent_disk::ProfileRoot;
    use windagent_session_api::log::SessionKind;
    use windagent_types::{ModelId, ModelRef, ProviderId, ToolCallId, TurnId};
    use windagent_workspace::registry::WorkspaceRegistry;

    struct FakeReply {
        exit_code: Option<i32>,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    }

    impl FakeReply {
        fn ok(stdout: Value) -> Self {
            Self {
                exit_code: Some(0),
                stdout: stdout.to_string().into_bytes(),
                stderr: Vec::new(),
            }
        }

        fn failed(exit_code: i32, stdout: &str, stderr: &str) -> Self {
            Self {
                exit_code: Some(exit_code),
                stdout: stdout.as_bytes().to_vec(),
                stderr: stderr.as_bytes().to_vec(),
            }
        }
    }

    #[derive(Default)]
    struct FakeVm {
        commands: Mutex<Vec<String>>,
        replies: Mutex<VecDeque<FakeReply>>,
    }

    impl FakeVm {
        fn with_replies(replies: Vec<FakeReply>) -> Arc<Self> {
            Arc::new(Self {
                commands: Mutex::new(Vec::new()),
                replies: Mutex::new(replies.into()),
            })
        }

        fn commands(&self) -> Vec<String> {
            self.commands.lock().expect("commands").clone()
        }
    }

    impl VmExec for FakeVm {
        fn exec<'a>(
            &'a self,
            request: VmExecRequest,
            _cancel: CancellationToken,
        ) -> BoxFuture<'a, Result<VmExecOutcome, String>> {
            Box::pin(async move {
                self.commands
                    .lock()
                    .expect("commands")
                    .push(request.command);
                let reply =
                    self.replies
                        .lock()
                        .expect("replies")
                        .pop_front()
                        .unwrap_or(FakeReply {
                            exit_code: Some(0),
                            stdout: b"{}".to_vec(),
                            stderr: Vec::new(),
                        });
                Ok(VmExecOutcome {
                    sync_note: None,
                    exit_code: reply.exit_code,
                    stdout: reply.stdout,
                    stderr: reply.stderr,
                    truncated: false,
                    timed_out: false,
                    cancelled: false,
                    user_cancelled: false,
                    rejected: false,
                    duration: Duration::from_millis(1),
                })
            })
        }

        fn guest_cwd(&self, _cwd_host: &Path) -> String {
            "/tmp/work".to_string()
        }
    }

    async fn test_env(vm: Option<Arc<dyn VmExec>>) -> (TempDir, Arc<Session>, ToolContext) {
        let dir = tempfile::tempdir().expect("temp dir");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        std::fs::write(repo.join("a.txt"), "a\n").expect("write fixture");
        let profile = ProfileRoot::new(dir.path().join("profile"));
        let registry = WorkspaceRegistry::new(profile);
        let workspace = registry.open(&repo).expect("open workspace");
        let sink = Arc::new(MemorySink::new());
        let session = Session::create(SessionParams {
            services: windagent_agent_testkit::services(),
            workspace: workspace.clone(),
            model_ref: ModelRef {
                provider_id: ProviderId::from("mock"),
                model_id: ModelId::from("mock"),
            },
            title: Some("test".to_string()),
            kind: SessionKind::Main,
            parent_session_id: None,
            sink,
            workspace_sink: Arc::new(MemoryWorkspaceSink::new()),
            log_path: Some(dir.path().join("session.jsonl")),
            log_dir: None,
            record_workspace_id: None,
            context_window: Some(128_000),
            max_steps: None,
            summary_model: None,
            mode: None,
            context: None,
        })
        .await
        .expect("create session");
        let ctx = ToolContext {
            session: session.clone(),
            workspace,
            turn_id: TurnId::from("turn-1"),
            tool_call_id: ToolCallId::from("call-1"),
            cancel: CancellationToken::new(),
            outside_approved: None,
            secret_approved: false,
            network_approved: false,
            bash_job_only_approved: false,
            vm,
        };
        (dir, session, ctx)
    }

    fn base64_decode(text: &str) -> Vec<u8> {
        let value = |c: u8| -> u8 {
            match c {
                b'A'..=b'Z' => c - b'A',
                b'a'..=b'z' => c - b'a' + 26,
                b'0'..=b'9' => c - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => 0,
            }
        };
        let bytes = text.as_bytes();
        let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
        let mut index = 0;
        while index < bytes.len() {
            let a = value(bytes[index]);
            let b = value(bytes[index + 1]);
            let c = if bytes[index + 2] == b'=' {
                0
            } else {
                value(bytes[index + 2])
            };
            let d = if bytes[index + 3] == b'=' {
                0
            } else {
                value(bytes[index + 3])
            };
            let combined =
                (u32::from(a) << 18) | (u32::from(b) << 12) | (u32::from(c) << 6) | u32::from(d);
            out.push(((combined >> 16) & 0xff) as u8);
            if bytes[index + 2] != b'=' {
                out.push(((combined >> 8) & 0xff) as u8);
            }
            if bytes[index + 3] != b'=' {
                out.push((combined & 0xff) as u8);
            }
            index += 4;
        }
        out
    }

    fn command_tool(command: &str) -> &str {
        command
            .strip_prefix("cua-driver call ")
            .and_then(|rest| rest.split_whitespace().next())
            .expect("cua-driver call")
    }

    fn command_args(command: &str) -> Value {
        let start = command
            .find("printf %s '")
            .map(|pos| pos + "printf %s '".len())
            .expect("printf");
        let rest = &command[start..];
        let end = rest.find("' | base64 -d").expect("base64 -d");
        let decoded = base64_decode(&rest[..end]);
        serde_json::from_slice(&decoded).expect("args JSON")
    }

    fn sample_window_state() -> Value {
        json!({
            "app_name": "zenity",
            "bounds_complete": true,
            "capture_id": "capture_abc",
            "coordinate_frame": "window",
            "element_count": 2,
            "elements_complete": true,
            "pid": 148,
            "returned_element_count": 2,
            "screenshot_frame_valid": true,
            "screenshot_height": 233,
            "screenshot_mime_type": "image/png",
            "screenshot_png_b64": "iVBORw0KGgoAAAANSUhEUgAAATYAAADpCAYAAACuoxvnAAAj1UlEQVR4Ae3AA6AkWZbG8f937o3IzKdyS2Oubdu2bdu2bWmMnpZKr54yMyLu+Xa3anqmhztr1a/eeuszzFVXXXXV/x1UgAc96Bauuuqqq/4veMYzbiO46qqrrvq/heCqq6666v8WKs/lqU99GlddddVV/5s87GEP5QGoPB+33HILV1111VX/G9x22208F4Krrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOqqq676v4Xgqquuuur/FoKrrrrqqv9bCK666qqr/m8huOq~~~",
            "screenshot_width": 310,
            "snapshot_id": "s00000001",
            "timeout_ms": 2000,
            "total_element_count": 2,
            "tree_format": "markdown",
            "tree_markdown": "- [0] dialog \"Information\" [actions=[window.close,default.activate]] @(155,116) 310x233\n          - label = \"Information\" @(126,11) 252x22\n              - label = \"xin-chao-windagent\" @(35,16) 71x32\n        - [1] button \"OK\" [actions=[click]] @(126,22) 252x44\n          - label = \"OK\" @(106,12) 212x24\n",
            "tree_markdown_bounds": "center_x,center_y wxh in window screenshot pixels",
            "truncated": false,
            "ui_tree_revision": 1797531622101847_u64,
            "window_bounds": {
                "height": 233,
                "width": 310,
                "x": 485,
                "y": 243
            },
            "window_id": 8388613,
            "window_title": "Information"
        })
    }

    fn sample_list_windows() -> Value {
        json!({
            "windows": [{
                "app_name": "zenity",
                "bounds": {"height": 233, "width": 310, "x": 485, "y": 243},
                "height": 233,
                "is_on_screen": true,
                "pid": 148,
                "title": "Information",
                "width": 310,
                "window_id": 8388613,
                "x": 485,
                "y": 243,
                "z_index": 0
            }]
        })
    }

    #[test]
    fn driver_call_command_an_toan_qua_base64() {
        let args = json!({
            "text": "x'\"$() `id` $(touch /tmp/pwned)\nTiếng Việt 🚀",
            "path": "a; rm -rf /",
        });
        let command = driver_call_command("type_text", &args);
        let payload = serde_json::to_string(&args).expect("serialize");
        let encoded = base64_encode(payload.as_bytes());
        assert_eq!(
            command,
            format!(
                "cua-driver call type_text \"$(printf %s '{encoded}' | base64 -d)\" --socket {GUI_DRIVER_SOCKET}"
            )
        );
        for raw in ["touch", "Tiếng Việt", "rm -rf", "`id`"] {
            assert!(
                !command.contains(raw),
                "payload thô `{raw}` không được nằm ngoài base64: {command}"
            );
        }
        assert!(!command.contains('\n'));
        assert_eq!(command_args(&command), args);
        assert_eq!(command_tool(&command), "type_text");
    }

    #[test]
    #[should_panic(expected = "tool cua-driver không hợp lệ")]
    fn driver_call_command_tu_choi_ten_tool_la() {
        let _ = driver_call_command("click; rm -rf /", &json!({}));
    }

    #[test]
    fn sanitize_driver_output_loc_anh_de_quy_va_giu_truong_khac() {
        let large = "A".repeat(256);
        let input = json!({
            "snapshot_id": "s1",
            "tree_markdown": "button \"OK\"",
            "screenshot_png_b64": "QUJD",
            "image": "QUJD",
            "png": "QUJD",
            "data_b64": "QUJD",
            "screenshot_preview": large,
            "screenshot_width": 310,
            "screenshot_flag": true,
            "screenshot_mime_type": "image/png",
            "nested": {
                "content": [
                    {"type": "image", "data": "QUJD", "mimeType": "image/png"},
                    {"type": "text", "text": "giữ nguyên"}
                ]
            }
        });
        let sanitized = sanitize_driver_output(input);
        for removed in [
            "screenshot_png_b64",
            "image",
            "png",
            "data_b64",
            "screenshot_preview",
        ] {
            assert!(
                sanitized.get(removed).is_none(),
                "phải lọc khóa {removed}: {sanitized}"
            );
        }
        assert_eq!(sanitized["snapshot_id"], json!("s1"));
        assert_eq!(sanitized["tree_markdown"], json!("button \"OK\""));
        assert_eq!(sanitized["screenshot_width"], json!(310));
        assert_eq!(sanitized["screenshot_mime_type"], json!("image/png"));
        assert!(sanitized["nested"]["content"][0].get("data").is_none());
        assert_eq!(
            sanitized["nested"]["content"][1]["text"],
            json!("giữ nguyên")
        );
    }

    #[tokio::test]
    async fn gui_observe_lia_cua_so_roi_doc_cay_va_loc_anh() {
        let fake = FakeVm::with_replies(vec![
            FakeReply::ok(sample_list_windows()),
            FakeReply::ok(sample_window_state()),
        ]);
        let vm: Arc<dyn VmExec> = fake.clone();
        let (_dir, _session, ctx) = test_env(Some(vm)).await;

        let list = GuiObserve.execute(&ctx, json!({})).await;
        assert!(!list.is_error, "{}", list.text);
        let list_commands = fake.commands();
        assert_eq!(list_commands.len(), 1);
        assert_eq!(command_tool(&list_commands[0]), "list_windows");
        assert_eq!(command_args(&list_commands[0]), json!({}));
        let list_payload: Value = serde_json::from_str(&list.text).expect("JSON");
        assert_eq!(list_payload["windows"][0]["pid"], json!(148));
        assert_eq!(list_payload["windows"][0]["window_id"], json!(8388613));
        assert_eq!(list_payload["windows"][0]["title"], json!("Information"));
        assert_eq!(list_payload["windows"][0]["bounds"]["width"], json!(310));
        assert!(
            list_payload["hint"]
                .as_str()
                .is_some_and(|hint| hint.contains("pid"))
        );

        let observed = GuiObserve
            .execute(
                &ctx,
                json!({
                    "pid": 148,
                    "window_id": 8388613,
                    "query": "OK",
                    "since": "s00000000",
                    "max_elements": 10
                }),
            )
            .await;
        assert!(!observed.is_error, "{}", observed.text);
        let commands = fake.commands();
        assert_eq!(commands.len(), 2);
        assert_eq!(command_tool(&commands[1]), "get_window_state");
        let args = command_args(&commands[1]);
        assert_eq!(args["pid"], json!(148));
        assert_eq!(args["window_id"], json!(8388613));
        assert_eq!(args["query"], json!("OK"));
        assert_eq!(args["since"], json!("s00000000"));
        assert_eq!(args["max_elements"], json!(10));
        assert_eq!(args["include_screenshot"], json!(false));
        assert_eq!(args["tree_format"], json!("markdown"));

        assert!(
            !observed.text.contains("iVBORw0KGgo"),
            "ảnh base64 phải bị lọc khỏi kết quả"
        );
        let payload: Value = serde_json::from_str(&observed.text).expect("JSON");
        assert_eq!(payload["snapshot_id"], json!("s00000001"));
        assert_eq!(payload["window_id"], json!(8388613));
        assert_eq!(payload["window_title"], json!("Information"));
        assert_eq!(payload["app_name"], json!("zenity"));
        assert_eq!(payload["truncated"], json!(false));
        assert!(
            payload["tree_markdown"]
                .as_str()
                .is_some_and(|tree| tree.contains("xin-chao-windagent"))
        );
    }

    #[tokio::test]
    async fn gui_observe_cat_cay_qua_dai_va_bao_truncated() {
        let mut state = sample_window_state();
        state["tree_markdown"] = json!("x".repeat(GUI_TREE_LIMIT * 3));
        let fake = FakeVm::with_replies(vec![FakeReply::ok(state)]);
        let vm: Arc<dyn VmExec> = fake.clone();
        let (_dir, _session, ctx) = test_env(Some(vm)).await;

        let outcome = GuiObserve.execute(&ctx, json!({"pid": 148})).await;
        assert!(!outcome.is_error, "{}", outcome.text);
        let payload: Value = serde_json::from_str(&outcome.text).expect("JSON");
        assert_eq!(payload["truncated"], json!(true));
        let tree = payload["tree_markdown"].as_str().expect("tree");
        assert_eq!(tree.len(), GUI_TREE_LIMIT);
        assert!(outcome.text.len() < 16 * 1024);
    }

    struct StepsTo(tokio::sync::mpsc::UnboundedSender<windagent_agent_api::GuiStep>);

    impl windagent_agent_api::tool::session::GuiRecorder for StepsTo {
        fn record(&self, step: windagent_agent_api::GuiStep) {
            let _ = self.0.send(step);
        }
    }

    #[tokio::test]
    async fn gui_act_ghi_nhat_ky_ten_phan_tu_toa_do_man_hinh_va_anh() {
        let starting = FakeReply {
            exit_code: Some(1),
            stdout: Vec::new(),
            stderr: b"Cua Driver daemon is not running".to_vec(),
        };
        let fake = FakeVm::with_replies(vec![
            starting,
            FakeReply::ok(sample_window_state()),
            FakeReply::ok(json!({"effect": "delivered"})),
            FakeReply::ok(json!({
                "screen_width": 1280,
                "screen_height": 720,
                "screenshot_png_b64": "iVBORw0KGgo=",
                "windows": [],
            })),
        ]);
        let vm: Arc<dyn VmExec> = fake.clone();
        let (_dir, session, ctx) = test_env(Some(vm)).await;
        let (sent, mut steps) = tokio::sync::mpsc::unbounded_channel();
        session.set_gui_recorder(Arc::new(StepsTo(sent)));

        // Daemon chưa nghe ở lần gọi đầu: công cụ tự chờ rồi gọi lại.
        let seen = GuiObserve.execute(&ctx, json!({"pid": 148})).await;
        assert!(!seen.is_error, "{}", seen.text);
        let acted = GuiAct
            .execute(
                &ctx,
                json!({
                    "action": "click",
                    "pid": 148,
                    "element_token": "s00000001:1",
                    "verify": false
                }),
            )
            .await;
        assert!(!acted.is_error, "{}", acted.text);

        let step = steps.recv().await.expect("một bước");
        assert_eq!(step.summary, "Bấm “OK”");
        // Tâm nút (126,22) trong cửa sổ đặt ở (485,243).
        assert_eq!((step.x, step.y), (Some(611), Some(265)));
        assert_eq!(
            (step.screen_width, step.screen_height),
            (Some(1280), Some(720))
        );
        assert_eq!(step.screen_png_b64.as_deref(), Some("iVBORw0KGgo="));
        assert!(step.ok && !step.secret);
        assert_eq!(step.tool_call_id, ctx.tool_call_id);
        let tools: Vec<_> = fake
            .commands()
            .iter()
            .map(|c| command_tool(c).to_owned())
            .collect();
        assert_eq!(
            tools,
            [
                "get_window_state",
                "get_window_state",
                "click",
                "get_desktop_state"
            ]
        );
        assert!(
            fake.commands()
                .iter()
                .all(|command| is_driver_command(command))
        );
        assert!(!is_driver_command("cua-driver --version"));
    }

    #[tokio::test]
    async fn bam_theo_diem_tu_chup_cua_so_khi_driver_doi_anh() {
        let refused = FakeReply {
            exit_code: Some(1),
            stdout: json!({"code": "screenshot_context_missing", "reason": "no_screenshot"})
                .to_string()
                .into_bytes(),
            stderr: Vec::new(),
        };
        let fake = FakeVm::with_replies(vec![
            refused,
            FakeReply::ok(json!({"screenshot_png_b64": "iVBORw0KGgo="})),
            FakeReply::ok(json!({"effect": "delivered"})),
        ]);
        let vm: Arc<dyn VmExec> = fake.clone();
        let (_dir, _session, ctx) = test_env(Some(vm)).await;
        let args = json!({
            "action": "click", "pid": 1, "window_id": 7, "x": 20, "y": 30, "verify": false
        });
        let outcome = GuiAct.execute(&ctx, args).await;
        assert!(!outcome.is_error, "{}", outcome.text);
        let commands = fake.commands();
        let tools: Vec<_> = commands
            .iter()
            .map(|c| command_tool(c).to_owned())
            .collect();
        assert_eq!(tools, ["click", "get_window_state", "click"]);
        assert_eq!(command_args(&commands[1])["max_image_dimension"], json!(0));
    }

    #[tokio::test]
    async fn chu_go_vao_o_mat_khau_khong_ra_khoi_cong_cu() {
        let fake = FakeVm::with_replies(vec![FakeReply::ok(json!({
            "snapshot_id": "s1",
            "window_id": 7,
            "tree_markdown": "- [0] dialog \"Đăng nhập\"\n  - [1] password text @(5,5) 9x9",
        }))]);
        let vm: Arc<dyn VmExec> = fake.clone();
        let (_dir, session, ctx) = test_env(Some(vm)).await;
        let (sent, mut steps) = tokio::sync::mpsc::unbounded_channel();
        session.set_gui_recorder(Arc::new(StepsTo(sent)));
        GuiObserve.execute(&ctx, json!({"pid": 1})).await;
        for args in [
            json!({"action": "type_text", "pid": 1, "element_token": "s1:1", "text": "bimat"}),
            json!({"action": "type_text", "pid": 1, "window_id": 7, "text": "bimat"}),
            json!({"action": "press_key", "pid": 1, "window_id": 7, "key": "b"}),
        ] {
            GuiAct.execute(&ctx, args).await;
            let step = steps.recv().await.expect("một bước");
            assert!(step.secret);
            assert_eq!(step.text, None);
            assert!(!step.summary.contains("bimat"), "{}", step.summary);
        }
    }

    #[tokio::test]
    async fn gui_act_click_bang_token_roi_kiem_chung_bang_since() {
        let fake = FakeVm::with_replies(vec![
            FakeReply::ok(json!({"effect": "delivered", "path": "accessibility"})),
            FakeReply::ok(json!({
                "app_name": "zenity",
                "snapshot_id": "s00000002",
                "window_id": 8388613,
                "window_title": "Information",
                "since": "s00000001",
                "since_status": "diff",
                "tree_diff": "~ [1] button \"OK\" [actions=[click]] @(126,22) 252x44",
                "truncated": false,
                "screenshot_png_b64": "iVBORw0KGgoQUJD"
            })),
        ]);
        let vm: Arc<dyn VmExec> = fake.clone();
        let (_dir, _session, ctx) = test_env(Some(vm)).await;

        let outcome = GuiAct
            .execute(
                &ctx,
                json!({
                    "action": "click",
                    "pid": 148,
                    "window_id": 8388613,
                    "element_token": "s00000001:1"
                }),
            )
            .await;
        assert!(!outcome.is_error, "{}", outcome.text);
        let commands = fake.commands();
        assert_eq!(commands.len(), 2);
        assert_eq!(command_tool(&commands[0]), "click");
        let click_args = command_args(&commands[0]);
        assert_eq!(click_args["pid"], json!(148));
        assert_eq!(click_args["window_id"], json!(8388613));
        assert_eq!(click_args["element_token"], json!("s00000001:1"));
        assert!(click_args.get("x").is_none() && click_args.get("y").is_none());

        assert_eq!(command_tool(&commands[1]), "get_window_state");
        let verify_args = command_args(&commands[1]);
        assert_eq!(verify_args["pid"], json!(148));
        assert_eq!(verify_args["window_id"], json!(8388613));
        assert_eq!(verify_args["since"], json!("s00000001"));
        assert_eq!(verify_args["include_screenshot"], json!(false));
        assert_eq!(verify_args["tree_format"], json!("markdown"));

        assert!(!outcome.text.contains("iVBORw0KGgo"));
        let payload: Value = serde_json::from_str(&outcome.text).expect("JSON");
        assert_eq!(payload["delivery"]["ok"], json!(true));
        assert_eq!(payload["delivery"]["tool"], json!("click"));
        assert_eq!(payload["evidence"]["since_status"], json!("diff"));
        assert_eq!(payload["snapshot_id"], json!("s00000002"));
        assert_eq!(payload["truncated"], json!(false));
        assert!(
            payload["effect"]
                .as_str()
                .is_some_and(|effect| effect.contains("thay đổi"))
        );
    }

    #[tokio::test]
    async fn gui_act_khong_thay_doi_thi_effect_bao_khong_thay_thay_doi() {
        let fake = FakeVm::with_replies(vec![
            FakeReply::ok(json!({"effect": "delivered"})),
            FakeReply::ok(json!({
                "app_name": "zenity",
                "snapshot_id": "s00000003",
                "window_id": 8388613,
                "window_title": "Information",
                "since": "s00000002",
                "since_status": "no_change",
                "tree_diff": "no change since s00000002",
                "truncated": false
            })),
        ]);
        let vm: Arc<dyn VmExec> = fake.clone();
        let (_dir, _session, ctx) = test_env(Some(vm)).await;

        let outcome = GuiAct
            .execute(
                &ctx,
                json!({
                    "action": "type_text",
                    "pid": 148,
                    "element_token": "s00000002:1",
                    "text": "xin chào"
                }),
            )
            .await;
        assert!(!outcome.is_error, "{}", outcome.text);
        let payload: Value = serde_json::from_str(&outcome.text).expect("JSON");
        assert_eq!(payload["effect"], json!("không thấy thay đổi"));
        assert_eq!(payload["snapshot_id"], json!("s00000003"));
        let commands = fake.commands();
        assert_eq!(command_tool(&commands[0]), "type_text");
        assert_eq!(command_args(&commands[0])["text"], json!("xin chào"));
        assert_eq!(command_args(&commands[1])["since"], json!("s00000002"));
    }

    #[tokio::test]
    async fn gui_act_thieu_tham_so_hoac_thua_tham_so_khong_goi_vm() {
        let fake = FakeVm::with_replies(vec![]);
        let vm: Arc<dyn VmExec> = fake.clone();
        let (_dir, _session, ctx) = test_env(Some(vm)).await;

        let missing_target = GuiAct
            .execute(&ctx, json!({"action": "click", "pid": 148}))
            .await;
        assert!(missing_target.is_error);
        assert!(
            missing_target.text.contains("element_token") && missing_target.text.contains("x"),
            "{}",
            missing_target.text
        );

        let missing_text = GuiAct
            .execute(&ctx, json!({"action": "type_text", "pid": 148}))
            .await;
        assert!(missing_text.is_error);
        assert!(missing_text.text.contains("text"), "{}", missing_text.text);

        let short_hotkey = GuiAct
            .execute(
                &ctx,
                json!({"action": "hotkey", "pid": 148, "keys": ["ctrl"]}),
            )
            .await;
        assert!(short_hotkey.is_error);
        assert!(
            short_hotkey.text.contains("2 phím"),
            "{}",
            short_hotkey.text
        );

        let extra_param = GuiAct
            .execute(
                &ctx,
                json!({"action": "click", "pid": 148, "element_token": "s1:1", "text": "x"}),
            )
            .await;
        assert!(extra_param.is_error);
        assert!(extra_param.text.contains("`text`"), "{}", extra_param.text);

        let bad_token = GuiAct
            .execute(
                &ctx,
                json!({"action": "click", "pid": 148, "element_token": "sai-token"}),
            )
            .await;
        assert!(bad_token.is_error);
        assert!(bad_token.text.contains("snapshot_id"), "{}", bad_token.text);

        let missing_window_for_coords = GuiAct
            .execute(
                &ctx,
                json!({"action": "click", "pid": 148, "x": 10, "y": 20}),
            )
            .await;
        assert!(missing_window_for_coords.is_error);
        assert!(
            missing_window_for_coords.text.contains("window_id"),
            "{}",
            missing_window_for_coords.text
        );

        let bad_direction = GuiAct
            .execute(
                &ctx,
                json!({"action": "scroll", "pid": 148, "direction": "nghieng"}),
            )
            .await;
        assert!(bad_direction.is_error);
        assert!(
            bad_direction.text.contains("direction"),
            "{}",
            bad_direction.text
        );

        assert!(
            fake.commands().is_empty(),
            "lỗi tham số không được gọi máy ảo: {:?}",
            fake.commands()
        );
    }

    #[tokio::test]
    async fn gui_khong_co_ctx_vm_bao_loi_ro() {
        let (_dir, _session, ctx) = test_env(None).await;

        let observe = GuiObserve.execute(&ctx, json!({})).await;
        assert!(observe.is_error);
        assert_eq!(observe.text, HOST_ONLY_MESSAGE);

        let act = GuiAct
            .execute(
                &ctx,
                json!({"action": "click", "pid": 148, "element_token": "s1:1"}),
            )
            .await;
        assert!(act.is_error);
        assert_eq!(act.text, HOST_ONLY_MESSAGE);
    }

    #[tokio::test]
    async fn gui_act_driver_loi_tra_delivery_loi() {
        let fake = FakeVm::with_replies(vec![FakeReply::failed(
            1,
            "",
            "click: target element not found in snapshot",
        )]);
        let vm: Arc<dyn VmExec> = fake.clone();
        let (_dir, _session, ctx) = test_env(Some(vm)).await;

        let outcome = GuiAct
            .execute(
                &ctx,
                json!({"action": "click", "pid": 148, "element_token": "s00000001:9"}),
            )
            .await;
        assert!(outcome.is_error);
        let commands = fake.commands();
        assert_eq!(commands.len(), 1, "driver lỗi thì không gọi kiểm chứng");
        let payload: Value = serde_json::from_str(&outcome.text).expect("JSON");
        assert_eq!(payload["delivery"]["ok"], json!(false));
        assert!(
            payload["delivery"]["error"]
                .as_str()
                .is_some_and(|error| error.contains("target element not found")),
            "{payload}"
        );
    }

    #[tokio::test]
    async fn gui_driver_chua_san_sang_bao_phien_gui_chua_san_sang() {
        let fake = FakeVm::with_replies(vec![FakeReply::failed(
            1,
            "",
            "Cua Driver daemon request on /run/windagent/cua-driver.sock failed: No such file or directory (os error 2)",
        )]);
        let vm: Arc<dyn VmExec> = fake.clone();
        let (_dir, _session, ctx) = test_env(Some(vm)).await;

        let observe = GuiObserve.execute(&ctx, json!({})).await;
        assert!(observe.is_error);
        assert!(
            observe.text.contains("Phiên GUI chưa sẵn sàng"),
            "{}",
            observe.text
        );

        let fake2 = FakeVm::with_replies(vec![FakeReply::failed(
            1,
            "",
            "Cua Driver daemon request on /run/windagent/cua-driver.sock failed: No such file or directory (os error 2)",
        )]);
        let vm2: Arc<dyn VmExec> = fake2.clone();
        let (_dir2, _session2, ctx2) = test_env(Some(vm2)).await;
        let act = GuiAct
            .execute(
                &ctx2,
                json!({"action": "click", "pid": 148, "element_token": "s00000001:1"}),
            )
            .await;
        assert!(act.is_error);
        assert!(act.text.contains("Phiên GUI chưa sẵn sàng"), "{}", act.text);
    }

    #[tokio::test]
    async fn gui_act_launch_app_kiem_chung_bang_list_windows() {
        let fake = FakeVm::with_replies(vec![
            FakeReply::ok(json!({"pid": 150, "running": true, "name": "zenity"})),
            FakeReply::ok(sample_list_windows()),
        ]);
        let vm: Arc<dyn VmExec> = fake.clone();
        let (_dir, _session, ctx) = test_env(Some(vm)).await;

        let outcome = GuiAct
            .execute(&ctx, json!({"action": "launch_app", "app": "zenity"}))
            .await;
        assert!(!outcome.is_error, "{}", outcome.text);
        let commands = fake.commands();
        assert_eq!(commands.len(), 2);
        assert_eq!(command_tool(&commands[0]), "launch_app");
        assert_eq!(command_args(&commands[0]), json!({"name": "zenity"}));
        assert_eq!(command_tool(&commands[1]), "list_windows");
        let payload: Value = serde_json::from_str(&outcome.text).expect("JSON");
        assert_eq!(payload["evidence"]["windows"][0]["pid"], json!(148));
        assert_eq!(payload["delivery"]["ok"], json!(true));
    }

    #[tokio::test]
    async fn gui_act_launch_app_truyen_args_va_tu_choi_args_o_action_khac() {
        let fake = FakeVm::with_replies(vec![
            FakeReply::ok(json!({"pid": 151, "running": true, "name": "zenity"})),
            FakeReply::ok(sample_list_windows()),
        ]);
        let vm: Arc<dyn VmExec> = fake.clone();
        let (_dir, _session, ctx) = test_env(Some(vm)).await;
        let outcome = GuiAct
            .execute(
                &ctx,
                json!({"action": "launch_app", "app": "zenity", "args": ["--entry", "--text=Tên"]}),
            )
            .await;
        assert!(!outcome.is_error, "{}", outcome.text);
        let commands = fake.commands();
        assert_eq!(
            command_args(&commands[0]),
            json!({"name": "zenity", "additional_arguments": ["--entry", "--text=Tên"]})
        );
        let rejected = GuiAct
            .execute(
                &ctx,
                json!({"action": "press_key", "pid": 1, "key": "Return", "args": ["x"]}),
            )
            .await;
        assert!(rejected.is_error, "{}", rejected.text);
        assert!(rejected.text.contains("args"), "{}", rejected.text);
        assert_eq!(
            fake.commands().len(),
            2,
            "không được gọi VM khi tham số sai"
        );
    }

    #[test]
    fn thu_lai_foreground_khi_driver_bao_background_unavailable() {
        let refused = r#"{"code":"background_unavailable","effect":"refused","escalation":{"recommended":"foreground"}}"#;
        let args = foreground_retry_args("press_key", &json!({"pid": 1, "key": "Escape"}), refused)
            .expect("phải thử lại");
        assert_eq!(args["delivery_mode"], json!("foreground"));
        assert!(foreground_retry_args("list_windows", &json!({}), refused).is_none());
        assert!(
            foreground_retry_args(
                "press_key",
                &json!({"delivery_mode": "foreground"}),
                refused
            )
            .is_none(),
            "không thử lại vô hạn"
        );
        assert!(foreground_retry_args("press_key", &json!({}), r#"{"code":"other"}"#).is_none());
        assert!(
            foreground_retry_args(
                "press_key",
                &json!({}),
                r#"{"escalation":{"recommended":"foreground"}}"#
            )
            .is_none(),
            "chỉ thử lại khi code là background_unavailable"
        );
        assert!(foreground_retry_args("press_key", &json!({}), "không phải JSON").is_none());
    }

    #[test]
    fn session_cua_driver_chi_gan_cho_tool_nhan_no_va_on_dinh_theo_phien() {
        let label = driver_session_label("3F2a-9b_C1/xyz");
        assert_eq!(label, "wa-3f2a9bc1xyz");
        assert_eq!(driver_session_label("---"), "wa-session");
        assert_eq!(driver_session_label(&"a".repeat(80)).len(), 3 + 24);
        for tool in [
            "get_window_state",
            "click",
            "type_text",
            "press_key",
            "set_value",
        ] {
            let args = with_driver_session(tool, &json!({"pid": 1}), &label);
            assert_eq!(args["session"], json!(label), "{tool}");
        }
        for tool in ["list_windows", "launch_app", "bring_to_front"] {
            let args = with_driver_session(tool, &json!({"pid": 1}), &label);
            assert!(args.get("session").is_none(), "{tool} không nhận session");
        }
    }

    #[tokio::test]
    async fn registry_chi_co_tool_gui_sau_khi_bat_va_mat_khi_tat() {
        let (_dir, session, _ctx) = test_env(None).await;
        assert!(session.tool("gui_observe").expect("lookup").is_none());
        assert!(session.tool("gui_act").expect("lookup").is_none());

        session.set_gui_enabled(true).expect("enable gui");
        let observe = session
            .tool("gui_observe")
            .expect("lookup")
            .expect("gui_observe phải được đăng ký");
        assert_eq!(observe.manifest().kind, ToolKind::Read);
        let act = session
            .tool("gui_act")
            .expect("lookup")
            .expect("gui_act phải được đăng ký");
        assert_eq!(act.manifest().kind, ToolKind::Other);
        assert!(observe.manifest().description.contains("Nhìn → Làm → Kiểm"));
        assert!(act.manifest().description.contains("Nhìn → Làm → Kiểm"));
        assert!(
            observe
                .manifest()
                .description
                .contains("không bao giờ trả ảnh")
        );

        session.set_gui_enabled(false).expect("disable gui");
        for name in GUI_TOOL_NAMES {
            assert!(
                session.tool(name).expect("lookup").is_none(),
                "{name} phải bị gỡ khi tắt GUI"
            );
        }
    }

    #[tokio::test]
    async fn nguoi_giu_quyen_dieu_khien_chan_gui_act_nhung_khong_chan_gui_observe() {
        let reason = "Người dùng đang giữ quyền điều khiển màn hình máy ảo; chờ họ trả quyền";
        let fake = FakeVm::with_replies(vec![FakeReply::ok(json!({ "windows": [] }))]);
        let vm: Arc<dyn VmExec> = fake.clone();
        let (_dir, session, ctx) = test_env(Some(vm)).await;
        session.set_gui_input_blocked(Some(reason.to_string()));

        let blocked = GuiAct
            .execute(&ctx, json!({ "action": "launch_app", "app": "zenity" }))
            .await;
        assert!(blocked.is_error, "{}", blocked.text);
        assert_eq!(blocked.text, reason);
        assert!(
            fake.commands().is_empty(),
            "không được gọi driver khi bị chặn"
        );

        let observed = GuiObserve.execute(&ctx, json!({})).await;
        assert!(!observed.is_error, "{}", observed.text);
        assert_eq!(fake.commands().len(), 1);

        session.set_gui_input_blocked(None);
        let allowed = GuiAct
            .execute(&ctx, json!({ "action": "launch_app", "app": "zenity" }))
            .await;
        assert!(!allowed.is_error, "{}", allowed.text);
        assert!(
            fake.commands().len() > 1,
            "đã trả quyền thì gui_act chạy lại"
        );
    }

    const RETRY_BLOCK_REASON: &str = "Người dùng đã giành quyền điều khiển màn hình.";

    struct BlockOnFirstCallVm {
        commands: Mutex<Vec<String>>,
        session: Arc<Session>,
    }

    impl VmExec for BlockOnFirstCallVm {
        fn exec<'a>(
            &'a self,
            request: VmExecRequest,
            _cancel: CancellationToken,
        ) -> BoxFuture<'a, Result<VmExecOutcome, String>> {
            Box::pin(async move {
                self.commands
                    .lock()
                    .expect("commands")
                    .push(request.command);
                self.session
                    .set_gui_input_blocked(Some(RETRY_BLOCK_REASON.to_string()));
                Ok(VmExecOutcome {
                    sync_note: None,
                    exit_code: Some(1),
                    stdout: br#"{"code":"background_unavailable","escalation":{"recommended":"foreground"}}"#
                        .to_vec(),
                    stderr: Vec::new(),
                    truncated: false,
                    timed_out: false,
                    cancelled: false,
                    user_cancelled: false,
                    rejected: false,
                    duration: Duration::from_millis(1),
                })
            })
        }

        fn guest_cwd(&self, _cwd_host: &Path) -> String {
            "/tmp/work".to_string()
        }
    }

    #[tokio::test]
    async fn gui_act_kiem_lai_lease_truoc_lan_thu_lai_foreground() {
        let (_dir, session, mut ctx) = test_env(None).await;
        let vm = Arc::new(BlockOnFirstCallVm {
            commands: Mutex::new(Vec::new()),
            session: Arc::clone(&session),
        });
        let vm_exec: Arc<dyn VmExec> = vm.clone();
        ctx.vm = Some(vm_exec);
        let outcome = GuiAct
            .execute(
                &ctx,
                json!({"action": "press_key", "pid": 148, "key": "Return"}),
            )
            .await;
        assert!(outcome.is_error, "{}", outcome.text);
        assert_eq!(outcome.text, RETRY_BLOCK_REASON);
        assert_eq!(
            vm.commands.lock().expect("commands").len(),
            1,
            "bị chặn trước lần thử lại foreground thì không gửi tiếp"
        );
    }

    #[tokio::test]
    async fn gui_act_cua_agent_con_chia_se_co_chan_voi_cha() {
        let reason = "Người dùng đang giữ quyền điều khiển màn hình máy ảo; chờ họ trả quyền";
        let fake = FakeVm::with_replies(vec![
            FakeReply::ok(json!({"pid": 150, "running": true, "name": "zenity"})),
            FakeReply::ok(sample_list_windows()),
        ]);
        let vm: Arc<dyn VmExec> = fake.clone();
        let (dir, parent, ctx) = test_env(Some(Arc::clone(&vm))).await;
        let child = Session::create(SessionParams {
            services: windagent_agent_testkit::services(),
            workspace: ctx.workspace.clone(),
            model_ref: ModelRef {
                provider_id: ProviderId::from("mock"),
                model_id: ModelId::from("mock"),
            },
            title: Some("con".to_string()),
            kind: SessionKind::Subagent,
            parent_session_id: Some(parent.id().clone()),
            sink: Arc::new(MemorySink::new()),
            workspace_sink: Arc::new(MemoryWorkspaceSink::new()),
            log_path: Some(dir.path().join("child.jsonl")),
            log_dir: None,
            record_workspace_id: None,
            context_window: Some(128_000),
            max_steps: None,
            summary_model: None,
            mode: None,
            context: None,
        })
        .await
        .expect("tạo phiên con");
        parent.share_gui_input_blocked(&child);
        let child_ctx = ToolContext {
            session: child.clone(),
            workspace: ctx.workspace.clone(),
            turn_id: TurnId::from("turn-1"),
            tool_call_id: ToolCallId::from("call-child"),
            cancel: CancellationToken::new(),
            outside_approved: None,
            secret_approved: false,
            network_approved: false,
            bash_job_only_approved: false,
            vm: Some(vm),
        };

        parent.set_gui_input_blocked(Some(reason.to_string()));
        let blocked = GuiAct
            .execute(&child_ctx, json!({"action": "launch_app", "app": "zenity"}))
            .await;
        assert!(blocked.is_error, "{}", blocked.text);
        assert_eq!(blocked.text, reason);
        assert!(
            fake.commands().is_empty(),
            "con bị chặn không được gọi driver"
        );

        parent.set_gui_input_blocked(None);
        let allowed = GuiAct
            .execute(&child_ctx, json!({"action": "launch_app", "app": "zenity"}))
            .await;
        assert!(!allowed.is_error, "{}", allowed.text);
        assert_eq!(fake.commands().len(), 2, "cha trả quyền thì con chạy");
    }
}
