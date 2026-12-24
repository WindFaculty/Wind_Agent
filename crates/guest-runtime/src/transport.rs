//! Lỗi và đầu ghi dùng chung cho khung JSON-RPC 2.0 theo dòng.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::Mutex;
use windagent_protocol::v3::guest_runtime::{
    GuestNoticeLevel, GuestRuntimeNotice, NOTIFY_RUNTIME_NOTICE,
};

// Mã lỗi chuẩn JSON-RPC 2.0.
pub const ERR_PARSE: i64 = -32700;
pub const ERR_INVALID_REQUEST: i64 = -32600;
pub const ERR_METHOD_NOT_FOUND: i64 = -32601;
pub const ERR_INVALID_PARAMS: i64 = -32602;
pub const ERR_INTERNAL: i64 = -32603;

// Mã lỗi ứng dụng của guest-runtime.
pub const ERR_NOT_INITIALIZED: i64 = -32001;
pub const ERR_ALREADY_INITIALIZED: i64 = -32002;
pub const ERR_BUSY: i64 = -32003;
pub const ERR_NOT_FOUND: i64 = -32004;

/// Lỗi trả về trong đối tượng `error` của JSON-RPC 2.0.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl RpcError {
    #[must_use]
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    #[must_use]
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(ERR_INVALID_PARAMS, message)
    }

    #[must_use]
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ERR_INTERNAL, message)
    }
}

#[derive(Debug, Serialize)]
struct SuccessResponse {
    jsonrpc: &'static str,
    id: Value,
    result: Value,
}

#[derive(Debug, Serialize)]
struct ErrorResponse {
    jsonrpc: &'static str,
    id: Value,
    error: RpcError,
}

#[derive(Debug, Serialize)]
struct NotificationFrame<T: Serialize> {
    jsonrpc: &'static str,
    method: &'static str,
    params: T,
}

/// Đầu ghi dòng JSON-RPC dùng chung giữa vòng lặp dispatch và các sink thông báo.
pub struct RpcWriter {
    out: Mutex<Box<dyn AsyncWrite + Unpin + Send>>,
}

impl RpcWriter {
    #[must_use]
    pub fn new<W>(writer: W) -> Arc<Self>
    where
        W: AsyncWrite + Unpin + Send + 'static,
    {
        Arc::new(Self {
            out: Mutex::new(Box::new(writer)),
        })
    }

    async fn write_line(&self, line: &str) -> std::io::Result<()> {
        let mut guard = self.out.lock().await;
        guard.write_all(line.as_bytes()).await?;
        guard.write_all(b"\n").await?;
        guard.flush().await
    }

    pub async fn send_result(&self, id: Value, result: Value) -> std::io::Result<()> {
        let frame = SuccessResponse {
            jsonrpc: "2.0",
            id,
            result,
        };
        let encoded = serde_json::to_string(&frame)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        self.write_line(&encoded).await
    }

    pub async fn send_error(&self, id: Value, error: RpcError) -> std::io::Result<()> {
        let frame = ErrorResponse {
            jsonrpc: "2.0",
            id,
            error,
        };
        let encoded = serde_json::to_string(&frame)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        self.write_line(&encoded).await
    }

    pub async fn notify<T: Serialize>(
        &self,
        method: &'static str,
        params: &T,
    ) -> std::io::Result<()> {
        let frame = NotificationFrame {
            jsonrpc: "2.0",
            method,
            params,
        };
        let encoded = serde_json::to_string(&frame)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        self.write_line(&encoded).await
    }

    pub async fn notice(&self, level: GuestNoticeLevel, message: impl Into<String>) {
        let notice = GuestRuntimeNotice {
            level,
            message: message.into(),
        };
        if let Err(error) = self.notify(NOTIFY_RUNTIME_NOTICE, &notice).await {
            eprintln!("windagent-guest-runtime: không gửi được runtime/notice: {error}");
        }
    }
}
