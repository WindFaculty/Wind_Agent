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

use futures_util::StreamExt as _;
use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Mutex, RwLock, mpsc, oneshot};
use tokio::task::JoinHandle;
use windagent_agent::session::Session;
use windagent_agent::turn::TurnOutcome;
use windagent_agent_api::guest::{
    GUEST_RUNTIME_PROTOCOL_VERSION, GuestActivity, GuestAgentSettings, GuestChangeChunk,
    GuestChangeEntry, GuestChangeKind, GuestChangesExportParams, GuestChangesExportResult,
    GuestContentReadParams, GuestContentReadResult, GuestContextFile, GuestEventsSinceParams,
    GuestEventsSinceResult, GuestGatewayConfig, GuestGatewayProtocol, GuestGatewayRotateParams,
    GuestGatewayRotateResult, GuestGuiLeaseHolder, GuestGuiLeaseParams, GuestGuiLeaseResult,
    GuestInitializeParams, GuestInitializeResult, GuestJournalEvent, GuestPingParams,
    GuestPingResult, GuestRuntimeNotice, GuestSessionSetGuiParams, GuestSessionSetGuiResult,
    GuestSessionSetModeParams, GuestSessionSetModeResult, GuestSessionSetModelParams,
    GuestSessionSetModelResult, GuestSessionUpdateNotification, GuestShutdownParams,
    GuestShutdownResult, GuestTurnCancelParams, GuestTurnCancelResult, GuestTurnPauseParams,
    GuestTurnPauseResult, GuestTurnStartParams, GuestTurnStartResult, GuestTurnSteerParams,
    GuestTurnSteerResult, GuestWorkspaceUpdateNotification, METHOD_CHANGES_EXPORT,
    METHOD_CONTENT_READ, METHOD_EVENTS_SINCE, METHOD_GATEWAY_ROTATE, METHOD_GUI_LEASE,
    METHOD_INITIALIZE, METHOD_PING, METHOD_SESSION_SET_GUI, METHOD_SESSION_SET_MODE,
    METHOD_SESSION_SET_MODEL, METHOD_SHUTDOWN, METHOD_TURN_CANCEL, METHOD_TURN_PAUSE,
    METHOD_TURN_START, METHOD_TURN_STEER, NOTIFY_ACTIVITY, NOTIFY_CHANGES_CHUNK,
    NOTIFY_RUNTIME_NOTICE, NOTIFY_SESSION_UPDATE, NOTIFY_WORKSPACE_UPDATE,
};
use windagent_agent_api::guest_worker::NOTIFY_HOST_CALL;
use windagent_audit::{AuditKind, AuditRecord};
use windagent_disk::Sha256Hex;
use windagent_gateway_api::{AutoResolveInput, ModelGateway, Protocol};
use windagent_host_base::models::gateway::{LoopbackLease, LoopbackRun};
use windagent_session_api::{ContentBlock, SessionMode, SessionUpdate, TurnState};
use windagent_setting_api::HostSettings;
use windagent_text::decode_base64;
use windagent_types::{ContentRef, ErrorCode, ModelRef, SafeU64, SessionId, TurnId};
use windagent_vm::VmRoot;
use windagent_vm_api::{
    GuestEvent, GuestProgram, SharedMachines, VmDisplayLeaseHolder, VmFileChange, VmFileChangeKind,
    VmSettings, shared_machine_name,
};
use windagent_workspace::Workspace;

use crate::guest_io::{
    GuestExportData, GuestImportOrigin, GuestImportReport, PackManifest, PackOptions,
    import_guest_changes_with_origin, pack_workspace_for_guest,
};
use windagent_host_base::models::Models;
use windagent_host_base::models::{context_window_of, protocol_of};
use windagent_host_sessions::sessions::{SessionActor, WorkspaceActor};

mod manager;
mod metadata;
mod pack;
mod proxy;
mod proxy_changes;
mod rpc;
mod runtime_bin;
mod transport;
mod worker;

#[cfg(test)]
mod tests;

#[cfg(feature = "testkit")]
pub use self::manager::TestTransportFactory;
pub use self::manager::VmSessionManager;
use self::metadata::save_proxy_metadata;
pub use self::metadata::{
    VmProxyMetadata, has_proxy_metadata, lives_in_shared_vm, metadata_path_for,
    read_proxy_metadata, shared_vm_name, shared_vm_name_for_session,
};
use self::pack::{
    acquire_guest_lease, entries_to_file_changes, guest_settings_from_host,
    unpack_workspace_into_guest,
};
pub use self::pack::{resolve_concrete_model, split_prompt_content};
pub use self::proxy::{VmSessionProxy, VmSessionProxyInit};
use self::rpc::{ActiveRpcClient, IngestGate};
pub use self::runtime_bin::{ensure_guest_runtime_installed, find_guest_runtime_binary};
pub use self::transport::{
    AgentVmTransport, GuestConnection, GuestRuntimeTransport, GuestStreamWriter, TransportEvent,
};

use self::transport::write_stdin;
use self::worker::LastTurn;
use crate::vm::Vm;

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

/// Mỗi thông điệp stdin tới dịch vụ máy ảo (8 MiB).
const STDIN_PART_BYTES: usize = 8 * 1024 * 1024;

/// Giới hạn bộ đệm dòng stdout trước khi xả lỗi (32 MiB).
/// Nội dung lớn nhất chép từ guest về: một lệnh giữ lại nhiều nhất 50 MiB đầu ra.
const CONTENT_MAX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_RPC_LINE_BYTES: usize = 32 * 1024 * 1024;
