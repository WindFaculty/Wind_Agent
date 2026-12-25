//! Khung JSON-RPC 2.0 theo dòng trên stdin/stdout cho `windagent-guest-runtime`.
//!
//! Mỗi thông điệp là đúng một dòng JSON kết thúc bằng `\n`. Mọi ghi ra stdout
//! đều được tuần tự hóa qua một khóa chung để thông báo (`session/update`,
//! `workspace/update`, `runtime/notice`) và phản hồi RPC không bao giờ trộn dòng.

use std::sync::Arc;

use serde::Deserialize;
use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt};
use windagent_agent_api::guest::{
    METHOD_CHANGES_EXPORT, METHOD_CONTENT_READ, METHOD_EVENTS_SINCE, METHOD_GATEWAY_ROTATE,
    METHOD_GUI_LEASE, METHOD_INITIALIZE, METHOD_PING, METHOD_SESSION_SET_GUI,
    METHOD_SESSION_SET_MODE, METHOD_SESSION_SET_MODEL, METHOD_SHUTDOWN, METHOD_TURN_CANCEL,
    METHOD_TURN_PAUSE, METHOD_TURN_START, METHOD_TURN_STEER,
};
use windagent_agent_api::guest_worker::{METHOD_HOST_REPLY, METHOD_WORKER_BIND};

use crate::runtime::GuestRuntime;
use crate::transport::{ERR_INVALID_REQUEST, ERR_METHOD_NOT_FOUND, ERR_PARSE, RpcError, RpcWriter};

#[derive(Debug, Deserialize)]
struct IncomingRequest {
    jsonrpc: String,
    #[serde(default)]
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Option<Value>,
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
        METHOD_WORKER_BIND => {
            let p = parse_params(params)?;
            let out = runtime.worker_bind(p).await?;
            to_value(serde_json::to_value(out))
        }
        METHOD_HOST_REPLY => {
            let p = parse_params(params)?;
            to_value(serde_json::to_value(runtime.host_reply(p)))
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
        METHOD_TURN_PAUSE => {
            let p = parse_params(params)?;
            let out = runtime.turn_pause(p).await?;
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
        METHOD_CONTENT_READ => {
            let p = parse_params(params)?;
            let out = runtime.content_read(p).await?;
            to_value(serde_json::to_value(out))
        }
        METHOD_PING => {
            let _p: windagent_agent_api::guest::GuestPingParams = parse_params(params)?;
            let out = runtime.ping().await?;
            to_value(serde_json::to_value(out))
        }
        METHOD_SHUTDOWN => {
            let p: windagent_agent_api::guest::GuestShutdownParams = parse_params(params)?;
            let out = runtime.shutdown_graceful(p.graceful).await?;
            to_value(serde_json::to_value(out))
        }
        other => Err(RpcError::new(
            ERR_METHOD_NOT_FOUND,
            format!("Phương thức không tồn tại: {other}"),
        )),
    }
}
