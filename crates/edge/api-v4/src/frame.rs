//! Messages on the wire: JSON-RPC 2.0 with one notification, `event`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{ApiError, ErrorCode, RPC_ERROR_CODE};
use crate::value::{RequestId, SafeU64};

/// Version answered by `system.handshake`.
pub const API_VERSION: u32 = 4;
/// The only notification the host sends.
pub const EVENT_METHOD: &str = "event";

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub jsonrpc: JsonRpc,
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
    /// Required for commands and jobs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<RequestId>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Response {
    pub jsonrpc: JsonRpc,
    pub id: u64,
    #[serde(flatten)]
    pub outcome: Outcome,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Result(Value),
    Error(Box<RpcError>),
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct RpcError {
    pub code: i32,
    pub message: String,
    pub data: ApiError,
}

impl From<ApiError> for RpcError {
    fn from(data: ApiError) -> Self {
        Self {
            code: match data.code {
                ErrorCode::InvalidParams => -32602,
                ErrorCode::Unsupported => -32601,
                _ => RPC_ERROR_CODE,
            },
            message: data.message.clone(),
            data,
        }
    }
}

impl Response {
    #[must_use]
    pub fn new(id: u64, outcome: Result<Value, ApiError>) -> Self {
        Self {
            jsonrpc: JsonRpc,
            id,
            outcome: match outcome {
                Ok(value) => Outcome::Result(value),
                Err(error) => Outcome::Error(Box::new(error.into())),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct EventNotification {
    pub jsonrpc: JsonRpc,
    pub method: String,
    pub params: EventFrame,
}

/// One event. `payload` holds `type` and `data`, as defined by the topic.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct EventFrame {
    pub topic: String,
    pub epoch: String,
    pub seq: SafeU64,
    #[serde(flatten)]
    pub payload: Value,
}

/// The literal `"2.0"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JsonRpc;

impl Serialize for JsonRpc {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str("2.0")
    }
}

impl<'de> Deserialize<'de> for JsonRpc {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match std::borrow::Cow::<str>::deserialize(deserializer)?.as_ref() {
            "2.0" => Ok(Self),
            _ => Err(serde::de::Error::custom("jsonrpc must be \"2.0\"")),
        }
    }
}
