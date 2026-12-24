//! JSON-RPC 2.0 messages and request identifiers.

use std::fmt;

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value, json};

use crate::error::{IpcError, RpcError};

pub const JSONRPC_VERSION: &str = "2.0";
/// Notification asking the peer to cancel an incoming request.
pub const CANCEL_METHOD: &str = "$/cancelRequest";

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestId {
    Number(i64),
    String(String),
}

impl fmt::Display for RequestId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Number(value) => write!(formatter, "{value}"),
            Self::String(value) => formatter.write_str(value),
        }
    }
}

impl From<i64> for RequestId {
    fn from(value: i64) -> Self {
        Self::Number(value)
    }
}

impl From<u64> for RequestId {
    fn from(value: u64) -> Self {
        Self::Number(i64::try_from(value).unwrap_or(i64::MAX))
    }
}

impl From<i32> for RequestId {
    fn from(value: i32) -> Self {
        Self::Number(i64::from(value))
    }
}

impl From<u32> for RequestId {
    fn from(value: u32) -> Self {
        Self::Number(i64::from(value))
    }
}

impl From<usize> for RequestId {
    fn from(value: usize) -> Self {
        Self::Number(i64::try_from(value).unwrap_or(i64::MAX))
    }
}

impl From<String> for RequestId {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

impl From<&str> for RequestId {
    fn from(value: &str) -> Self {
        Self::String(value.to_owned())
    }
}

/// One JSON-RPC 2.0 message.
#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    Request {
        id: RequestId,
        method: String,
        params: Option<Value>,
    },
    Notification {
        method: String,
        params: Option<Value>,
    },
    Response {
        id: RequestId,
        result: Value,
    },
    Error {
        id: RequestId,
        error: RpcError,
    },
}

impl Message {
    pub fn request(
        id: impl Into<RequestId>,
        method: impl Into<String>,
        params: Option<Value>,
    ) -> Self {
        Self::Request {
            id: id.into(),
            method: method.into(),
            params,
        }
    }

    pub fn notification(method: impl Into<String>, params: Option<Value>) -> Self {
        Self::Notification {
            method: method.into(),
            params,
        }
    }

    pub fn response(id: impl Into<RequestId>, result: Value) -> Self {
        Self::Response {
            id: id.into(),
            result,
        }
    }

    pub fn error(id: impl Into<RequestId>, error: RpcError) -> Self {
        Self::Error {
            id: id.into(),
            error,
        }
    }

    /// Notification that asks the peer to cancel the request with `id`.
    pub fn cancel(id: impl Into<RequestId>) -> Self {
        let id = id.into();
        Self::Notification {
            method: CANCEL_METHOD.to_owned(),
            params: Some(json!({ "id": id })),
        }
    }

    /// Converts to the JSON-RPC 2.0 object.
    pub fn to_value(&self) -> Value {
        let mut object = Map::new();
        object.insert("jsonrpc".into(), Value::String(JSONRPC_VERSION.to_owned()));
        match self {
            Self::Request { id, method, params } => {
                object.insert("id".into(), serde_json::to_value(id).unwrap_or(Value::Null));
                object.insert("method".into(), Value::String(method.clone()));
                if let Some(params) = params {
                    object.insert("params".into(), params.clone());
                }
            }
            Self::Notification { method, params } => {
                object.insert("method".into(), Value::String(method.clone()));
                if let Some(params) = params {
                    object.insert("params".into(), params.clone());
                }
            }
            Self::Response { id, result } => {
                object.insert("id".into(), serde_json::to_value(id).unwrap_or(Value::Null));
                object.insert("result".into(), result.clone());
            }
            Self::Error { id, error } => {
                object.insert("id".into(), serde_json::to_value(id).unwrap_or(Value::Null));
                object.insert(
                    "error".into(),
                    serde_json::to_value(error).unwrap_or(Value::Null),
                );
            }
        }
        Value::Object(object)
    }

    /// Parses and validates one JSON-RPC 2.0 object.
    pub fn from_value(value: Value) -> Result<Self, IpcError> {
        let Value::Object(object) = value else {
            return Err(IpcError::InvalidMessage("message must be an object".into()));
        };
        if object.get("jsonrpc").and_then(Value::as_str) != Some(JSONRPC_VERSION) {
            return Err(IpcError::InvalidMessage("jsonrpc must be 2.0".into()));
        }
        let method = object.get("method");
        let id = object.get("id");
        let result = object.get("result");
        let error = object.get("error");
        match (method, id, result, error) {
            (Some(method), Some(id), None, None) => {
                let method = method
                    .as_str()
                    .ok_or_else(|| IpcError::InvalidMessage("method must be a string".into()))?;
                let id = parse_id(id)?;
                Ok(Self::Request {
                    id,
                    method: method.to_owned(),
                    params: object.get("params").cloned(),
                })
            }
            (Some(method), None, None, None) => {
                let method = method
                    .as_str()
                    .ok_or_else(|| IpcError::InvalidMessage("method must be a string".into()))?;
                Ok(Self::Notification {
                    method: method.to_owned(),
                    params: object.get("params").cloned(),
                })
            }
            (None, Some(id), Some(result), None) => Ok(Self::Response {
                id: parse_id(id)?,
                result: result.clone(),
            }),
            (None, Some(id), None, Some(error)) => {
                let id = parse_id(id)?;
                let error: RpcError = serde_json::from_value(error.clone())
                    .map_err(|_| IpcError::InvalidMessage("invalid error object".into()))?;
                Ok(Self::Error { id, error })
            }
            _ => Err(IpcError::InvalidMessage(
                "message does not match a request, notification or response".into(),
            )),
        }
    }
}

fn parse_id(value: &Value) -> Result<RequestId, IpcError> {
    serde_json::from_value(value.clone())
        .map_err(|_| IpcError::InvalidMessage("invalid request id".into()))
}

impl Serialize for Message {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_value().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Message {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        Message::from_value(value).map_err(D::Error::custom)
    }
}

impl Message {
    /// If this is a `$/cancelRequest` notification, returns the request id.
    pub fn canceled_request(&self) -> Option<RequestId> {
        let Self::Notification { method, params } = self else {
            return None;
        };
        if method != CANCEL_METHOD {
            return None;
        }
        let id = params.as_ref()?.get("id")?;
        parse_id(id).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_all_jsonrpc_shapes() {
        let messages = [
            Message::request(7, "math/add", Some(json!({ "a": 1, "b": 2 }))),
            Message::request("str-id", "ping", None),
            Message::notification("tick", Some(json!([1, 2]))),
            Message::response(7, json!({ "sum": 3 })),
            Message::error(8, RpcError::new(-32601, "not found").with_data(json!("x"))),
        ];
        for message in messages {
            let value = message.to_value();
            assert_eq!(value["jsonrpc"], "2.0");
            assert_eq!(Message::from_value(value).expect("parse"), message);
        }
    }

    #[test]
    fn rejects_invalid_jsonrpc_messages() {
        for value in [
            json!([]),
            json!({"jsonrpc": "1.0", "id": 1, "method": "x"}),
            json!({"jsonrpc": "2.0", "method": 3}),
            json!({"jsonrpc": "2.0", "id": null, "method": "x"}),
            json!({"jsonrpc": "2.0", "id": 1, "method": "x", "result": 2}),
            json!({"jsonrpc": "2.0", "id": 1}),
        ] {
            assert!(
                matches!(Message::from_value(value), Err(IpcError::InvalidMessage(_))),
                "must reject"
            );
        }
    }

    #[test]
    fn cancel_notification_finds_request_id() {
        let message = Message::cancel(42);
        assert_eq!(message.canceled_request(), Some(RequestId::Number(42)));
        assert_eq!(
            Message::notification("other", None).canceled_request(),
            None
        );
    }
}
