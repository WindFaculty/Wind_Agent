//! Khung JSON-RPC 2.0 theo dòng trên stdin/stdout cho `windagent-guest-runtime`.
//!
//! Mỗi thông điệp là đúng một dòng JSON kết thúc bằng `\n`. Mọi ghi ra stdout
//! đều được tuần tự hóa qua một khóa chung để thông báo (`session/update`,
//! `workspace/update`, `runtime/notice`) và phản hồi RPC không bao giờ trộn dòng.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::Mutex;
use windagent_protocol::v3::guest_runtime::{
    GuestNoticeLevel, GuestRuntimeNotice, METHOD_CHANGES_EXPORT, METHOD_EVENTS_SINCE,
    METHOD_GATEWAY_ROTATE, METHOD_GUI_LEASE, METHOD_INITIALIZE, METHOD_PING,
    METHOD_SESSION_SET_GUI, METHOD_SESSION_SET_MODE, METHOD_SESSION_SET_MODEL, METHOD_SHUTDOWN,
    METHOD_TURN_CANCEL, METHOD_TURN_START, METHOD_TURN_STEER, NOTIFY_RUNTIME_NOTICE,
};

use crate::runtime::GuestRuntime;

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

#[derive(Debug, Deserialize)]
struct IncomingRequest {
    jsonrpc: String,
    #[serde(default)]
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Option<Value>,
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

/// Vòng lặp phục vụ JSON-RPC trên `reader` cho tới khi nhận `shutdown` hoặc EOF.
pub async fn serve_loop<R>(
    mut reader: R,
    runtime: Arc<GuestRuntime>,
    writer: Arc<RpcWriter>,
) -> std::io::Result<()>
where
    R: AsyncBufRead + Unpin,
{
    let mut line = String::new();
    loop {
        line.clear();
        let read = reader.read_line(&mut line).await?;
        if read == 0 {
            // EOF trên stdin: dọn gọn phiên nếu đang chạy dở rồi thoát.
            let _ = runtime.shutdown_graceful(true).await;
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let request: IncomingRequest = match serde_json::from_str(trimmed) {
            Ok(req) => req,
            Err(error) => {
                writer
                    .send_error(
                        Value::Null,
                        RpcError::new(ERR_PARSE, format!("JSON không hợp lệ: {error}")),
                    )
                    .await?;
                continue;
            }
        };

        if request.jsonrpc != "2.0" {
            let id = request.id.unwrap_or(Value::Null);
            writer
                .send_error(
                    id,
                    RpcError::new(ERR_INVALID_REQUEST, "Trường jsonrpc phải bằng \"2.0\"."),
                )
                .await?;
            continue;
        }

        let Some(id) = request.id else {
            // Thông báo một chiều không cần phản hồi; hiện host chỉ gửi request có id.
            continue;
        };

        let is_shutdown = request.method == METHOD_SHUTDOWN;
        let outcome = dispatch(&runtime, &request.method, request.params).await;
        match outcome {
            Ok(result) => {
                writer.send_result(id, result).await?;
                if is_shutdown {
                    break;
                }
            }
            Err(error) => {
                writer.send_error(id, error).await?;
            }
        }
    }
    Ok(())
}

fn parse_params<T: serde::de::DeserializeOwned>(params: Option<Value>) -> Result<T, RpcError> {
    let value = params.unwrap_or(Value::Object(serde_json::Map::new()));
    serde_json::from_value(value)
        .map_err(|error| RpcError::invalid_params(format!("Tham số không hợp lệ: {error}")))
}

async fn dispatch(
    runtime: &Arc<GuestRuntime>,
    method: &str,
    params: Option<Value>,
) -> Result<Value, RpcError> {
    let to_value = |res: Result<Value, serde_json::Error>| {
        res.map_err(|error| RpcError::internal(format!("Lỗi tuần tự hóa kết quả: {error}")))
    };
    match method {
        METHOD_INITIALIZE => {
            let p = parse_params(params)?;
            let out = runtime.initialize(p).await?;
            to_value(serde_json::to_value(out))
        }
        METHOD_TURN_START => {
            let p = parse_params(params)?;
            let out = runtime.turn_start(p).await?;
            to_value(serde_json::to_value(out))
        }
        METHOD_TURN_CANCEL => {
            let p = parse_params(params)?;
            let out = runtime.turn_cancel(p).await?;
            to_value(serde_json::to_value(out))
        }
        METHOD_TURN_STEER => {
            let p = parse_params(params)?;
            let out = runtime.turn_steer(p).await?;
            to_value(serde_json::to_value(out))
        }
        METHOD_SESSION_SET_MODEL => {
            let p = parse_params(params)?;
            let out = runtime.session_set_model(p).await?;
            to_value(serde_json::to_value(out))
        }
        METHOD_SESSION_SET_MODE => {
            let p = parse_params(params)?;
            let out = runtime.session_set_mode(p).await?;
            to_value(serde_json::to_value(out))
        }
        METHOD_SESSION_SET_GUI => {
            let p = parse_params(params)?;
            let out = runtime.session_set_gui(p).await?;
            to_value(serde_json::to_value(out))
        }
        METHOD_GUI_LEASE => {
            let p = parse_params(params)?;
            let out = runtime.gui_lease(p).await?;
            to_value(serde_json::to_value(out))
        }
        METHOD_GATEWAY_ROTATE => {
            let p = parse_params(params)?;
            let out = runtime.gateway_rotate(p).await?;
            to_value(serde_json::to_value(out))
        }
        METHOD_EVENTS_SINCE => {
            let p = parse_params(params)?;
            let out = runtime.events_since(p).await?;
            to_value(serde_json::to_value(out))
        }
        METHOD_CHANGES_EXPORT => {
            let p = parse_params(params)?;
            let out = runtime.changes_export(p).await?;
            to_value(serde_json::to_value(out))
        }
        METHOD_PING => {
            let _p: windagent_protocol::v3::guest_runtime::GuestPingParams = parse_params(params)?;
            let out = runtime.ping().await?;
            to_value(serde_json::to_value(out))
        }
        METHOD_SHUTDOWN => {
            let p: windagent_protocol::v3::guest_runtime::GuestShutdownParams =
                parse_params(params)?;
            let out = runtime.shutdown_graceful(p.graceful).await?;
            to_value(serde_json::to_value(out))
        }
        other => Err(RpcError::new(
            ERR_METHOD_NOT_FOUND,
            format!("Phương thức không tồn tại: {other}"),
        )),
    }
}
