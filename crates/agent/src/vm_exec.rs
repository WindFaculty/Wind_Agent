//! Trait thực thi lệnh trong máy ảo của phiên (G6 đợt V2).
//!
//! Vòng lặp agent vẫn ở host (ADR-G6-001): chỉ việc chạy lệnh được định
//! tuyến vào microVM của phiên. Định nghĩa trait ở đây để crate agent
//! không phụ thuộc vào `windagent-vm`/nvx; runtime-host cài đặt trait này
//! bằng `windagent-vm` và gắn vào phiên qua `Session::set_vm_exec`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;

/// Một yêu cầu chạy lệnh trong guest.
#[derive(Debug, Clone)]
pub struct VmExecRequest {
    pub turn_id: windagent_protocol::v3::TurnId,
    pub tool_call_id: windagent_protocol::v3::ToolCallId,
    /// Chuỗi lệnh shell (chạy bằng `/bin/sh -c` trong guest).
    pub command: String,
    /// Thư mục làm việc phía host (trong workspace); bản cài đặt tự ánh xạ
    /// sang đường dẫn guest tương ứng.
    pub cwd_host: PathBuf,
    pub timeout: Duration,
}

/// Kết quả chạy lệnh trong guest (đủ thông tin để `exec_tool` định dạng
/// output và ghi audit như đường host).
#[derive(Debug, Clone)]
pub struct VmExecOutcome {
    pub sync_note: Option<String>,
    pub exit_code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub truncated: bool,
    pub timed_out: bool,
    pub cancelled: bool,
    pub rejected: bool,
    pub duration: Duration,
}

/// Backend thực thi trong máy ảo của một phiên.
pub trait VmExec: Send + Sync {
    /// Chạy lệnh. Lỗi trả về là thông điệp sẵn sàng hiển thị cho agent.
    fn exec<'a>(
        &'a self,
        request: VmExecRequest,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, Result<VmExecOutcome, String>>;

    /// Ánh xạ thư mục host (đã chuẩn hóa, nằm trong workspace) sang thư
    /// mục guest tương ứng, ví dụ `<workspace>/src` → `/tmp/work/src`.
    fn guest_cwd(&self, cwd_host: &Path) -> String;
}
