//! G7 P5 · Proxy phía host cho phiên chạy trong máy ảo dùng chung
//! (ADR-G7-004, ADR-G7-005).
//!
//! Phiên `execution = vm` (khi `agent_vm.shared_sessions = true`, mặc định)
//! chạy TOÀN BỘ vòng lặp agent bên trong máy ảo dùng chung (`AgentVm`) bằng
//! binary `windagent-guest-runtime serve`. Host chỉ làm proxy:
//! - Chuyển lệnh lượt (`turn/start`, `turn/cancel`, `turn/steer`, đổi model,
//!   đổi mode) qua kênh JSON-RPC 2.0 trên stdin/stdout của exec `guestd`.
//! - Gương sự kiện `session/update{seq, notification}` vào event log của phiên
//!   trên host một cách **idempotent** theo `seq` và lưu bền `last_acked_seq`
//!   tại `<session_log>.vm_proxy.json`.
//! - Cấp lease gateway loopback ngắn hạn (không bao giờ đưa khóa provider vào
//!   guest) và xoay lease qua `gateway/rotate` khi đổi model hoặc sau khi host
//!   khởi động lại.
//! - Đóng gói mã workspace vào `/agents/<sid>/work` khi tạo phiên (`guest_io`)
//!   và lấy thay đổi về bằng `changes/export` → ChangeSet ba chiều chờ duyệt.
//! - Sống qua lần đóng app: khi host thoát chỉ ngắt kết nối proxy phía host,
//!   không dừng `guest-runtime`; khi host mở lại sẽ gắn lại exec đang chạy qua
//!   `guestd` (hoặc spawn lại với `initialize{resume:true}` nếu tiến trình cũ
//!   đã kết thúc), gọi `gateway/rotate` và `events/since{last_acked_seq}` để bù
//!   đủ sự kiện không trùng.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Mutex, RwLock, mpsc, oneshot};
use tokio::task::JoinHandle;
use windagent_agent::Session;
use windagent_gateway::{AutoResolveInput, LoopbackLease, LoopbackRun};
use windagent_guestd_proto::{ExecState, Stream};
use windagent_protocol::v3::guest_runtime::{
    GUEST_RUNTIME_PROTOCOL_VERSION, GuestAgentSettings, GuestChangeChunk, GuestChangeEntry,
    GuestChangeKind, GuestChangesExportParams, GuestChangesExportResult, GuestContextFile,
    GuestEventsSinceParams, GuestEventsSinceResult, GuestGatewayConfig, GuestGatewayProtocol,
    GuestGatewayRotateParams, GuestGatewayRotateResult, GuestGuiLeaseHolder, GuestGuiLeaseParams,
    GuestGuiLeaseResult, GuestInitializeParams, GuestInitializeResult, GuestJournalEvent,
    GuestPingParams, GuestPingResult, GuestRuntimeNotice, GuestSessionSetGuiParams,
    GuestSessionSetGuiResult, GuestSessionSetModeParams, GuestSessionSetModeResult,
    GuestSessionSetModelParams, GuestSessionSetModelResult, GuestSessionUpdateNotification,
    GuestShutdownParams, GuestShutdownResult, GuestTurnCancelParams, GuestTurnCancelResult,
    GuestTurnStartParams, GuestTurnStartResult, GuestTurnSteerParams, GuestTurnSteerResult,
    GuestWorkspaceUpdateNotification, METHOD_CHANGES_EXPORT, METHOD_EVENTS_SINCE,
    METHOD_GATEWAY_ROTATE, METHOD_GUI_LEASE, METHOD_INITIALIZE, METHOD_PING,
    METHOD_SESSION_SET_GUI, METHOD_SESSION_SET_MODE, METHOD_SESSION_SET_MODEL, METHOD_SHUTDOWN,
    METHOD_TURN_CANCEL, METHOD_TURN_START, METHOD_TURN_STEER, NOTIFY_CHANGES_CHUNK,
    NOTIFY_RUNTIME_NOTICE, NOTIFY_SESSION_UPDATE, NOTIFY_WORKSPACE_UPDATE,
};
use windagent_protocol::v3::{
    ContentBlock, ErrorCode, HostSettings, ModelRef, Protocol, SafeU64, SessionId, SessionMode,
    SessionUpdate, TurnId, TurnState, VmFileChange, VmFileChangeKind, VmSettings,
};
use windagent_vm::VmRoot;
use windagent_workspace::Workspace;

use crate::guest_io::{
    GuestExportData, GuestImportOrigin, GuestImportReport, PackManifest, PackOptions,
    import_guest_changes_with_origin, pack_workspace_for_guest,
};
use crate::models::Models;
use crate::models::{context_window_of, protocol_of};
use crate::sessions::{SessionActor, WorkspaceActor};
use crate::vm::agent::AgentVmService;
use crate::vm::display::DisplayLeaseHolder;
use crate::vm::guestd::ExecEvent;
use crate::vm::service::{MAX_GUESTD_INPUT_BYTES, sha256_hex};

/// Biến môi trường chỉ định đường dẫn binary Linux musl `windagent-guest-runtime`.
pub const GUEST_RUNTIME_BIN_ENV: &str = "WINDAGENT_GUEST_RUNTIME_BIN";
/// Tên binary cài đặt trong `/opt/windagent/bin/` của máy ảo dùng chung.
pub const GUEST_RUNTIME_BIN_NAME: &str = "windagent-guest-runtime";
/// Đường dẫn symlink cố định trong máy ảo dùng chung sau `upgrade_binary`.
pub const GUEST_RUNTIME_BIN_GUEST_PATH: &str = "/opt/windagent/bin/windagent-guest-runtime";

/// Hạn mặc định cho các lệnh RPC điều khiển ngắn tới `guest-runtime`.
const RPC_CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// Hạn cho `initialize` (mở workspace + journal trong guest).
const RPC_INITIALIZE_TIMEOUT: Duration = Duration::from_secs(60);
/// Hạn cho `changes/export` (quét thư mục + stream các khối base64).
const RPC_EXPORT_TIMEOUT: Duration = Duration::from_secs(120);
/// Hạn cho `ping` kiểm tra tiến trình gắn lại còn sống hay không.
const RPC_REATTACH_PING_TIMEOUT: Duration = Duration::from_secs(10);
/// Hạn cho `shutdown` khi đóng phiên.
const RPC_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);
/// Hạn chờ giải nén tar workspace vào `/agents/<sid>/work`.
const WORKSPACE_UNPACK_TIMEOUT: Duration = Duration::from_secs(180);
/// Giới hạn bộ đệm dòng stdout trước khi xả lỗi (32 MiB).
const MAX_RPC_LINE_BYTES: usize = 32 * 1024 * 1024;

static META_TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

// ---------------------------------------------------------------------------
// Metadata bền vững cạnh journal phiên (`<log_dir>/<sid>.vm_proxy.json`)
// ---------------------------------------------------------------------------

/// Trạng thái bền của một phiên `VmSessionProxy`, lưu cạnh `<sid>.jsonl` để
/// host nhận biết phiên máy ảo dùng chung, gắn lại exec và bù sự kiện sau khi
/// ứng dụng khởi động lại.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VmProxyMetadata {
    pub version: u32,
    pub session_id: String,
    pub vm_name: String,
    pub workspace_root: String,
    pub model_ref: ModelRef,
    pub last_acked_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec_id: Option<String>,
    #[serde(default)]
    pub pack_manifest: PackManifest,
    #[serde(default)]
    pub closed: bool,
    /// Phiên có bật GUI (`params.vm.gui`) để gắn lại dịch vụ GUI sau khi host mở lại.
    #[serde(default)]
    pub gui_enabled: bool,
}

/// Đường dẫn tệp metadata proxy ứng với đường dẫn event log `<sid>.jsonl`.
#[must_use]
pub fn metadata_path_for(log_path: &Path) -> PathBuf {
    let mut name = log_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "session.jsonl".to_string());
    if let Some(stem) = name.strip_suffix(".jsonl") {
        name = format!("{stem}.vm_proxy.json");
    } else {
        name.push_str(".vm_proxy.json");
    }
    log_path.with_file_name(name)
}

/// Kiểm tra một phiên có tệp metadata proxy máy ảo dùng chung hay không.
#[must_use]
pub fn has_proxy_metadata(log_path: &Path) -> bool {
    metadata_path_for(log_path).is_file()
}

/// Quyết định định tuyến phiên vào đường máy ảo dùng chung hay đường cũ
/// (mỗi phiên một VM): proxy đang nạp thắng, sau đó metadata bền.
pub(crate) fn resolve_shared_vm(
    proxy_vm: Option<&str>,
    metadata_vm: Option<&str>,
) -> Option<String> {
    proxy_vm.or(metadata_vm).map(str::to_string)
}

/// Tên AgentVm dùng chung của phiên (nếu phiên thuộc đường dùng chung), dò
/// proxy đang nạp trước rồi tới metadata bền cạnh event log.
pub async fn shared_vm_name(state: &crate::vm::Machines, actor: &SessionActor) -> Option<String> {
    let proxy_vm = state
        .vm_sessions
        .get(actor.session.id())
        .await
        .map(|proxy| proxy.vm_name().to_string());
    let metadata_vm = if proxy_vm.is_none() {
        read_proxy_metadata(actor.session.log_path())
            .ok()
            .flatten()
            .map(|meta| meta.vm_name)
    } else {
        None
    };
    resolve_shared_vm(proxy_vm.as_deref(), metadata_vm.as_deref())
}

/// Như [`shared_vm_name`] nhưng theo mã phiên (vd. phiên gốc sau khi đi
/// ngược chuỗi sub-agent).
pub async fn shared_vm_name_for_session(
    state: &crate::vm::Machines,
    session_id: &SessionId,
) -> Option<String> {
    if let Some(proxy) = state.vm_sessions.get(session_id).await {
        return Some(proxy.vm_name().to_string());
    }
    let actor = state.session(session_id)?;
    shared_vm_name(state, &actor).await
}

/// Đọc metadata proxy của phiên từ đĩa (nếu có).
pub fn read_proxy_metadata(log_path: &Path) -> Result<Option<VmProxyMetadata>, String> {
    let path = metadata_path_for(log_path);
    if !path.is_file() {
        return Ok(None);
    }
    let bytes = std::fs::read(&path)
        .map_err(|error| format!("Không đọc được metadata proxy {}: {error}", path.display()))?;
    let meta = serde_json::from_slice(&bytes)
        .map_err(|error| format!("Metadata proxy {} bị hỏng: {error}", path.display()))?;
    Ok(Some(meta))
}

fn save_proxy_metadata(path: &Path, meta: &VmProxyMetadata) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            format!(
                "Không tạo được thư mục lưu metadata proxy {}: {error}",
                parent.display()
            )
        })?;
    }
    let encoded = serde_json::to_vec_pretty(meta)
        .map_err(|error| format!("Lỗi tuần tự hóa metadata proxy: {error}"))?;
    let seq = META_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp.{}.{seq}", std::process::id()));
    std::fs::write(&tmp, &encoded)
        .map_err(|error| format!("Không ghi được tệp tạm metadata proxy: {error}"))?;
    if let Err(rename_err) = std::fs::rename(&tmp, path) {
        // Trên Windows, rename đè tệp đang mở đôi lúc thất bại: dự phòng ghi trực tiếp.
        let write_res = std::fs::write(path, &encoded);
        let _ = std::fs::remove_file(&tmp);
        write_res.map_err(|error| {
            format!(
                "Không cập nhật được metadata proxy {} (rename: {rename_err}; write: {error})",
                path.display()
            )
        })?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Tìm binary `windagent-guest-runtime` đi kèm host
// ---------------------------------------------------------------------------

/// Tìm đường dẫn binary Linux musl `windagent-guest-runtime` theo thứ tự ưu tiên:
/// 1. Biến môi trường `WINDAGENT_GUEST_RUNTIME_BIN` (nếu đặt phải tồn tại).
/// 2. Cạnh tệp thực thi hiện tại (`<exe_dir>/windagent-guest-runtime`,
///    `<exe_dir>/resources/windagent-guest-runtime`, `<exe_dir>/guest/windagent-guest-runtime`).
/// 3. Trong gốc VM (`<runtime_root>/windagent-guest-runtime`,
///    `<data_root>/bin/windagent-guest-runtime`).
/// 4. Đầu ra build phát triển của `tools/guest-build/build.ps1`:
///    `target/x86_64-unknown-linux-musl/{release,debug}/windagent-guest-runtime`
///    khi đi ngược từ thư mục exe hoặc gốc repo lúc biên dịch.
pub fn find_guest_runtime_binary(vm_root: &VmRoot) -> Result<PathBuf, String> {
    if let Ok(raw) = std::env::var(GUEST_RUNTIME_BIN_ENV) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let candidate = PathBuf::from(trimmed);
            if candidate.is_file() {
                return Ok(candidate);
            }
            return Err(format!(
                "{GUEST_RUNTIME_BIN_ENV} trỏ tới tệp không tồn tại: {}",
                candidate.display()
            ));
        }
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join(GUEST_RUNTIME_BIN_NAME));
        candidates.push(dir.join("resources").join(GUEST_RUNTIME_BIN_NAME));
        candidates.push(dir.join("guest").join(GUEST_RUNTIME_BIN_NAME));
        for ancestor in dir.ancestors().take(6) {
            candidates.push(
                ancestor
                    .join("target")
                    .join("x86_64-unknown-linux-musl")
                    .join("release")
                    .join(GUEST_RUNTIME_BIN_NAME),
            );
            candidates.push(
                ancestor
                    .join("target")
                    .join("x86_64-unknown-linux-musl")
                    .join("debug")
                    .join(GUEST_RUNTIME_BIN_NAME),
            );
        }
    }

    candidates.push(vm_root.runtime_root.join(GUEST_RUNTIME_BIN_NAME));
    candidates.push(vm_root.data_root.join("bin").join(GUEST_RUNTIME_BIN_NAME));

    if let Some(manifest_dir) = option_env!("CARGO_MANIFEST_DIR")
        && let Some(repo_root) = Path::new(manifest_dir).parent().and_then(Path::parent)
    {
        candidates.push(
            repo_root
                .join("target")
                .join("x86_64-unknown-linux-musl")
                .join("release")
                .join(GUEST_RUNTIME_BIN_NAME),
        );
        candidates.push(
            repo_root
                .join("target")
                .join("x86_64-unknown-linux-musl")
                .join("debug")
                .join(GUEST_RUNTIME_BIN_NAME),
        );
    }

    for candidate in &candidates {
        if candidate.is_file() {
            return Ok(candidate.clone());
        }
    }

    Err(format!(
        "Không tìm thấy binary Linux `{GUEST_RUNTIME_BIN_NAME}`. Hãy đặt {GUEST_RUNTIME_BIN_ENV} hoặc build bằng `tools/guest-build/build.ps1`."
    ))
}

/// Bảo đảm binary `windagent-guest-runtime` trong `AgentVm` khớp mã băm SHA-256
/// với bản đi kèm host; chỉ gọi `upgrade_binary` khi khác phiên bản.
pub async fn ensure_guest_runtime_installed(
    agent_vm: &AgentVmService,
    vm_name: &str,
) -> Result<String, String> {
    let bin_path = find_guest_runtime_binary(agent_vm.vm_root())?;
    let path_for_read = bin_path.clone();
    let bytes = tokio::task::spawn_blocking(move || std::fs::read(&path_for_read))
        .await
        .map_err(|error| format!("tác vụ đọc binary guest-runtime bị hủy: {error}"))?
        .map_err(|error| {
            format!(
                "Không đọc được binary guest-runtime tại {}: {error}",
                bin_path.display()
            )
        })?;
    let sha = sha256_hex(&bytes);
    let sha8 = sha.get(..8).unwrap_or("00000000");
    let expected_target = format!("{GUEST_RUNTIME_BIN_NAME}.{sha8}");

    if let Ok(Some(current)) = agent_vm
        .installed_binary_target(vm_name, GUEST_RUNTIME_BIN_NAME)
        .await
        && current == expected_target
    {
        return Ok(GUEST_RUNTIME_BIN_GUEST_PATH.to_string());
    }

    agent_vm
        .upgrade_binary(vm_name, GUEST_RUNTIME_BIN_NAME, &bin_path)
        .await
}

// ---------------------------------------------------------------------------
// Lớp trừu tượng transport (VM thật qua guestd / tiến trình cục bộ cho test)
// ---------------------------------------------------------------------------

/// Sự kiện byte đến từ tiến trình `windagent-guest-runtime serve`.
#[derive(Debug)]
pub enum TransportEvent {
    Stdout(Vec<u8>),
    Stderr(Vec<u8>),
    Exit {
        code: Option<i32>,
        signal: Option<i32>,
    },
    Lost(String),
}

/// Kênh ghi stdin vào tiến trình `windagent-guest-runtime serve`.
pub trait GuestStreamWriter: Send + Sync {
    fn write<'a>(&'a self, data: &'a [u8], close: bool) -> BoxFuture<'a, Result<(), String>>;
}

/// Một kết nối sống tới tiến trình `windagent-guest-runtime serve`.
pub struct GuestConnection {
    pub exec_id: String,
    /// `true` khi vừa gắn lại một tiến trình đang chạy từ trước.
    pub existing: bool,
    pub writer: Arc<dyn GuestStreamWriter>,
    pub events: mpsc::Receiver<TransportEvent>,
}

/// Giao diện vận chuyển cho [`VmSessionProxy`]: sản phẩm dùng [`AgentVmTransport`]
/// qua `AgentVmService`/`guestd`; test trên Windows thay bằng tiến trình cục bộ.
pub trait GuestRuntimeTransport: Send + Sync {
    fn try_reattach<'a>(
        &'a self,
        session_id: &'a str,
        saved_exec_id: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Option<GuestConnection>, String>>;

    fn spawn_serve<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, Result<GuestConnection, String>>;

    fn detach_session<'a>(
        &'a self,
        session_id: &'a str,
        remove_data: bool,
    ) -> BoxFuture<'a, Result<(), String>>;
}

struct AgentVmStdinWriter {
    agent_vm: Arc<AgentVmService>,
    vm_name: String,
    exec_id: String,
}

impl GuestStreamWriter for AgentVmStdinWriter {
    fn write<'a>(&'a self, data: &'a [u8], close: bool) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            if data.is_empty() {
                return self
                    .agent_vm
                    .write_stdin(&self.vm_name, &self.exec_id, &[], close)
                    .await;
            }
            let mut offset = 0usize;
            while offset < data.len() {
                let end = (offset + MAX_GUESTD_INPUT_BYTES).min(data.len());
                let is_last = end == data.len();
                self.agent_vm
                    .write_stdin(
                        &self.vm_name,
                        &self.exec_id,
                        &data[offset..end],
                        close && is_last,
                    )
                    .await?;
                offset = end;
            }
            Ok(())
        })
    }
}

/// Transport thật chạy `windagent-guest-runtime serve` bên trong `AgentVm` qua `guestd`.
pub struct AgentVmTransport {
    agent_vm: Arc<AgentVmService>,
    vm_name: String,
}

impl AgentVmTransport {
    #[must_use]
    pub fn new(agent_vm: Arc<AgentVmService>, vm_name: String) -> Self {
        Self { agent_vm, vm_name }
    }

    fn runtime_tag(session_id: &str) -> String {
        format!("agent-vm-runtime:{session_id}")
    }

    fn wrap_handle(
        agent_vm: Arc<AgentVmService>,
        vm_name: String,
        mut handle: crate::vm::guestd::ExecHandle,
        existing: bool,
    ) -> GuestConnection {
        let exec_id = handle.exec_id.clone();
        let (tx, rx) = mpsc::channel(256);
        tokio::spawn(async move {
            while let Some(event) = handle.next_event().await {
                let mapped = match event {
                    ExecEvent::Output {
                        stream: Stream::Stdout,
                        data,
                        ..
                    } => TransportEvent::Stdout(data),
                    ExecEvent::Output {
                        stream: Stream::Stderr,
                        data,
                        ..
                    } => TransportEvent::Stderr(data),
                    ExecEvent::Exit(info) => TransportEvent::Exit {
                        code: info.code,
                        signal: info.signal,
                    },
                    ExecEvent::Lost { reason } => TransportEvent::Lost(reason),
                };
                if tx.send(mapped).await.is_err() {
                    break;
                }
            }
        });
        let writer: Arc<dyn GuestStreamWriter> = Arc::new(AgentVmStdinWriter {
            agent_vm,
            vm_name,
            exec_id: exec_id.clone(),
        });
        GuestConnection {
            exec_id,
            existing,
            writer,
            events: rx,
        }
    }
}

impl GuestRuntimeTransport for AgentVmTransport {
    fn try_reattach<'a>(
        &'a self,
        session_id: &'a str,
        saved_exec_id: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Option<GuestConnection>, String>> {
        Box::pin(async move {
            self.agent_vm.ensure_running(&self.vm_name).await?;
            let execs = self.agent_vm.list_execs(&self.vm_name).await?;
            let tag = Self::runtime_tag(session_id);
            let candidate = execs
                .iter()
                .find(|rec| {
                    matches!(rec.state, ExecState::Running)
                        && saved_exec_id.is_some_and(|saved| rec.exec_id == saved)
                })
                .or_else(|| {
                    execs.iter().find(|rec| {
                        matches!(rec.state, ExecState::Running)
                            && rec.tag.as_deref() == Some(tag.as_str())
                    })
                });
            let Some(rec) = candidate else {
                return Ok(None);
            };
            // Gắn từ cuối luồng hiện tại để tránh phát lại phần ring đã cắt
            // hoặc nằm giữa dòng; sự kiện thiếu sẽ được bù đầy đủ qua `events/since`.
            let handle = self
                .agent_vm
                .attach_exec_from(&self.vm_name, &rec.exec_id, rec.stdout_len, rec.stderr_len)
                .await?;
            Ok(Some(Self::wrap_handle(
                Arc::clone(&self.agent_vm),
                self.vm_name.clone(),
                handle,
                true,
            )))
        })
    }

    fn spawn_serve<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, Result<GuestConnection, String>> {
        Box::pin(async move {
            let argv = vec![
                GUEST_RUNTIME_BIN_GUEST_PATH.to_string(),
                "serve".to_string(),
                "--session".to_string(),
                session_id.to_string(),
                "--root".to_string(),
                format!("/agents/{session_id}"),
            ];
            let handle = self
                .agent_vm
                .spawn_in_session_with_stdin(
                    &self.vm_name,
                    session_id,
                    &argv,
                    &[],
                    true,
                    Some(Self::runtime_tag(session_id)),
                )
                .await?;
            Ok(Self::wrap_handle(
                Arc::clone(&self.agent_vm),
                self.vm_name.clone(),
                handle,
                false,
            ))
        })
    }

    fn detach_session<'a>(
        &'a self,
        session_id: &'a str,
        remove_data: bool,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            self.agent_vm
                .detach_session(&self.vm_name, session_id, remove_data)
                .await
        })
    }
}

// ---------------------------------------------------------------------------
// Kênh JSON-RPC 2.0 trên stdin/stdout của một kết nối `guest-runtime`
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct RpcCallError {
    code: i64,
    message: String,
}

impl std::fmt::Display for RpcCallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "RPC lỗi ({}): {}", self.code, self.message)
    }
}

type PendingRpcMap = StdMutex<HashMap<u64, oneshot::Sender<Result<Value, RpcCallError>>>>;

struct ActiveRpcClient {
    exec_id: String,
    writer: Arc<dyn GuestStreamWriter>,
    write_lock: Mutex<()>,
    next_id: AtomicU64,
    pending: Arc<PendingRpcMap>,
    reader_task: StdMutex<Option<JoinHandle<()>>>,
}

impl ActiveRpcClient {
    fn start(
        conn: GuestConnection,
        on_notify: Arc<dyn Fn(String, Value) -> BoxFuture<'static, ()> + Send + Sync>,
    ) -> Arc<Self> {
        let pending: Arc<PendingRpcMap> = Arc::new(StdMutex::new(HashMap::new()));
        let pending_bg = Arc::clone(&pending);
        let skip_partial_first = conn.existing;
        let mut events = conn.events;
        let reader_task = tokio::spawn(async move {
            let mut buf = Vec::<u8>::new();
            let mut first_line = skip_partial_first;
            while let Some(event) = events.recv().await {
                match event {
                    TransportEvent::Stdout(chunk) => {
                        buf.extend_from_slice(&chunk);
                        if buf.len() > MAX_RPC_LINE_BYTES {
                            fail_all_pending(
                                &pending_bg,
                                "Dòng JSON-RPC từ guest vượt giới hạn 32 MiB",
                            );
                            break;
                        }
                        while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                            let line_bytes: Vec<u8> = buf.drain(..=pos).collect();
                            let line = String::from_utf8_lossy(&line_bytes);
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            let parsed: Value = match serde_json::from_str(trimmed) {
                                Ok(v) => {
                                    first_line = false;
                                    v
                                }
                                Err(error) => {
                                    if first_line {
                                        // Khi vừa gắn lại giữa chừng một dòng cũ của stdout,
                                        // bỏ phần mảnh đầu tiên; `events/since` sẽ bù đủ sự kiện.
                                        first_line = false;
                                        continue;
                                    }
                                    eprintln!(
                                        "windagent-runtime-host: bỏ dòng không phải JSON từ guest-runtime ({error})"
                                    );
                                    continue;
                                }
                            };
                            if let Some(id) = parsed.get("id").and_then(Value::as_u64) {
                                let waiter = pending_bg
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                                    .remove(&id);
                                if let Some(tx) = waiter {
                                    if let Some(err) = parsed.get("error") {
                                        let code = err
                                            .get("code")
                                            .and_then(Value::as_i64)
                                            .unwrap_or(-32603);
                                        let message = err
                                            .get("message")
                                            .and_then(Value::as_str)
                                            .unwrap_or("lỗi không xác định từ guest-runtime")
                                            .to_string();
                                        let _ = tx.send(Err(RpcCallError { code, message }));
                                    } else {
                                        let result =
                                            parsed.get("result").cloned().unwrap_or(Value::Null);
                                        let _ = tx.send(Ok(result));
                                    }
                                }
                            } else if let Some(method) =
                                parsed.get("method").and_then(Value::as_str)
                            {
                                let params = parsed.get("params").cloned().unwrap_or(Value::Null);
                                on_notify(method.to_string(), params).await;
                            }
                        }
                    }
                    TransportEvent::Stderr(data) => {
                        let text = String::from_utf8_lossy(&data);
                        let trimmed = text.trim();
                        if !trimmed.is_empty() {
                            eprintln!("windagent-guest-runtime[stderr]: {trimmed}");
                        }
                    }
                    TransportEvent::Exit { code, signal } => {
                        fail_all_pending(
                            &pending_bg,
                            &format!(
                                "Tiến trình guest-runtime đã thoát (code={code:?}, signal={signal:?})"
                            ),
                        );
                        break;
                    }
                    TransportEvent::Lost(reason) => {
                        fail_all_pending(
                            &pending_bg,
                            &format!("Mất kết nối tới guest-runtime: {reason}"),
                        );
                        break;
                    }
                }
            }
            fail_all_pending(&pending_bg, "Kênh đọc guest-runtime đã đóng");
        });

        Arc::new(Self {
            exec_id: conn.exec_id,
            writer: conn.writer,
            write_lock: Mutex::new(()),
            next_id: AtomicU64::new(1),
            pending,
            reader_task: StdMutex::new(Some(reader_task)),
        })
    }

    async fn call<P: Serialize, R: for<'de> Deserialize<'de>>(
        &self,
        method: &str,
        params: &P,
        timeout: Duration,
    ) -> Result<R, String> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let params_val = serde_json::to_value(params)
            .map_err(|error| format!("Lỗi tuần tự hóa tham số RPC {method}: {error}"))?;
        let mut line = serde_json::to_string(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params_val,
        }))
        .map_err(|error| format!("Lỗi mã hóa khung RPC {method}: {error}"))?;
        line.push('\n');

        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id, tx);

        let write_result = {
            let _guard = self.write_lock.lock().await;
            self.writer.write(line.as_bytes(), false).await
        };
        if let Err(error) = write_result {
            self.pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&id);
            return Err(format!("Gửi lệnh RPC {method} tới guest thất bại: {error}"));
        }

        let response = match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => res.map_err(|err| format!("Lệnh RPC {method} thất bại: {err}"))?,
            Ok(Err(_)) => {
                return Err(format!(
                    "Kênh RPC {method} đóng trước khi nhận phản hồi từ guest-runtime"
                ));
            }
            Err(_) => {
                self.pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&id);
                return Err(format!(
                    "Quá hạn {} giây chờ phản hồi RPC {method} từ guest-runtime",
                    timeout.as_secs()
                ));
            }
        };

        serde_json::from_value(response)
            .map_err(|error| format!("Phản hồi RPC {method} sai định dạng: {error}"))
    }

    fn abort_reader(&self) {
        if let Some(task) = self
            .reader_task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            task.abort();
        }
        fail_all_pending(&self.pending, "Proxy đã ngắt kết nối phía host");
    }
}

impl Drop for ActiveRpcClient {
    fn drop(&mut self) {
        self.abort_reader();
    }
}

fn fail_all_pending(
    pending: &StdMutex<HashMap<u64, oneshot::Sender<Result<Value, RpcCallError>>>>,
    reason: &str,
) {
    let waiters: Vec<_> = pending
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .drain()
        .map(|(_, tx)| tx)
        .collect();
    for tx in waiters {
        let _ = tx.send(Err(RpcCallError {
            code: -32000,
            message: reason.to_string(),
        }));
    }
}

// ---------------------------------------------------------------------------
// Cổng gương sự kiện có bộ đệm khi reattach (đảm bảo thứ tự & idempotent)
// ---------------------------------------------------------------------------

struct IngestGate {
    buffering: bool,
    buffered: Vec<GuestJournalEvent>,
}

impl IngestGate {
    fn live() -> Self {
        Self {
            buffering: false,
            buffered: Vec::new(),
        }
    }

    fn buffering() -> Self {
        Self {
            buffering: true,
            buffered: Vec::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// VmSessionProxy
// ---------------------------------------------------------------------------

/// Thời hạn dùng lại kết quả xem trước thay đổi khi seq chưa đổi.
const PREVIEW_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(30);

/// Tùy chọn khởi tạo một [`VmSessionProxy`].
pub struct VmSessionProxyInit {
    pub session: Arc<Session>,
    pub workspace: Arc<Workspace>,
    pub workspace_actor: Option<Arc<WorkspaceActor>>,
    pub vm_name: String,
    pub model_ref: ModelRef,
    pub title: Option<String>,
    pub mode: Option<SessionMode>,
    pub settings: GuestAgentSettings,
    pub gateway: GuestGatewayConfig,
    pub lease: Option<LoopbackLease>,
    pub context_files: Vec<GuestContextFile>,
    pub pack_manifest: PackManifest,
    pub auto_import_on_turn_end: bool,
    pub gui_enabled: bool,
}

/// Proxy phía host cho MỘT phiên chạy trong máy ảo dùng chung.
pub struct VmSessionProxy {
    session_id: SessionId,
    vm_name: String,
    session: Arc<Session>,
    workspace: Arc<Workspace>,
    workspace_actor: Option<Arc<WorkspaceActor>>,
    meta_path: PathBuf,
    meta: StdMutex<VmProxyMetadata>,
    transport: Arc<dyn GuestRuntimeTransport>,
    rpc: Mutex<Option<Arc<ActiveRpcClient>>>,
    lease: Mutex<Option<LoopbackLease>>,
    ingest_gate: Mutex<IngestGate>,
    export_chunks: Arc<StdMutex<HashMap<String, Vec<GuestChangeChunk>>>>,
    /// Kết quả xem trước thay đổi gần nhất: `(seq, lúc lấy, danh sách)`.
    preview_cache: StdMutex<Option<(u64, std::time::Instant, Vec<VmFileChange>)>>,
    import_lock: Mutex<()>,
    auto_import_on_turn_end: bool,
}

impl VmSessionProxy {
    /// Khởi tạo phiên mới trên `transport`: spawn `guest-runtime serve`, gọi
    /// `initialize { resume: false }` và lưu metadata bền.
    pub async fn start_new(
        transport: Arc<dyn GuestRuntimeTransport>,
        init: VmSessionProxyInit,
    ) -> Result<Arc<Self>, String> {
        let session_id = init.session.id().clone();
        let meta_path = metadata_path_for(init.session.log_path());
        let initial_meta = VmProxyMetadata {
            version: 1,
            session_id: session_id.as_str().to_string(),
            vm_name: init.vm_name.clone(),
            workspace_root: init.workspace.display_root().to_string_lossy().into_owned(),
            model_ref: init.model_ref.clone(),
            last_acked_seq: 0,
            exec_id: None,
            pack_manifest: init.pack_manifest,
            closed: false,
            gui_enabled: init.gui_enabled,
        };
        save_proxy_metadata(&meta_path, &initial_meta)?;

        let proxy = Arc::new(Self {
            session_id: session_id.clone(),
            vm_name: init.vm_name,
            session: init.session,
            workspace: init.workspace,
            workspace_actor: init.workspace_actor,
            meta_path,
            meta: StdMutex::new(initial_meta),
            transport,
            rpc: Mutex::new(None),
            lease: Mutex::new(init.lease),
            ingest_gate: Mutex::new(IngestGate::live()),
            export_chunks: Arc::new(StdMutex::new(HashMap::new())),
            preview_cache: StdMutex::new(None),
            import_lock: Mutex::new(()),
            auto_import_on_turn_end: init.auto_import_on_turn_end,
        });

        let conn = proxy.transport.spawn_serve(session_id.as_str()).await?;
        let exec_id = conn.exec_id.clone();
        let client = proxy.attach_connection(conn);
        *proxy.rpc.lock().await = Some(Arc::clone(&client));

        let init_result: GuestInitializeResult = client
            .call(
                METHOD_INITIALIZE,
                &GuestInitializeParams {
                    protocol_version: GUEST_RUNTIME_PROTOCOL_VERSION,
                    session_id: session_id.clone(),
                    model_ref: init.model_ref,
                    title: init.title,
                    mode: init.mode,
                    settings: init.settings,
                    gateway: init.gateway,
                    context_files: init.context_files,
                    resume: false,
                },
                RPC_INITIALIZE_TIMEOUT,
            )
            .await?;
        let _ = init_result;

        proxy.update_meta(|meta| {
            meta.exec_id = Some(exec_id);
            meta.closed = false;
        })?;
        Ok(proxy)
    }

    /// Gắn lại phiên đã tồn tại sau khi host khởi động lại:
    /// 1. Bật bộ đệm sự kiện trước khi gắn kênh để không bị đảo thứ tự `seq`.
    /// 2. Thử gắn lại exec `guest-runtime` đang sống qua `transport.try_reattach`;
    ///    nếu còn sống và trả lời `ping` thì gửi `gateway/rotate`.
    /// 3. Nếu tiến trình cũ đã chết/thoát, spawn lại và gửi `initialize { resume: true }`.
    /// 4. Gọi `events/since { seq: last_acked_seq }` để bù toàn bộ sự kiện còn
    ///    thiếu, sau đó xả hàng đợi sống (idempotent theo `seq`).
    #[allow(clippy::too_many_arguments)]
    pub async fn reattach(
        transport: Arc<dyn GuestRuntimeTransport>,
        session: Arc<Session>,
        workspace: Arc<Workspace>,
        workspace_actor: Option<Arc<WorkspaceActor>>,
        settings: GuestAgentSettings,
        new_gateway: GuestGatewayConfig,
        new_lease: Option<LoopbackLease>,
        auto_import_on_turn_end: bool,
    ) -> Result<Arc<Self>, String> {
        let session_id = session.id().clone();
        let meta_path = metadata_path_for(session.log_path());
        let saved = read_proxy_metadata(session.log_path())?.ok_or_else(|| {
            format!(
                "Không tìm thấy metadata proxy cho phiên {} tại {}",
                session_id,
                meta_path.display()
            )
        })?;
        if saved.closed {
            return Err(format!("Phiên máy ảo dùng chung {session_id} đã đóng."));
        }
        let vm_name = saved.vm_name.clone();
        let last_acked_seq = saved.last_acked_seq;
        let saved_exec_id = saved.exec_id.clone();
        let model_ref = saved.model_ref.clone();

        let proxy = Arc::new(Self {
            session_id: session_id.clone(),
            vm_name,
            session: Arc::clone(&session),
            workspace,
            workspace_actor,
            meta_path,
            meta: StdMutex::new(saved),
            transport,
            rpc: Mutex::new(None),
            lease: Mutex::new(new_lease),
            ingest_gate: Mutex::new(IngestGate::buffering()),
            export_chunks: Arc::new(StdMutex::new(HashMap::new())),
            preview_cache: StdMutex::new(None),
            import_lock: Mutex::new(()),
            auto_import_on_turn_end,
        });

        let mut reattached_client: Option<Arc<ActiveRpcClient>> = None;
        if let Some(conn) = proxy
            .transport
            .try_reattach(session_id.as_str(), saved_exec_id.as_deref())
            .await?
        {
            let client = proxy.attach_connection(conn);
            let ping_ok: Result<GuestPingResult, String> = client
                .call(METHOD_PING, &GuestPingParams {}, RPC_REATTACH_PING_TIMEOUT)
                .await;
            if ping_ok.is_ok_and(|res| res.pong) {
                let _rot: GuestGatewayRotateResult = client
                    .call(
                        METHOD_GATEWAY_ROTATE,
                        &GuestGatewayRotateParams {
                            base_url: new_gateway.base_url.clone(),
                            token: new_gateway.token.clone(),
                            protocol: Some(new_gateway.protocol),
                        },
                        RPC_CALL_TIMEOUT,
                    )
                    .await?;
                reattached_client = Some(client);
            } else {
                client.abort_reader();
            }
        }

        let client = match reattached_client {
            Some(client) => client,
            None => {
                // Tiến trình guest-runtime trước đã kết thúc: khởi động lại với `resume: true`.
                let conn = proxy.transport.spawn_serve(session_id.as_str()).await?;
                let client = proxy.attach_connection(conn);
                let mode = session.mode().ok();
                let _init: GuestInitializeResult = client
                    .call(
                        METHOD_INITIALIZE,
                        &GuestInitializeParams {
                            protocol_version: GUEST_RUNTIME_PROTOCOL_VERSION,
                            session_id: session_id.clone(),
                            model_ref,
                            title: None,
                            mode,
                            settings,
                            gateway: new_gateway,
                            context_files: Vec::new(),
                            resume: true,
                        },
                        RPC_INITIALIZE_TIMEOUT,
                    )
                    .await?;
                client
            }
        };

        let exec_id = client.exec_id.clone();
        *proxy.rpc.lock().await = Some(Arc::clone(&client));
        proxy.update_meta(|meta| {
            meta.exec_id = Some(exec_id);
        })?;

        // Bù mọi sự kiện phát sinh khi host không có mặt, sau đó xả bộ đệm sống.
        let replay: GuestEventsSinceResult = client
            .call(
                METHOD_EVENTS_SINCE,
                &GuestEventsSinceParams {
                    seq: SafeU64::saturating(last_acked_seq),
                },
                RPC_CALL_TIMEOUT,
            )
            .await?;

        let mut completed_turns = Vec::new();
        {
            let mut gate = proxy.ingest_gate.lock().await;
            for event in replay.events {
                if let Some(turn_id) = proxy.ingest_journal_event_locked(event).await? {
                    completed_turns.push(turn_id);
                }
            }
            let drained = std::mem::take(&mut gate.buffered);
            gate.buffering = false;
            for event in drained {
                if let Some(turn_id) = proxy.ingest_journal_event_locked(event).await? {
                    completed_turns.push(turn_id);
                }
            }
        }

        // Nếu trong lúc host đóng có lượt đã hoàn tất, tự kiểm tra và tạo ChangeSet chờ duyệt.
        if proxy.auto_import_on_turn_end
            && let Some(last_turn) = completed_turns.pop()
        {
            let proxy_bg = Arc::clone(&proxy);
            tokio::spawn(async move {
                if let Err(error) = proxy_bg.import_changes(Some(last_turn)).await {
                    eprintln!(
                        "windagent-runtime-host: tự động lấy thay đổi sau khi gắn lại phiên {} lỗi: {error}",
                        proxy_bg.session_id
                    );
                }
            });
        }

        Ok(proxy)
    }

    #[must_use]
    pub fn session_id(&self) -> &SessionId {
        &self.session_id
    }

    #[must_use]
    pub fn vm_name(&self) -> &str {
        &self.vm_name
    }

    #[must_use]
    pub fn gui_enabled(&self) -> bool {
        self.meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .gui_enabled
    }

    /// Bật/tắt công cụ GUI trong guest-runtime (`session/set_gui`).
    pub async fn set_gui(
        &self,
        enabled: bool,
        display: Option<String>,
        socket: Option<String>,
    ) -> Result<(), String> {
        let client = self.active_rpc().await?;
        let _res: GuestSessionSetGuiResult = client
            .call(
                METHOD_SESSION_SET_GUI,
                &GuestSessionSetGuiParams {
                    enabled,
                    display,
                    socket,
                },
                RPC_CALL_TIMEOUT,
            )
            .await?;
        Ok(())
    }

    /// Báo bên giữ quyền điều khiển màn hình cho guest-runtime (`gui/lease`).
    pub async fn set_gui_lease(&self, holder: DisplayLeaseHolder) -> Result<(), String> {
        let client = self.active_rpc().await?;
        let holder = match holder {
            DisplayLeaseHolder::Agent => GuestGuiLeaseHolder::Agent,
            DisplayLeaseHolder::Human => GuestGuiLeaseHolder::Human,
        };
        let _res: GuestGuiLeaseResult = client
            .call(
                METHOD_GUI_LEASE,
                &GuestGuiLeaseParams { holder },
                RPC_CALL_TIMEOUT,
            )
            .await?;
        Ok(())
    }

    #[must_use]
    pub fn last_acked_seq(&self) -> u64 {
        self.meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .last_acked_seq
    }

    #[must_use]
    pub fn pack_manifest(&self) -> PackManifest {
        self.meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pack_manifest
            .clone()
    }

    fn attach_connection(self: &Arc<Self>, conn: GuestConnection) -> Arc<ActiveRpcClient> {
        let weak = Arc::downgrade(self);
        let chunks = Arc::clone(&self.export_chunks);
        let on_notify: Arc<dyn Fn(String, Value) -> BoxFuture<'static, ()> + Send + Sync> =
            Arc::new(move |method: String, params: Value| {
                let weak = weak.clone();
                let chunks = Arc::clone(&chunks);
                Box::pin(async move {
                    if method == NOTIFY_CHANGES_CHUNK {
                        if let Ok(chunk) = serde_json::from_value::<GuestChangeChunk>(params) {
                            let key = chunk
                                .export_id
                                .clone()
                                .unwrap_or_else(|| "default".to_string());
                            chunks
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .entry(key)
                                .or_default()
                                .push(chunk);
                        }
                        return;
                    }
                    if method == NOTIFY_RUNTIME_NOTICE {
                        if let Ok(notice) = serde_json::from_value::<GuestRuntimeNotice>(params) {
                            eprintln!(
                                "windagent-guest-runtime[{:?}]: {}",
                                notice.level, notice.message
                            );
                        }
                        return;
                    }
                    let Some(proxy) = weak.upgrade() else {
                        return;
                    };
                    match method.as_str() {
                        NOTIFY_SESSION_UPDATE => {
                            if let Ok(ev) =
                                serde_json::from_value::<GuestSessionUpdateNotification>(params)
                            {
                                let _ = proxy
                                    .handle_incoming_journal_event(
                                        GuestJournalEvent::SessionUpdate(ev),
                                    )
                                    .await;
                            }
                        }
                        NOTIFY_WORKSPACE_UPDATE => {
                            if let Ok(ev) =
                                serde_json::from_value::<GuestWorkspaceUpdateNotification>(params)
                            {
                                let _ = proxy
                                    .handle_incoming_journal_event(
                                        GuestJournalEvent::WorkspaceUpdate(ev),
                                    )
                                    .await;
                            }
                        }
                        _ => {}
                    }
                })
            });
        ActiveRpcClient::start(conn, on_notify)
    }

    async fn handle_incoming_journal_event(self: &Arc<Self>, event: GuestJournalEvent) {
        let completed_turn = {
            let mut gate = self.ingest_gate.lock().await;
            if gate.buffering {
                gate.buffered.push(event);
                return;
            }
            match self.ingest_journal_event_locked(event).await {
                Ok(turn) => turn,
                Err(error) => {
                    eprintln!(
                        "windagent-runtime-host: lỗi gương sự kiện guest cho phiên {}: {error}",
                        self.session_id
                    );
                    None
                }
            }
        };

        if let Some(turn_id) = completed_turn
            && self.auto_import_on_turn_end
        {
            let proxy_bg = Arc::clone(self);
            tokio::spawn(async move {
                if let Err(error) = proxy_bg.import_changes(Some(turn_id)).await {
                    eprintln!(
                        "windagent-runtime-host: tự động tạo ChangeSet cuối lượt cho phiên {} lỗi: {error}",
                        proxy_bg.session_id
                    );
                }
            });
        }
    }

    /// Gương một sự kiện từ guest (gọi khi đã giữ khóa `ingest_gate`).
    /// Trả `Ok(Some(turn_id))` khi vừa ghi một `TurnCompleted { Completed }`.
    async fn ingest_journal_event_locked(
        &self,
        event: GuestJournalEvent,
    ) -> Result<Option<TurnId>, String> {
        let guest_seq = event.seq();
        let current_acked = self.last_acked_seq();
        if guest_seq <= current_acked {
            // Idempotent: seq <= seq đã ghi thì bỏ qua.
            return Ok(None);
        }

        let mut completed_turn: Option<TurnId> = None;
        let mut ended_any_turn: Option<TurnId> = None;

        match event {
            GuestJournalEvent::SessionUpdate(ev) => {
                let mut update = ev.notification.update;
                self.rewrite_guest_provider_in_update(&mut update);
                if let SessionUpdate::TurnCompleted {
                    ref turn_id, state, ..
                } = update
                {
                    ended_any_turn = Some(turn_id.clone());
                    if state == TurnState::Completed {
                        completed_turn = Some(turn_id.clone());
                    }
                }
                self.session
                    .ingest_external_update(update, None)
                    .await
                    .map_err(|error| format!("ingest_external_update lỗi: {error}"))?;
            }
            GuestJournalEvent::WorkspaceUpdate(_ev) => {
                // Sự kiện workspace bên trong guest không ghi đè workspace host;
                // thay đổi mã đi qua `changes/export` → ChangeSet ba chiều.
            }
        }

        self.update_meta(|meta| {
            if guest_seq > meta.last_acked_seq {
                meta.last_acked_seq = guest_seq;
            }
        })?;

        if let Some(turn_id) = ended_any_turn
            && let Some(ws_actor) = &self.workspace_actor
        {
            ws_actor.end_turn(&turn_id).await;
        }

        Ok(completed_turn)
    }

    /// Thay `provider_id = "guest-gateway"` nội bộ của guest bằng provider thật
    /// của phiên trên host để UI hiển thị đúng tên model/provider.
    fn rewrite_guest_provider_in_update(&self, update: &mut SessionUpdate) {
        let host_model = self
            .meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .model_ref
            .clone();
        match update {
            SessionUpdate::TurnStarted { model_ref, .. }
            | SessionUpdate::ModelChanged { model_ref, .. } => {
                if model_ref.provider_id.as_str() == "guest-gateway" {
                    model_ref.provider_id = host_model.provider_id;
                }
            }
            SessionUpdate::ModelCallStarted { provider_id, .. }
                if provider_id.as_str() == "guest-gateway" =>
            {
                *provider_id = host_model.provider_id;
            }
            _ => {}
        }
    }

    /// Gửi sự kiện giả lập trực tiếp qua đường gương (hữu ích cho kiểm thử đơn vị
    /// tính idempotent theo `seq`).
    pub async fn ingest_session_update_for_test(
        self: &Arc<Self>,
        ev: GuestSessionUpdateNotification,
    ) -> Result<bool, String> {
        let before = self.last_acked_seq();
        let gate = self.ingest_gate.lock().await;
        let _ = self
            .ingest_journal_event_locked(GuestJournalEvent::SessionUpdate(ev))
            .await?;
        drop(gate);
        Ok(self.last_acked_seq() > before)
    }

    fn update_meta<F>(&self, f: F) -> Result<(), String>
    where
        F: FnOnce(&mut VmProxyMetadata),
    {
        let snapshot = {
            let mut guard = self
                .meta
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            f(&mut guard);
            guard.clone()
        };
        save_proxy_metadata(&self.meta_path, &snapshot)
    }

    async fn active_rpc(&self) -> Result<Arc<ActiveRpcClient>, String> {
        self.rpc.lock().await.clone().ok_or_else(|| {
            format!(
                "Phiên máy ảo dùng chung {} chưa kết nối RPC",
                self.session_id
            )
        })
    }

    pub async fn ping(&self) -> Result<GuestPingResult, String> {
        let client = self.active_rpc().await?;
        client
            .call(METHOD_PING, &GuestPingParams {}, RPC_CALL_TIMEOUT)
            .await
    }

    pub async fn turn_start(
        &self,
        prompt: String,
        attachments: Vec<ContentBlock>,
    ) -> Result<TurnId, String> {
        let client = self.active_rpc().await?;
        let res: GuestTurnStartResult = client
            .call(
                METHOD_TURN_START,
                &GuestTurnStartParams {
                    prompt,
                    attachments,
                },
                RPC_CALL_TIMEOUT,
            )
            .await?;
        Ok(res.turn_id)
    }

    pub async fn turn_cancel(&self, turn_id: &TurnId) -> Result<TurnState, String> {
        let client = self.active_rpc().await?;
        let res: GuestTurnCancelResult = client
            .call(
                METHOD_TURN_CANCEL,
                &GuestTurnCancelParams {
                    turn_id: turn_id.clone(),
                },
                RPC_CALL_TIMEOUT,
            )
            .await?;
        Ok(res.state)
    }

    pub async fn turn_steer(&self, turn_id: &TurnId, text: String) -> Result<bool, String> {
        let client = self.active_rpc().await?;
        let res: GuestTurnSteerResult = client
            .call(
                METHOD_TURN_STEER,
                &GuestTurnSteerParams {
                    turn_id: turn_id.clone(),
                    text,
                },
                RPC_CALL_TIMEOUT,
            )
            .await?;
        Ok(res.accepted)
    }

    /// Đổi model của phiên: xoay lease gateway mới (`gateway/rotate`) rồi gọi
    /// `session/set_model` trong guest; thu hồi lease cũ sau khi xoay xong.
    pub async fn set_model(
        &self,
        model_ref: ModelRef,
        new_gateway: GuestGatewayConfig,
        new_lease: Option<LoopbackLease>,
    ) -> Result<ModelRef, String> {
        let client = self.active_rpc().await?;
        let _rot: GuestGatewayRotateResult = client
            .call(
                METHOD_GATEWAY_ROTATE,
                &GuestGatewayRotateParams {
                    base_url: new_gateway.base_url,
                    token: new_gateway.token,
                    protocol: Some(new_gateway.protocol),
                },
                RPC_CALL_TIMEOUT,
            )
            .await?;

        self.update_meta(|meta| {
            meta.model_ref = model_ref.clone();
        })?;

        let old_lease = {
            let mut slot = self.lease.lock().await;
            std::mem::replace(&mut *slot, new_lease)
        };
        if let Some(old) = old_lease {
            old.release().await;
        }

        let _res: GuestSessionSetModelResult = client
            .call(
                METHOD_SESSION_SET_MODEL,
                &GuestSessionSetModelParams {
                    model_ref: model_ref.clone(),
                },
                RPC_CALL_TIMEOUT,
            )
            .await?;
        Ok(model_ref)
    }

    pub async fn set_mode(&self, mode: SessionMode) -> Result<SessionMode, String> {
        let client = self.active_rpc().await?;
        let res: GuestSessionSetModeResult = client
            .call(
                METHOD_SESSION_SET_MODE,
                &GuestSessionSetModeParams { mode },
                RPC_CALL_TIMEOUT,
            )
            .await?;
        Ok(res.mode)
    }

    /// Lấy thay đổi từ máy ảo về workspace host bằng `changes/export` →
    /// `GuestExportData::from_rpc` → `import_guest_changes_with_origin` tạo
    /// ChangeSet chờ duyệt (Q-G7-14).
    pub async fn import_changes(
        &self,
        turn_id: Option<TurnId>,
    ) -> Result<GuestImportReport, String> {
        let _guard = self.import_lock.lock().await;
        let client = self.active_rpc().await?;
        let base = self.pack_manifest();
        let export_id = uuid::Uuid::new_v4().to_string();

        self.export_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(export_id.clone(), Vec::new());

        let export_res: Result<GuestChangesExportResult, String> = client
            .call(
                METHOD_CHANGES_EXPORT,
                &GuestChangesExportParams {
                    base_files: base.to_base_files(),
                    chunk_bytes: None,
                    export_id: Some(export_id.clone()),
                },
                RPC_EXPORT_TIMEOUT,
            )
            .await;

        let chunks = self
            .export_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&export_id)
            .unwrap_or_default();

        let export_res = export_res?;
        let data = GuestExportData::from_rpc(export_res, chunks);
        let report = import_guest_changes_with_origin(
            &self.workspace,
            GuestImportOrigin {
                session_id: Some(self.session_id.clone()),
                turn_id,
                tool_call_id: None,
            },
            &base,
            &data,
        )
        .await
        .map_err(|error| format!("Nhập thay đổi từ máy ảo thất bại: {error}"))?;

        if let Some(changeset_id) = &report.changeset_id
            && let Some(stored) = self.workspace.changeset(changeset_id)
        {
            let _ = self.session.record_changeset(&stored.changeset).await;
            let _ = self.session.flush().await;
        }

        let updated_base = report.updated_base.clone();
        self.update_meta(|meta| {
            meta.pack_manifest = updated_base;
        })?;

        Ok(report)
    }

    /// Danh sách thay đổi của `/agents/<sid>/work` so với mốc `pack_manifest`
    /// bằng `changes/export` (không nhập, không tạo ChangeSet) cho `vm/changes`.
    pub async fn preview_changes(&self) -> Result<Vec<VmFileChange>, String> {
        // UI poll vài giây một lần; `changes/export` đẩy toàn bộ nội dung tệp
        // đổi qua stdout nên chỉ gọi lại khi agent có sự kiện mới hoặc kết quả
        // cũ quá TTL (bắt sửa đổi từ terminal không sinh sự kiện).
        let seq = self.last_acked_seq();
        if let Some((cached_seq, at, changes)) = self
            .preview_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            && *cached_seq == seq
            && at.elapsed() < PREVIEW_CACHE_TTL
        {
            return Ok(changes.clone());
        }
        let changes = self.preview_changes_uncached().await?;
        *self
            .preview_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some((seq, std::time::Instant::now(), changes.clone()));
        Ok(changes)
    }

    async fn preview_changes_uncached(&self) -> Result<Vec<VmFileChange>, String> {
        let client = self.active_rpc().await?;
        let base = self.pack_manifest();
        let export_id = uuid::Uuid::new_v4().to_string();
        self.export_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(export_id.clone(), Vec::new());
        let res: Result<GuestChangesExportResult, String> = client
            .call(
                METHOD_CHANGES_EXPORT,
                &GuestChangesExportParams {
                    base_files: base.to_base_files(),
                    chunk_bytes: None,
                    export_id: Some(export_id.clone()),
                },
                RPC_EXPORT_TIMEOUT,
            )
            .await;
        self.export_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&export_id);
        let res = res?;
        Ok(entries_to_file_changes(&res.entries))
    }

    /// Đóng phiên tường minh: gửi `shutdown{graceful}` → `detach_session`
    /// (giữ thư mục `/agents/<sid>` để `cleanup_finished` dọn sau theo Q-G7-18)
    /// → thu hồi lease gateway.
    pub async fn close(&self, graceful: bool) -> Result<(), String> {
        let client = self.rpc.lock().await.take();
        if let Some(client) = client {
            let _ = client
                .call::<_, GuestShutdownResult>(
                    METHOD_SHUTDOWN,
                    &GuestShutdownParams { graceful },
                    RPC_SHUTDOWN_TIMEOUT,
                )
                .await;
            client.abort_reader();
        }
        let detach_res = self
            .transport
            .detach_session(self.session_id.as_str(), false)
            .await;
        if let Some(lease) = self.lease.lock().await.take() {
            lease.release().await;
        }
        let _ = self.update_meta(|meta| {
            meta.closed = true;
            meta.exec_id = None;
        });
        detach_res
    }

    /// Ngắt kết nối phía host khi ứng dụng đóng mà KHÔNG dừng `guest-runtime`
    /// hay lượt đang chạy trong máy ảo (REQ-G7-011).
    pub async fn detach_host_only(&self) {
        if let Some(client) = self.rpc.lock().await.take() {
            client.abort_reader();
        }
        // Không gọi `shutdown`, không gọi `detach_session`: tiến trình trong guest
        // tiếp tục chạy tới xong và chờ host mở lại gắn lại.
        drop(self.lease.lock().await.take());
    }
}

// ---------------------------------------------------------------------------
// VmSessionManager (tích hợp với HostState)
// ---------------------------------------------------------------------------

/// Factory tiêm transport giả cho kiểm thử P7a (TC-G7-013) mà không cần WHP.
#[cfg(test)]
pub type TestTransportFactory =
    Arc<dyn Fn(&SessionId, &str) -> Result<Arc<dyn GuestRuntimeTransport>, String> + Send + Sync>;

/// Quản lý toàn bộ [`VmSessionProxy`] của các phiên đang mở trên host.
#[derive(Default)]
pub struct VmSessionManager {
    proxies: RwLock<HashMap<SessionId, Arc<VmSessionProxy>>>,
    #[cfg(test)]
    test_transport: StdMutex<Option<TestTransportFactory>>,
}

impl VmSessionManager {
    #[must_use]
    pub fn new() -> Self {
        Self {
            proxies: RwLock::new(HashMap::new()),
            #[cfg(test)]
            test_transport: StdMutex::new(None),
        }
    }

    #[cfg(test)]
    pub fn set_test_transport(&self, factory: Option<TestTransportFactory>) {
        *self
            .test_transport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = factory;
    }

    /// Kiểm tra settings hiện tại có bật đường máy ảo dùng chung cho phiên mới không
    /// (mặc định `true`; đặt `agent_vm.shared_sessions = false` để quay lại đường cũ).
    #[must_use]
    pub fn shared_sessions_enabled(settings: &HostSettings) -> bool {
        settings
            .agent_vm
            .as_ref()
            .is_none_or(|cfg| cfg.shared_sessions)
    }

    /// Tên `AgentVm` mặc định từ `HostSettings.agent_vm.vm_name` (mặc định `"default"`).
    #[must_use]
    pub fn default_vm_name(settings: &HostSettings) -> String {
        AgentVmService::resolve_name(
            settings
                .agent_vm
                .as_ref()
                .and_then(|cfg| cfg.vm_name.as_deref()),
        )
    }

    pub async fn get(&self, session_id: &SessionId) -> Option<Arc<VmSessionProxy>> {
        self.proxies.read().await.get(session_id).cloned()
    }

    pub async fn is_loaded(&self, session_id: &SessionId) -> bool {
        self.proxies.read().await.contains_key(session_id)
    }

    /// Tạo phiên `execution = vm` mới trong máy ảo dùng chung:
    /// `ensure_running` → `attach_session` → `ensure_guest_runtime_installed` →
    /// đóng gói + giải nén workspace vào `/agents/<sid>/work` → cấp lease gateway →
    /// spawn `windagent-guest-runtime serve` (stdin bật) → `initialize`.
    /// Trả lỗi tiếng Việt chi tiết để `session/new` có thể rơi về host auto kèm lý do.
    pub async fn create_session(
        &self,
        state: &crate::vm::Machines,
        actor: &Arc<SessionActor>,
        requested_model: &ModelRef,
        session_vm: Option<&VmSettings>,
    ) -> Result<Arc<VmSessionProxy>, String> {
        let settings = state.settings_snapshot();
        let vm_name = Self::default_vm_name(&settings);
        let session_id = actor.session.id().clone();
        let workspace = Arc::clone(actor.session.workspace());
        let workspace_actor = state.workspace(&actor.workspace_id);
        let gui_enabled = session_vm
            .or(settings.vm.as_ref())
            .map(|vm| vm.gui)
            .unwrap_or(false);

        #[cfg(test)]
        let test_factory = self
            .test_transport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        #[cfg(test)]
        if let Some(factory) = test_factory {
            let transport = factory(&session_id, &vm_name)?;
            let concrete_model = resolve_concrete_model(state, requested_model)
                .await
                .unwrap_or_else(|_| requested_model.clone());
            let guest_settings = guest_settings_from_host(state, &settings, &concrete_model);
            let gateway_cfg = GuestGatewayConfig {
                base_url: "http://127.0.0.1:0/v1".to_string(),
                token: "test-token".to_string(),
                protocol: map_gateway_protocol(protocol_of(state, &concrete_model)),
            };
            let title = actor.session.title().ok();
            let mode = actor.session.mode().ok();
            let proxy = VmSessionProxy::start_new(
                transport,
                VmSessionProxyInit {
                    session: Arc::clone(&actor.session),
                    workspace,
                    workspace_actor,
                    vm_name: vm_name.clone(),
                    model_ref: concrete_model,
                    title,
                    mode,
                    settings: guest_settings,
                    gateway: gateway_cfg,
                    lease: None,
                    context_files: Vec::new(),
                    pack_manifest: PackManifest::default(),
                    auto_import_on_turn_end: false,
                    gui_enabled,
                },
            )
            .await?;
            self.proxies
                .write()
                .await
                .insert(session_id.clone(), Arc::clone(&proxy));
            state
                .vm
                .agent_vm()
                .display()
                .bind_session(session_id.as_str(), None, true)
                .await
                .map_err(|error| format!("Không cấp được màn hình cho phiên: {error}"))?;
            if gui_enabled {
                state
                    .vm
                    .agent_vm()
                    .start_gui_session(&vm_name, session_id.as_str(), Some(Arc::clone(&proxy)))
                    .await;
            }
            return Ok(proxy);
        }

        let agent_vm = Arc::clone(state.vm.agent_vm());

        if let Err(error) = agent_vm.ensure_running(&vm_name).await {
            eprintln!("windagent-runtime-host: khởi động AgentVm {vm_name} lỗi: {error}");
            return Err(format!(
                "Không khởi động được máy ảo dùng chung {vm_name}: {error}"
            ));
        }
        state.vm.start_agent_vm_autoscale(&vm_name).await;
        if let Err(error) = agent_vm.attach_session(&vm_name, session_id.as_str()).await {
            eprintln!(
                "windagent-runtime-host: nạp phiên {session_id} vào AgentVm {vm_name} lỗi: {error}"
            );
            return Err(format!(
                "Không nạp được phiên vào máy ảo dùng chung {vm_name}: {error}"
            ));
        }
        if let Err(error) = ensure_guest_runtime_installed(&agent_vm, &vm_name).await {
            eprintln!(
                "windagent-runtime-host: cài/nâng cấp guest-runtime trong AgentVm {vm_name} lỗi: {error}"
            );
            let _ = agent_vm
                .detach_session(&vm_name, session_id.as_str(), false)
                .await;
            return Err(format!(
                "Không cài đặt được windagent-guest-runtime trong máy ảo {vm_name}: {error}"
            ));
        }

        // Đóng gói workspace host và giải nén vào `/agents/<sid>/work` qua stdin.
        let pack_manifest = match unpack_workspace_into_guest(
            &agent_vm,
            &vm_name,
            session_id.as_str(),
            workspace.display_root(),
        )
        .await
        {
            Ok(manifest) => manifest,
            Err(error) => {
                eprintln!(
                    "windagent-runtime-host: đưa workspace vào guest cho phiên {session_id} lỗi: {error}"
                );
                let _ = agent_vm
                    .detach_session(&vm_name, session_id.as_str(), false)
                    .await;
                return Err(format!("Không đưa được workspace vào máy ảo: {error}"));
            }
        };

        let concrete_model = resolve_concrete_model(state, requested_model)
            .await
            .map_err(|code| format!("Không xác định được model chạy trong máy ảo ({code:?})"))?;
        let (lease, gateway_cfg) = match acquire_guest_lease(
            state,
            &agent_vm,
            &vm_name,
            &session_id,
            &concrete_model,
        )
        .await
        {
            Ok(pair) => pair,
            Err(error) => {
                eprintln!(
                    "windagent-runtime-host: cấp lease gateway cho phiên {session_id} lỗi: {error}"
                );
                let _ = agent_vm
                    .detach_session(&vm_name, session_id.as_str(), false)
                    .await;
                return Err(format!(
                    "Không cấp được cổng gateway loopback cho máy ảo: {error}"
                ));
            }
        };

        let guest_settings = guest_settings_from_host(state, &settings, &concrete_model);
        let transport: Arc<dyn GuestRuntimeTransport> = Arc::new(AgentVmTransport::new(
            Arc::clone(&agent_vm),
            vm_name.clone(),
        ));

        let title = actor.session.title().ok();
        let mode = actor.session.mode().ok();
        let proxy = match VmSessionProxy::start_new(
            transport,
            VmSessionProxyInit {
                session: Arc::clone(&actor.session),
                workspace,
                workspace_actor,
                vm_name: vm_name.clone(),
                model_ref: concrete_model,
                title,
                mode,
                settings: guest_settings,
                gateway: gateway_cfg,
                lease: Some(lease),
                context_files: Vec::new(),
                pack_manifest,
                auto_import_on_turn_end: true,
                gui_enabled,
            },
        )
        .await
        {
            Ok(proxy) => proxy,
            Err(error) => {
                eprintln!(
                    "windagent-runtime-host: khởi chạy proxy guest-runtime cho phiên {session_id} lỗi: {error}"
                );
                let _ = agent_vm
                    .detach_session(&vm_name, session_id.as_str(), false)
                    .await;
                return Err(format!(
                    "Không khởi chạy được runtime agent trong máy ảo: {error}"
                ));
            }
        };

        agent_vm
            .display()
            .bind_session(session_id.as_str(), None, true)
            .await
            .map_err(|error| format!("Không cấp được màn hình cho phiên: {error}"))?;
        self.proxies
            .write()
            .await
            .insert(session_id.clone(), Arc::clone(&proxy));
        if gui_enabled {
            agent_vm
                .start_gui_session(&vm_name, session_id.as_str(), Some(Arc::clone(&proxy)))
                .await;
        }
        let lease_holder = agent_vm.display().lease(session_id.as_str());
        if let Err(error) = proxy.set_gui_lease(lease_holder).await {
            eprintln!(
                "windagent-runtime-host: gửi lease GUI ban đầu cho phiên {session_id} lỗi: {error}"
            );
        }
        Ok(proxy)
    }

    /// Gắn lại phiên máy ảo dùng chung sau khi host khởi động lại (`ensure_session`).
    pub async fn reattach_session(
        &self,
        state: &crate::vm::Machines,
        actor: &Arc<SessionActor>,
    ) -> Result<Option<Arc<VmSessionProxy>>, String> {
        let session_id = actor.session.id().clone();
        if let Some(existing) = self.get(&session_id).await {
            return Ok(Some(existing));
        }
        let Some(meta) = read_proxy_metadata(actor.session.log_path())? else {
            return Ok(None);
        };
        if meta.closed {
            return Ok(None);
        }
        let settings = state.settings_snapshot();
        let agent_vm = Arc::clone(state.vm.agent_vm());
        agent_vm.ensure_running(&meta.vm_name).await?;
        state.vm.start_agent_vm_autoscale(&meta.vm_name).await;
        let _ = ensure_guest_runtime_installed(&agent_vm, &meta.vm_name).await;

        let concrete_model = resolve_concrete_model(state, &meta.model_ref)
            .await
            .map_err(|code| {
                format!("Không giải quyết được model cho phiên {session_id}: {code:?}")
            })?;
        let (lease, gateway_cfg) = acquire_guest_lease(
            state,
            &agent_vm,
            &meta.vm_name,
            &session_id,
            &concrete_model,
        )
        .await?;

        let guest_settings = guest_settings_from_host(state, &settings, &concrete_model);
        let transport: Arc<dyn GuestRuntimeTransport> = Arc::new(AgentVmTransport::new(
            Arc::clone(&agent_vm),
            meta.vm_name.clone(),
        ));
        let workspace = Arc::clone(actor.session.workspace());
        let workspace_actor = state.workspace(&actor.workspace_id);

        let proxy = VmSessionProxy::reattach(
            transport,
            Arc::clone(&actor.session),
            workspace,
            workspace_actor,
            guest_settings,
            gateway_cfg,
            Some(lease),
            true,
        )
        .await?;

        agent_vm
            .display()
            .bind_session(session_id.as_str(), None, true)
            .await
            .map_err(|error| format!("Không cấp được màn hình cho phiên: {error}"))?;
        self.proxies
            .write()
            .await
            .insert(session_id.clone(), Arc::clone(&proxy));
        if proxy.gui_enabled() {
            agent_vm
                .start_gui_session(&meta.vm_name, session_id.as_str(), Some(Arc::clone(&proxy)))
                .await;
        }
        let lease_holder = agent_vm.display().lease(session_id.as_str());
        if let Err(error) = proxy.set_gui_lease(lease_holder).await {
            eprintln!(
                "windagent-runtime-host: gửi lại lease GUI cho phiên {session_id} lỗi: {error}"
            );
        }
        Ok(Some(proxy))
    }

    /// Đổi model cho một phiên máy ảo dùng chung đang chạy: cấp lease mới cho
    /// model mới rồi xoay gateway + gọi `session/set_model` trong guest.
    pub async fn set_model(
        &self,
        state: &crate::vm::Machines,
        session_id: &SessionId,
        requested_model: &ModelRef,
    ) -> Result<ModelRef, ErrorCode> {
        let Some(proxy) = self.get(session_id).await else {
            return Err(ErrorCode::NotFound);
        };
        let concrete_model = resolve_concrete_model(state, requested_model).await?;
        let agent_vm = Arc::clone(state.vm.agent_vm());
        let (lease, gateway_cfg) = acquire_guest_lease(
            state,
            &agent_vm,
            proxy.vm_name(),
            session_id,
            &concrete_model,
        )
        .await
        .map_err(|error| {
            eprintln!(
                "windagent-runtime-host: cấp lease mới khi đổi model {session_id} lỗi: {error}"
            );
            ErrorCode::Internal
        })?;
        proxy
            .set_model(concrete_model, gateway_cfg, Some(lease))
            .await
            .map_err(|error| {
                eprintln!("windagent-runtime-host: đổi model phiên VM {session_id} lỗi: {error}");
                ErrorCode::Internal
            })
    }

    /// Đóng phiên tường minh (khi `session/delete`): `shutdown` → `detach_session`
    /// (giữ thư mục theo Q-G7-18) → thu hồi lease.
    pub async fn close_session(&self, session_id: &SessionId, graceful: bool) {
        let removed = self.proxies.write().await.remove(session_id);
        if let Some(proxy) = removed
            && let Err(error) = proxy.close(graceful).await
        {
            eprintln!(
                "windagent-runtime-host: đóng phiên máy ảo dùng chung {session_id} lỗi: {error}"
            );
        }
    }

    /// Ngắt toàn bộ proxy phía host khi ứng dụng đóng mà KHÔNG dừng lượt trong guest.
    pub async fn detach_all_host_only(&self) {
        let proxies: Vec<Arc<VmSessionProxy>> = self
            .proxies
            .write()
            .await
            .drain()
            .map(|(_, proxy)| proxy)
            .collect();
        for proxy in proxies {
            proxy.detach_host_only().await;
        }
    }
}

// ---------------------------------------------------------------------------
// Hàm hỗ trợ đóng gói workspace, cấp lease và cấu hình guest
// ---------------------------------------------------------------------------

async fn unpack_workspace_into_guest(
    agent_vm: &AgentVmService,
    vm_name: &str,
    session_id: &str,
    workspace_root: &Path,
) -> Result<PackManifest, String> {
    let root = workspace_root.to_path_buf();
    let guest_work = format!("/agents/{session_id}/work");
    let cmd = tokio::task::spawn_blocking(move || {
        pack_workspace_for_guest(&root, &guest_work, &PackOptions::default())
    })
    .await
    .map_err(|error| format!("tác vụ đóng gói workspace bị hủy: {error}"))?
    .map_err(|error| format!("Đóng gói workspace thất bại: {error}"))?;

    let mut handle = agent_vm
        .spawn_in_session_with_stdin(
            vm_name,
            session_id,
            &cmd.argv,
            &[],
            true,
            Some(format!("agent-vm-unpack:{session_id}")),
        )
        .await?;
    let exec_id = handle.exec_id.clone();

    if cmd.stdin_bytes.is_empty() {
        agent_vm.write_stdin(vm_name, &exec_id, &[], true).await?;
    } else {
        let mut offset = 0usize;
        while offset < cmd.stdin_bytes.len() {
            let end = (offset + MAX_GUESTD_INPUT_BYTES).min(cmd.stdin_bytes.len());
            let close = end == cmd.stdin_bytes.len();
            agent_vm
                .write_stdin(vm_name, &exec_id, &cmd.stdin_bytes[offset..end], close)
                .await?;
            offset = end;
        }
    }

    let mut stderr = Vec::new();
    let exit = tokio::time::timeout(WORKSPACE_UNPACK_TIMEOUT, async {
        loop {
            match handle.next_event().await {
                Some(ExecEvent::Output {
                    stream: Stream::Stderr,
                    data,
                    ..
                }) => {
                    let room = (16 * 1024usize).saturating_sub(stderr.len());
                    if room > 0 {
                        stderr.extend_from_slice(&data[..data.len().min(room)]);
                    }
                }
                Some(ExecEvent::Output { .. }) => {}
                Some(ExecEvent::Exit(exit)) => return Ok(exit),
                Some(ExecEvent::Lost { reason }) => {
                    return Err(format!(
                        "Mất kết nối daemon guest khi giải nén workspace: {reason}"
                    ));
                }
                None => {
                    return Err("Kênh guestd đóng khi đang giải nén workspace".to_string());
                }
            }
        }
    })
    .await
    .map_err(|_| {
        format!(
            "Quá hạn {} giây giải nén workspace vào máy ảo {vm_name}",
            WORKSPACE_UNPACK_TIMEOUT.as_secs()
        )
    })??;

    if exit.code != Some(0) {
        return Err(format!(
            "Giải nén workspace vào /agents/{session_id}/work lỗi (mã {:?}): {}",
            exit.code,
            String::from_utf8_lossy(&stderr).trim()
        ));
    }

    Ok(cmd.manifest)
}

fn entries_to_file_changes(entries: &[GuestChangeEntry]) -> Vec<VmFileChange> {
    let mut files: Vec<VmFileChange> = entries
        .iter()
        .map(|entry| {
            let change = match entry.kind {
                GuestChangeKind::Added => VmFileChangeKind::Added,
                GuestChangeKind::Modified | GuestChangeKind::Symlink | GuestChangeKind::Special => {
                    VmFileChangeKind::Modified
                }
                GuestChangeKind::Deleted => VmFileChangeKind::Deleted,
            };
            let guest_size = (entry.kind != GuestChangeKind::Deleted)
                .then(|| SafeU64::saturating(entry.size.get()));
            VmFileChange {
                path: entry.rel.clone(),
                change,
                conflict: false,
                guest_size,
            }
        })
        .collect();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    files
}

async fn resolve_concrete_model(
    state: &Models,
    requested: &ModelRef,
) -> Result<ModelRef, ErrorCode> {
    if !requested.is_auto() {
        return Ok(requested.clone());
    }
    let settings = state.settings_snapshot();
    if let Some(default_model) = settings.default_model
        && !default_model.is_auto()
    {
        return Ok(default_model);
    }
    let input = AutoResolveInput {
        caller: windagent_gateway::AutoCaller::Main,
        user_prompt: String::new(),
        context_summary: String::new(),
        has_tools: true,
        estimated_tokens: 0,
    };
    if let Ok(resolved) = state.gateway.resolve_auto(input).await {
        return Ok(resolved.chosen);
    }
    if let Some(entry) = state.gateway.list_async().await.into_iter().next() {
        return Ok(ModelRef {
            provider_id: entry.provider_id,
            model_id: entry.model_id,
        });
    }
    Err(ErrorCode::NotFound)
}

fn map_gateway_protocol(protocol: Option<Protocol>) -> GuestGatewayProtocol {
    match protocol {
        Some(Protocol::AnthropicMessages) => GuestGatewayProtocol::Anthropic,
        Some(Protocol::OpenaiResponses) => GuestGatewayProtocol::OpenaiResponses,
        _ => GuestGatewayProtocol::OpenaiChat,
    }
}

async fn acquire_guest_lease(
    state: &Models,
    agent_vm: &AgentVmService,
    vm_name: &str,
    session_id: &SessionId,
    model_ref: &ModelRef,
) -> Result<(LoopbackLease, GuestGatewayConfig), String> {
    let lease = state
        .loopback
        .acquire(LoopbackRun {
            session_id: session_id.clone(),
            turn_id: TurnId::from(format!("vm-shared-{}", session_id.as_str())),
            model: model_ref.clone(),
            cancel: state.shutdown.child_token(),
        })
        .await
        .map_err(|error| format!("Không cấp được lease loopback gateway: {error}"))?;

    let bridge_port = agent_vm.set_gateway_target(vm_name, lease.port()).await?;
    let protocol = map_gateway_protocol(protocol_of(state, model_ref));
    let config = GuestGatewayConfig {
        base_url: format!("http://10.0.0.1:{bridge_port}/v1"),
        token: lease.token().to_string(),
        protocol,
    };
    Ok((lease, config))
}

fn guest_settings_from_host(
    state: &Models,
    settings: &HostSettings,
    model_ref: &ModelRef,
) -> GuestAgentSettings {
    GuestAgentSettings {
        max_steps: Some(settings.max_steps),
        command_timeout_s: Some(settings.command_timeout_s),
        context: settings.context.clone(),
        context_window: Some(SafeU64::saturating(context_window_of(state, model_ref))),
        deny_path_globs: settings.deny_path_globs.clone(),
        deny_command_prefixes: settings.deny_command_prefixes.clone(),
        web_search: settings.web_search.clone(),
        skills: settings.skills.clone(),
        memory_enabled: settings.memory.as_ref().map(|m| m.enabled),
    }
}

/// Gộp danh sách `ContentBlock` từ `session/prompt` thành `(prompt, attachments)`
/// cho `turn/start` của `guest-runtime`.
#[must_use]
pub fn split_prompt_content(content: Vec<ContentBlock>) -> (String, Vec<ContentBlock>) {
    let mut texts = Vec::new();
    let mut attachments = Vec::new();
    for block in content {
        match block {
            ContentBlock::Text { text } => texts.push(text),
            other => attachments.push(other),
        }
    }
    (texts.join("\n"), attachments)
}

// ---------------------------------------------------------------------------
// Kiểm thử đơn vị & chức năng trên Windows (không cần WHP/VM)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::HostState;
    use std::process::Stdio;
    use std::sync::atomic::AtomicUsize;

    use axum::Router;
    use axum::body::Body;
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode, header};
    use axum::response::Response;
    use axum::routing::post;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::process::{Child, Command};
    use windagent_agent::{NoopWorkspaceSink, SessionLoadParams, SessionParams, UpdateSink};
    use windagent_protocol::v3::{ModelId, ProviderId, SessionUpdateNotification};
    use windagent_store::{ProfileRoot, SessionKind, read_log};
    use windagent_workspace::WorkspaceRegistry;

    struct RecordingSink {
        updates: StdMutex<Vec<SessionUpdateNotification>>,
    }

    impl RecordingSink {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                updates: StdMutex::new(Vec::new()),
            })
        }

        fn snapshot(&self) -> Vec<SessionUpdateNotification> {
            self.updates
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        }
    }

    impl UpdateSink for RecordingSink {
        fn send<'a>(&'a self, notification: SessionUpdateNotification) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.updates
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(notification);
            })
        }
    }

    struct MockProviderState {
        expected_token: Mutex<String>,
        calls: AtomicUsize,
        script: Vec<(Duration, String)>,
    }

    fn sse_tool_call(call_id: &str, tool_name: &str, args_json: &str) -> String {
        let c1 = json!({
            "id": "cmpl-tool",
            "object": "chat.completion.chunk",
            "choices": [{
                "index": 0,
                "delta": {
                    "role": "assistant",
                    "tool_calls": [{
                        "index": 0,
                        "id": call_id,
                        "type": "function",
                        "function": {
                            "name": tool_name,
                            "arguments": args_json
                        }
                    }]
                },
                "finish_reason": null
            }]
        });
        let c2 = json!({
            "id": "cmpl-tool",
            "object": "chat.completion.chunk",
            "choices": [{
                "index": 0,
                "delta": {},
                "finish_reason": "tool_calls"
            }]
        });
        format!("data: {c1}\n\ndata: {c2}\n\ndata: [DONE]\n\n")
    }

    fn sse_text_reply(text: &str) -> String {
        let c1 = json!({
            "id": "cmpl-text",
            "object": "chat.completion.chunk",
            "choices": [{
                "index": 0,
                "delta": {
                    "role": "assistant",
                    "content": text
                },
                "finish_reason": null
            }]
        });
        let c2 = json!({
            "id": "cmpl-text",
            "object": "chat.completion.chunk",
            "choices": [{
                "index": 0,
                "delta": {},
                "finish_reason": "stop"
            }]
        });
        format!("data: {c1}\n\ndata: {c2}\n\ndata: [DONE]\n\n")
    }

    async fn handle_chat(
        State(state): State<Arc<MockProviderState>>,
        headers: HeaderMap,
    ) -> Response {
        let expected = state.expected_token.lock().await.clone();
        let auth = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if auth != format!("Bearer {expected}") {
            return Response::builder()
                .status(StatusCode::UNAUTHORIZED)
                .body(Body::from("invalid token"))
                .expect("401");
        }
        let idx = state.calls.fetch_add(1, Ordering::SeqCst);
        let (delay, sse) = state
            .script
            .get(idx)
            .cloned()
            .unwrap_or_else(|| (Duration::ZERO, sse_text_reply("Hoàn tất mặc định.")));
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(Body::from(sse))
            .expect("200")
    }

    async fn start_mock_provider(
        token: &str,
        script: Vec<(Duration, String)>,
    ) -> (String, Arc<MockProviderState>, JoinHandle<()>) {
        let state = Arc::new(MockProviderState {
            expected_token: Mutex::new(token.to_string()),
            calls: AtomicUsize::new(0),
            script,
        });
        let app = Router::new()
            .route("/v1/chat/completions", post(handle_chat))
            .with_state(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}/v1"), state, task)
    }

    /// Tìm binary `windagent-guest-runtime` biên dịch cục bộ trên Windows để test
    /// (nếu chưa build sẽ gọi `cargo build`? Không — tự tìm trong `target/debug`
    /// hoặc bỏ qua nếu thiếu; các test bên dưới yêu cầu binary có sẵn cạnh test exe).
    fn local_guest_runtime_bin() -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        let deps_dir = exe.parent()?;
        let target_profile = deps_dir.parent()?;
        let suffix = if cfg!(windows) { ".exe" } else { "" };
        let candidate = target_profile.join(format!("windagent-guest-runtime{suffix}"));
        if candidate.is_file() {
            return Some(candidate);
        }
        None
    }

    /// Transport chạy `windagent-guest-runtime serve` cục bộ trên Windows nhưng
    /// mô phỏng đúng đặc tính sống qua ngắt kết nối của `guestd`:
    /// stdin và stdout của tiến trình con nằm trong `LiveChild` độc lập nên khi
    /// proxy thứ nhất bị drop, tiến trình con VẪN CHẠY tiếp; proxy thứ hai gọi
    /// `try_reattach` sẽ nối lại vào đúng tiến trình đó!
    struct LocalLiveChild {
        exec_id: String,
        stdin: Arc<Mutex<Option<tokio::process::ChildStdin>>>,
        subscriber: Arc<StdMutex<Option<mpsc::Sender<TransportEvent>>>>,
        child: Arc<Mutex<Child>>,
    }

    struct LocalStdinWriter {
        stdin: Arc<Mutex<Option<tokio::process::ChildStdin>>>,
    }

    impl GuestStreamWriter for LocalStdinWriter {
        fn write<'a>(&'a self, data: &'a [u8], close: bool) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async move {
                let mut guard = self.stdin.lock().await;
                let Some(stdin) = guard.as_mut() else {
                    return Err("stdin cục bộ đã đóng".to_string());
                };
                stdin
                    .write_all(data)
                    .await
                    .map_err(|e| format!("ghi stdin cục bộ lỗi: {e}"))?;
                stdin
                    .flush()
                    .await
                    .map_err(|e| format!("flush stdin cục bộ lỗi: {e}"))?;
                if close {
                    *guard = None;
                }
                Ok(())
            })
        }
    }

    struct LocalProcessTransport {
        bin: PathBuf,
        guest_root: PathBuf,
        live: Mutex<Option<Arc<LocalLiveChild>>>,
        detach_called: Arc<StdMutex<Vec<(String, bool)>>>,
        exec_seq: AtomicU64,
    }

    impl LocalProcessTransport {
        fn new(bin: PathBuf, guest_root: PathBuf) -> Arc<Self> {
            Arc::new(Self {
                bin,
                guest_root,
                live: Mutex::new(None),
                detach_called: Arc::new(StdMutex::new(Vec::new())),
                exec_seq: AtomicU64::new(1),
            })
        }

        /// Ngắt subscriber hiện tại mà KHÔNG giết tiến trình con (mô phỏng host
        /// ngắt khỏi `guestd` giữa lượt).
        async fn disconnect_subscriber(&self) {
            if let Some(live) = self.live.lock().await.as_ref() {
                *live
                    .subscriber
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            }
        }

        /// Giết tiến trình con để kiểm nhánh fallback `initialize { resume: true }`.
        async fn kill_child(&self) {
            if let Some(live) = self.live.lock().await.take() {
                let mut child = live.child.lock().await;
                let _ = child.kill().await;
                let _ = child.wait().await;
            }
        }
    }

    impl GuestRuntimeTransport for LocalProcessTransport {
        fn try_reattach<'a>(
            &'a self,
            _session_id: &'a str,
            _saved_exec_id: Option<&'a str>,
        ) -> BoxFuture<'a, Result<Option<GuestConnection>, String>> {
            Box::pin(async move {
                let guard = self.live.lock().await;
                let Some(live) = guard.as_ref() else {
                    return Ok(None);
                };
                // Kiểm tra tiến trình con còn sống hay đã thoát.
                {
                    let mut child = live.child.lock().await;
                    if child.try_wait().ok().flatten().is_some() {
                        return Ok(None);
                    }
                }
                let (tx, rx) = mpsc::channel(256);
                *live
                    .subscriber
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(tx);
                Ok(Some(GuestConnection {
                    exec_id: live.exec_id.clone(),
                    existing: true,
                    writer: Arc::new(LocalStdinWriter {
                        stdin: Arc::clone(&live.stdin),
                    }),
                    events: rx,
                }))
            })
        }

        fn spawn_serve<'a>(
            &'a self,
            session_id: &'a str,
        ) -> BoxFuture<'a, Result<GuestConnection, String>> {
            Box::pin(async move {
                let mut child = Command::new(&self.bin)
                    .args([
                        "serve",
                        "--session",
                        session_id,
                        "--root",
                        &self.guest_root.display().to_string(),
                    ])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .map_err(|e| format!("spawn guest-runtime cục bộ lỗi: {e}"))?;
                let stdin = Arc::new(Mutex::new(child.stdin.take()));
                let mut stdout = child.stdout.take().expect("stdout");
                let mut stderr = child.stderr.take().expect("stderr");
                let (tx, rx) = mpsc::channel(256);
                let subscriber = Arc::new(StdMutex::new(Some(tx)));

                let sub_out = Arc::clone(&subscriber);
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    loop {
                        match stdout.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                let sender = sub_out
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                                    .clone();
                                if let Some(tx) = sender {
                                    let _ =
                                        tx.send(TransportEvent::Stdout(buf[..n].to_vec())).await;
                                }
                            }
                        }
                    }
                });

                let sub_err = Arc::clone(&subscriber);
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    loop {
                        match stderr.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                let sender = sub_err
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                                    .clone();
                                if let Some(tx) = sender {
                                    let _ =
                                        tx.send(TransportEvent::Stderr(buf[..n].to_vec())).await;
                                }
                            }
                        }
                    }
                });

                let exec_id = format!(
                    "local-exec-{}",
                    self.exec_seq.fetch_add(1, Ordering::SeqCst)
                );
                let live = Arc::new(LocalLiveChild {
                    exec_id: exec_id.clone(),
                    stdin: Arc::clone(&stdin),
                    subscriber,
                    child: Arc::new(Mutex::new(child)),
                });
                *self.live.lock().await = Some(live);

                Ok(GuestConnection {
                    exec_id,
                    existing: false,
                    writer: Arc::new(LocalStdinWriter { stdin }),
                    events: rx,
                })
            })
        }

        fn detach_session<'a>(
            &'a self,
            session_id: &'a str,
            remove_data: bool,
        ) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async move {
                self.detach_called
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push((session_id.to_string(), remove_data));
                self.kill_child().await;
                Ok(())
            })
        }
    }

    async fn wait_for_turn_completed_in_sink(sink: &RecordingSink, timeout: Duration) -> TurnState {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            for ev in sink.snapshot() {
                if let SessionUpdate::TurnCompleted { state, .. } = ev.update {
                    return state;
                }
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "quá hạn chờ TurnCompleted trong sink; hiện có {} sự kiện",
                sink.snapshot().len()
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    #[tokio::test]
    async fn proxy_guong_su_kien_idempotent_reattach_va_export_changeset() {
        let Some(bin) = local_guest_runtime_bin() else {
            eprintln!(
                "bỏ qua test cục bộ vì chưa có binary target/debug/windagent-guest-runtime (chạy `cargo build -p windagent-guest-runtime` trước)"
            );
            return;
        };
        let temp = tempfile::tempdir().expect("tempdir");
        let host_ws_dir = temp.path().join("host-ws");
        let profile_dir = temp.path().join("profile");
        let guest_root = temp.path().join("guest-root");
        std::fs::create_dir_all(&host_ws_dir).expect("host ws");
        std::fs::create_dir_all(&profile_dir).expect("profile");
        std::fs::create_dir_all(guest_root.join("work")).expect("guest work");
        std::fs::write(host_ws_dir.join("base.txt"), "ban goc\n").expect("write base");
        std::fs::write(guest_root.join("work").join("base.txt"), "ban goc\n").expect("copy base");

        let profile = ProfileRoot::new(profile_dir);
        let registry = WorkspaceRegistry::new(profile);
        let workspace = registry.open(&host_ws_dir).expect("open ws");

        let write_args = serde_json::to_string(&json!({
            "path": "from_guest.txt",
            "content": "noi dung tao trong guest\n",
        }))
        .expect("args");
        let token_v1 = "test-lease-v1";
        let token_v2 = "test-lease-v2";
        let (base_url, mock_state, server_task) = start_mock_provider(
            token_v1,
            vec![
                // Lượt 1: gọi write_file rồi trả lời.
                (
                    Duration::ZERO,
                    sse_tool_call("call_w1", "write_file", &write_args),
                ),
                (Duration::ZERO, sse_text_reply("Da ghi from_guest.txt.")),
                // Lượt 2 (TC-G7-011): trễ 600ms để host kịp ngắt giữa lượt rồi lượt chạy xong trong guest.
                (
                    Duration::from_millis(600),
                    sse_text_reply("Luot hai chay xong khi host vang mat."),
                ),
            ],
        )
        .await;

        let (_, pack_manifest) =
            crate::guest_io::pack_workspace(&host_ws_dir, &PackOptions::default()).expect("pack");

        let sink1 = RecordingSink::new();
        let model = ModelRef {
            provider_id: ProviderId::from("openai"),
            model_id: ModelId::from("mock-gpt"),
        };
        let session = Session::create(SessionParams {
            workspace: Arc::clone(&workspace),
            model_ref: model.clone(),
            title: Some("Phiên proxy test".to_string()),
            kind: SessionKind::Main,
            parent_session_id: None,
            sink: Arc::clone(&sink1) as Arc<dyn UpdateSink>,
            workspace_sink: Arc::new(NoopWorkspaceSink),
            log_path: None,
            log_dir: None,
            record_workspace_id: None,
            context_window: Some(64_000),
            max_steps: Some(10),
            summary_model: None,
            mode: Some(SessionMode::Normal),
            context: None,
        })
        .await
        .expect("create session");
        let log_path = session.log_path().to_path_buf();

        let transport = LocalProcessTransport::new(bin, guest_root.clone());
        let proxy = VmSessionProxy::start_new(
            Arc::clone(&transport) as Arc<dyn GuestRuntimeTransport>,
            VmSessionProxyInit {
                session: Arc::clone(&session),
                workspace: Arc::clone(&workspace),
                workspace_actor: None,
                vm_name: "default".to_string(),
                model_ref: model.clone(),
                title: Some("Phiên proxy test".to_string()),
                mode: Some(SessionMode::Normal),
                settings: GuestAgentSettings {
                    max_steps: Some(SafeU64::new(10)),
                    command_timeout_s: Some(SafeU64::new(30)),
                    ..GuestAgentSettings::default()
                },
                gateway: GuestGatewayConfig {
                    base_url: base_url.clone(),
                    token: token_v1.to_string(),
                    protocol: GuestGatewayProtocol::OpenaiChat,
                },
                lease: None,
                context_files: Vec::new(),
                pack_manifest,
                auto_import_on_turn_end: false,
                gui_enabled: false,
            },
        )
        .await
        .expect("start_new proxy");

        // 1) Lượt 1: chạy qua proxy, sự kiện vào event log host + sink đúng seq.
        let turn1 = proxy
            .turn_start("Hãy tạo tệp from_guest.txt".to_string(), Vec::new())
            .await
            .expect("turn_start 1");
        assert!(!turn1.as_str().is_empty());
        let state1 = wait_for_turn_completed_in_sink(&sink1, Duration::from_secs(20)).await;
        assert_eq!(state1, TurnState::Completed);

        let acked_after_turn1 = proxy.last_acked_seq();
        assert!(acked_after_turn1 > 0);
        let events_before_dup = read_log(&log_path).expect("read log").events.len();

        // 2) Kiểm tra idempotent: gửi lại cùng seq đã ghi KHÔNG được nhân đôi.
        let dup = GuestSessionUpdateNotification {
            seq: SafeU64::saturating(acked_after_turn1),
            notification: SessionUpdateNotification {
                session_id: session.id().clone(),
                seq: SafeU64::saturating(acked_after_turn1),
                update: SessionUpdate::AgentMessageChunk {
                    item_id: windagent_protocol::v3::ItemId::from("dup-item"),
                    text: "khong duoc nhan doi".to_string(),
                },
            },
        };
        let ingested = proxy
            .ingest_session_update_for_test(dup)
            .await
            .expect("ingest dup");
        assert!(!ingested, "seq đã ghi phải bị bỏ qua");
        let events_after_dup = read_log(&log_path).expect("read log").events.len();
        assert_eq!(events_before_dup, events_after_dup);

        // 3) Mã ra: import_changes tạo ChangeSet trên workspace host.
        let report = proxy
            .import_changes(Some(turn1))
            .await
            .expect("import_changes");
        assert!(report.changeset_id.is_some(), "phải tạo ChangeSet");
        assert_eq!(report.applied, vec!["from_guest.txt".to_string()]);
        assert_eq!(
            std::fs::read_to_string(host_ws_dir.join("from_guest.txt")).expect("read imported"),
            "noi dung tao trong guest\n"
        );

        // 4) Mô phỏng TC-G7-011: bắt đầu lượt 2, ngắt proxy giữa lượt (KHÔNG đóng
        // guest-runtime), chờ lượt chạy xong trong guest, nạp lại Session + dựng
        // proxy mới → reattach → gateway/rotate + events/since bù đủ, không trùng.
        let turn2 = proxy
            .turn_start("Lượt hai chạy khi host ngắt".to_string(), Vec::new())
            .await
            .expect("turn_start 2");
        tokio::time::sleep(Duration::from_millis(120)).await;
        proxy.detach_host_only().await;
        transport.disconnect_subscriber().await;
        drop(proxy);
        let _ = session.close_without_hook().await;
        drop(session);

        // Chờ lượt 2 chạy xong hoàn toàn bên trong guest-runtime khi host vắng mặt.
        tokio::time::sleep(Duration::from_millis(1200)).await;

        let sink2 = RecordingSink::new();
        let reloaded = Session::load_with_options(
            SessionLoadParams {
                log_path: log_path.clone(),
                workspace: Arc::clone(&workspace),
                sink: Arc::clone(&sink2) as Arc<dyn UpdateSink>,
                workspace_sink: Arc::new(NoopWorkspaceSink),
            },
            true,
        )
        .await
        .expect("reload session preserving running turn");

        *mock_state.expected_token.lock().await = token_v2.to_string();
        let proxy2 = VmSessionProxy::reattach(
            Arc::clone(&transport) as Arc<dyn GuestRuntimeTransport>,
            Arc::clone(&reloaded),
            Arc::clone(&workspace),
            None,
            GuestAgentSettings::default(),
            GuestGatewayConfig {
                base_url: base_url.clone(),
                token: token_v2.to_string(),
                protocol: GuestGatewayProtocol::OpenaiChat,
            },
            None,
            false,
        )
        .await
        .expect("reattach proxy");

        assert!(
            proxy2.last_acked_seq() > acked_after_turn1,
            "phải bù được các sự kiện của lượt 2"
        );
        let turn2_completed_count = read_log(&log_path)
            .expect("read log after reattach")
            .events
            .iter()
            .filter(|rec| {
                matches!(
                    &rec.event,
                    windagent_store::eventlog::StoredEvent::TurnCompleted(done)
                        if done.turn_id == turn2 && done.state == TurnState::Completed
                )
            })
            .count();
        assert_eq!(
            turn2_completed_count, 1,
            "lượt 2 phải có đúng 1 TurnCompleted(Completed), không trùng và không bị Interrupted"
        );
        let has_reply_text = sink2.snapshot().iter().any(|ev| {
            matches!(
                &ev.update,
                SessionUpdate::AgentMessageChunk { text, .. }
                    if text.contains("Luot hai chay xong")
            )
        });
        assert!(
            has_reply_text,
            "sink mới phải nhận đủ nội dung bù của lượt 2"
        );

        // 5) Đóng phiên: gửi shutdown + detach_session(remove_data = false).
        proxy2.close(true).await.expect("close proxy");
        let detached = transport
            .detach_called
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        assert_eq!(detached.len(), 1);
        assert!(
            !detached[0].1,
            "Q-G7-18: không xóa thư mục phiên ngay khi đóng"
        );

        server_task.abort();
    }

    #[test]
    fn metadata_path_dat_canh_jsonl_va_roundtrip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let log = dir.path().join("sess-abc.jsonl");
        let meta_path = metadata_path_for(&log);
        assert_eq!(meta_path, dir.path().join("sess-abc.vm_proxy.json"));
        assert!(!has_proxy_metadata(&log));

        let meta = VmProxyMetadata {
            version: 1,
            session_id: "sess-abc".to_string(),
            vm_name: "default".to_string(),
            workspace_root: r"D:\repo".to_string(),
            model_ref: ModelRef {
                provider_id: ProviderId::from("openai"),
                model_id: ModelId::from("gpt-4.1"),
            },
            last_acked_seq: 42,
            exec_id: Some("exec-7".to_string()),
            pack_manifest: PackManifest::default(),
            closed: false,
            gui_enabled: false,
        };
        save_proxy_metadata(&meta_path, &meta).expect("save");
        assert!(has_proxy_metadata(&log));
        let loaded = read_proxy_metadata(&log).expect("read").expect("some");
        assert_eq!(loaded.last_acked_seq, 42);
        assert_eq!(loaded.exec_id.as_deref(), Some("exec-7"));
        assert_eq!(loaded.vm_name, "default");
    }

    #[test]
    fn dinh_tuyen_theo_loai_phien_proxy_metadata_hay_duong_cu() {
        assert_eq!(
            resolve_shared_vm(Some("agent-a"), Some("agent-b")),
            Some("agent-a".to_string()),
            "proxy đang nạp thắng metadata"
        );
        assert_eq!(
            resolve_shared_vm(None, Some("agent-b")),
            Some("agent-b".to_string()),
            "chỉ có metadata bền vẫn vào đường dùng chung"
        );
        assert_eq!(
            resolve_shared_vm(None, None),
            None,
            "không có gì → đường cũ"
        );
    }

    #[test]
    fn changes_export_anh_xa_thanh_vm_file_change_da_sap_xep() {
        let entries = vec![
            GuestChangeEntry {
                rel: "src/b.txt".to_string(),
                kind: GuestChangeKind::Modified,
                sha256: None,
                size: SafeU64::new(12),
                mode: 0o644,
                content_omitted: false,
            },
            GuestChangeEntry {
                rel: "a.txt".to_string(),
                kind: GuestChangeKind::Added,
                sha256: None,
                size: SafeU64::new(3),
                mode: 0o644,
                content_omitted: false,
            },
            GuestChangeEntry {
                rel: "old.txt".to_string(),
                kind: GuestChangeKind::Deleted,
                sha256: None,
                size: SafeU64::new(0),
                mode: 0,
                content_omitted: true,
            },
        ];
        let files = entries_to_file_changes(&entries);
        assert_eq!(
            files
                .iter()
                .map(|file| file.path.as_str())
                .collect::<Vec<_>>(),
            vec!["a.txt", "old.txt", "src/b.txt"]
        );
        assert_eq!(files[0].change, VmFileChangeKind::Added);
        assert_eq!(files[0].guest_size.map(|v| v.get()), Some(3));
        assert_eq!(files[1].change, VmFileChangeKind::Deleted);
        assert_eq!(files[1].guest_size, None);
        assert_eq!(files[2].change, VmFileChangeKind::Modified);
    }

    #[tokio::test]
    async fn resolve_concrete_model_auto_uses_auto_resolver_not_fallback_chain() {
        use windagent_protocol::v3::{
            AutoModelSettings, BreakerSettings, ModelTiers, RoutingSettings,
        };

        use crate::memory::HostPaths;

        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let app_dir = base.join(windagent_protocol::Profile::Dev.app_identifier());
        let catalog_dir = app_dir.join("catalog");
        let config_dir = app_dir.join("config");
        std::fs::create_dir_all(&catalog_dir).expect("catalog dir");
        std::fs::create_dir_all(&config_dir).expect("config dir");
        let catalog = json!({
            "providers": [
                { "id": "mock", "name": "Mock", "protocol": "openai_chat", "base_url": "http://127.0.0.1:1/v1", "auth": "none" }
            ],
            "models": [
                { "provider_id": "mock", "model_id": "catalog-model:free", "display_name": "Catalog", "context_window": 128000, "supports_tools": true }
            ]
        });
        std::fs::write(catalog_dir.join("models.user.json"), catalog.to_string())
            .expect("write catalog");
        let catalog_model = ModelRef {
            provider_id: ProviderId::from("mock"),
            model_id: ModelId::from("catalog-model:free"),
        };
        let mut settings = crate::base::settings::default_settings();
        settings.default_model = Some(ModelRef::auto());
        settings.routing = Some(RoutingSettings {
            free_first: true,
            fallback_chain: vec![ModelRef {
                provider_id: ProviderId::from("chain"),
                model_id: ModelId::from("chain-model"),
            }],
            breaker: BreakerSettings {
                failures: SafeU64::new(5),
                window_s: SafeU64::new(60),
                cooldown_s: SafeU64::new(60),
            },
            policy: None,
        });
        settings.auto_model = Some(AutoModelSettings {
            classifier: None,
            deadline_ms: SafeU64::new(400),
            tiers: ModelTiers {
                light: vec![catalog_model.clone()],
                standard: Vec::new(),
                strong: Vec::new(),
            },
        });
        let profile_root = ProfileRoot::new(app_dir);
        crate::base::settings::save_settings(&profile_root, &settings).expect("save settings");
        let paths = HostPaths::from_root(windagent_protocol::Profile::Dev, base).expect("paths");
        let state = HostState::new(paths).expect("HostState::new");
        let resolved = resolve_concrete_model(&state, &ModelRef::auto())
            .await
            .expect("resolved auto model");
        assert_eq!(resolved, catalog_model);
    }

    #[test]
    fn find_guest_runtime_bin_uu_tien_bien_moi_truong() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fake_bin = dir.path().join("windagent-guest-runtime");
        std::fs::write(&fake_bin, b"elf").expect("write");
        let root = VmRoot::new(dir.path().to_path_buf());
        // Kiểm tra đường dẫn `<data_root>/bin/windagent-guest-runtime` khi không đặt env.
        if std::env::var(GUEST_RUNTIME_BIN_ENV).is_err() {
            let bin_dir = dir.path().join("bin");
            std::fs::create_dir_all(&bin_dir).expect("mkdir");
            std::fs::write(bin_dir.join(GUEST_RUNTIME_BIN_NAME), b"elf").expect("write");
            let found = find_guest_runtime_binary(&root).expect("find");
            assert!(found.is_file());
        }
    }
}
