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
use windagent_types::{SessionId, ToolCallId};

/// Latest output tail for streaming previews.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputPreview {
    pub tail: String,
    pub total_bytes: u64,
}

/// Một yêu cầu chạy lệnh trong guest.
#[derive(Debug, Clone)]
pub struct VmExecRequest {
    pub turn_id: windagent_types::TurnId,
    /// Chuỗi lệnh shell (chạy bằng `/bin/sh -c` trong guest).
    pub command: String,
    /// Thư mục làm việc phía host (trong workspace); bản cài đặt tự ánh xạ
    /// sang đường dẫn guest tương ứng.
    pub cwd_host: PathBuf,
    pub timeout: Duration,
    /// Phiên gọi lệnh (phiên gốc hoặc sub-agent dùng chung máy ảo).
    pub session_id: SessionId,
    /// Lượt gọi công cụ tương ứng (để `vm/exec_list` hiển thị).
    pub tool_call_id: ToolCallId,
    /// Kênh phát đuôi output trực tiếp trong lúc lệnh chạy (cùng dạng
    /// preview với đường host). Kênh có sức chứa 1 và bên gửi dùng
    /// `try_send`: preview cũ bị bỏ khi bên phát chậm, chỉ đuôi mới nhất có ích.
    pub progress: Option<tokio::sync::mpsc::Sender<OutputPreview>>,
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
    /// Lượt bị hủy (`cancel` của lượt) — không phải người dùng hủy riêng
    /// lệnh qua `vm/exec_cancel`.
    pub cancelled: bool,
    /// Người dùng hủy riêng lệnh qua `vm/exec_cancel`: agent nhận kết quả
    /// rõ ràng nhưng lượt vẫn tiếp tục bình thường.
    pub user_cancelled: bool,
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
