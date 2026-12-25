//! Errors returned by the browser lifecycle, snapshot, and action layer.

use std::fmt;

use serde::{Deserialize, Serialize};
use windagent_service::CallError;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BrowserError {
    EdgeNotInstalled,
    ProfileBusy(String),
    StaleRef { element_ref: String },
    UnknownRef { element_ref: String },
    NoSnapshot,
    Timeout(String),
    Cancelled,
    RunNotFound(String),
    RunStopped(String),
    Service(CallError),
    InvalidUrl(String),
    InvalidTab(String),
    DownloadDenied { filename: String },
    Cdp(String),
    Platform(String),
    Io(String),
}

impl fmt::Display for BrowserError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EdgeNotInstalled => {
                write!(f, "Không tìm thấy Microsoft Edge (msedge.exe) trên máy.")
            }
            Self::ProfileBusy(msg) => write!(f, "{msg}"),
            Self::StaleRef { element_ref } => write!(
                f,
                "Tham chiếu [{element_ref}] đã hết hiệu lực do trang đã điều hướng. Hãy gọi browser_snapshot để lấy snapshot mới."
            ),
            Self::UnknownRef { element_ref } => write!(
                f,
                "Không tìm thấy tham chiếu [{element_ref}] trong snapshot hiện tại. Hãy gọi browser_snapshot để lấy snapshot mới."
            ),
            Self::NoSnapshot => write!(
                f,
                "Chưa có snapshot cho tab hiện tại. Hãy gọi browser_snapshot trước khi thao tác theo ref."
            ),
            Self::Timeout(msg) => write!(f, "Thao tác trình duyệt quá thời gian chờ: {msg}"),
            Self::Cancelled => write!(f, "Đã hủy thao tác trình duyệt."),
            Self::RunNotFound(run_id) => write!(f, "Không tìm thấy phiên trình duyệt {run_id}."),
            Self::RunStopped(run_id) => write!(f, "Phiên trình duyệt {run_id} đã dừng."),
            Self::Service(error) => f.write_str(match error {
                CallError::Unavailable(_) => {
                    "Dịch vụ trình duyệt chưa chạy được, chưa có thao tác nào được thực hiện."
                }
                CallError::Lost(_) => {
                    "Dịch vụ trình duyệt dừng giữa chừng. Thao tác có thể đã được thực hiện. Hãy kiểm tra trang trước khi làm lại."
                }
                CallError::Broken(_) => "Không nói chuyện được với dịch vụ trình duyệt.",
            }),
            Self::InvalidUrl(msg) => write!(f, "{msg}"),
            Self::InvalidTab(msg) => write!(f, "{msg}"),
            Self::DownloadDenied { filename } => {
                write!(f, "Tải tệp '{filename}' đã bị từ chối.")
            }
            Self::Cdp(msg) => write!(f, "Lỗi CDP: {msg}"),
            Self::Platform(msg) => write!(f, "Lỗi hệ thống: {msg}"),
            Self::Io(msg) => write!(f, "Lỗi I/O: {msg}"),
        }
    }
}

impl std::error::Error for BrowserError {}

impl From<std::io::Error> for BrowserError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

/// The browser service is away. A step that was under way is not repeated.
impl From<CallError> for BrowserError {
    fn from(error: CallError) -> Self {
        eprintln!("windagent-desktop: {error}");
        Self::Service(error)
    }
}
