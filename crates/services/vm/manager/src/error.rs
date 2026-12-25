//! Lỗi của tầng máy ảo (ADR-G6-001). Thông điệp hiển thị cho người dùng
//! bằng tiếng Việt; chi tiết kỹ thuật nằm trong `detail`.

use std::fmt;
use std::path::PathBuf;

#[derive(Debug)]
pub enum VmError {
    /// Lỗi vào/ra với tệp/thư mục của máy ảo.
    Io(std::io::Error),
    /// Lỗi từ thư viện nvx (kèm `kind` nếu có để phân biệt hết hạn/đã thoát).
    Nvx {
        kind: Option<String>,
        message: String,
    },
    /// Cấu hình không hợp lệ (đường dẫn, share, preset...).
    InvalidConfig(String),
    /// Không tìm thấy dữ liệu máy ảo của phiên.
    NotFound(PathBuf),
    /// Máy không có Hypervisor Platform (WHP) hoặc gói nvx không sẵn sàng.
    Unavailable(String),
    /// Vượt hạn mức cứng: hành động phá hủy (kill) đã hoặc cần thực hiện.
    QuotaExceeded { used_bytes: u64, limit_bytes: u64 },
    /// Xung đột trạng thái máy ảo (vd. máy của gói phiên bản trước vẫn chạy).
    Conflict(String),
    /// Thao tác bị hủy bởi người dùng/hệ thống.
    Cancelled,
}

impl VmError {
    #[must_use]
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::Unavailable(message.into())
    }

    #[must_use]
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::InvalidConfig(message.into())
    }

    #[must_use]
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::Conflict(message.into())
    }

    /// Nhãn `kind` của lỗi nvx, nếu có (ví dụ "exited", "timed_out").
    #[must_use]
    pub fn kind(&self) -> Option<&str> {
        match self {
            Self::Nvx { kind, .. } => kind.as_deref(),
            _ => None,
        }
    }

    #[must_use]
    pub fn is_exited(&self) -> bool {
        self.kind() == Some("exited")
    }
}

impl fmt::Display for VmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "lỗi vào/ra của máy ảo: {e}"),
            Self::Nvx {
                kind: Some(kind),
                message,
            } => {
                write!(f, "lỗi nvx ({kind}): {message}")
            }
            Self::Nvx {
                kind: None,
                message,
            } => write!(f, "lỗi nvx: {message}"),
            Self::InvalidConfig(m) => write!(f, "cấu hình máy ảo không hợp lệ: {m}"),
            Self::NotFound(p) => write!(f, "không tìm thấy dữ liệu máy ảo: {}", p.display()),
            Self::Unavailable(m) => write!(f, "máy ảo không khả dụng: {m}"),
            Self::QuotaExceeded {
                used_bytes,
                limit_bytes,
            } => write!(
                f,
                "vượt hạn mức {limit_bytes} byte (đã dùng {used_bytes} byte)"
            ),
            Self::Conflict(m) => write!(f, "{m}"),
            Self::Cancelled => write!(f, "thao tác máy ảo bị hủy"),
        }
    }
}

impl std::error::Error for VmError {}

impl From<std::io::Error> for VmError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<nvx::Error> for VmError {
    fn from(e: nvx::Error) -> Self {
        Self::Nvx {
            kind: Some(e.kind().as_str().to_string()),
            message: e.to_string(),
        }
    }
}

impl From<nvx::host::agent::AgentError> for VmError {
    fn from(e: nvx::host::agent::AgentError) -> Self {
        Self::Nvx {
            kind: Some(format!("{:?}", e.kind()).to_lowercase()),
            message: e.to_string(),
        }
    }
}

impl From<Box<dyn std::error::Error + Send + Sync>> for VmError {
    fn from(e: Box<dyn std::error::Error + Send + Sync>) -> Self {
        Self::Nvx {
            kind: None,
            message: e.to_string(),
        }
    }
}

pub type VmResult<T> = Result<T, VmError>;
