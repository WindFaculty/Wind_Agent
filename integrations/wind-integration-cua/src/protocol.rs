use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::transport::DriverTransport;

pub const PINNED_DRIVER_VERSION: &str = "0.28.2";
pub const PINNED_CONTRACT_VERSION: &str = "0.8.0";
pub const PINNED_TOOLS_SCHEMA_VERSION: &str = "1";
pub const PINNED_CAPABILITY_VERSION: &str = "1";
pub const PINNED_MCP_PROTOCOL_VERSION: &str = "2025-06-18";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonMetadata {
    pub driver_version: String,
    pub contract_version: String,
    pub tools_list_schema_version: String,
    pub capability_version: String,
    pub mcp_protocol_version: String,
    pub pid: u32,
    pub embedded: bool,
    #[serde(default)]
    pub host_bundle_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DaemonRequest {
    pub method: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observation_origin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_kind: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DaemonResponse {
    pub ok: bool,
    pub result: Option<Value>,
    pub error: Option<String>,
    pub exit_code: Option<i32>,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum CuaError {
    #[error("Cua Driver transport unavailable: {0}")]
    TransportUnavailable(String),
    #[error("Cua Driver protocol violation: {0}")]
    Protocol(String),
    #[error("Cua Driver version or contract mismatch: {0}")]
    VersionMismatch(String),
    #[error("Cua Driver rejected the operation (exit code {exit_code:?})")]
    DriverRejected {
        exit_code: Option<i32>,
        refusal_code: Option<String>,
        detail: Option<String>,
    },
    #[error("Cua Driver session is invalid")]
    InvalidSession,
    #[error("computer target changed")]
    TargetChanged,
    #[error("computer target is ambiguous")]
    TargetAmbiguous,
}

/// A session-bound client. Construct only after Wind policy and host ownership
/// have selected a trusted Driver transport.
pub struct CuaClient<T: DriverTransport> {
    pub(crate) transport: T,
    session: String,
    metadata: DaemonMetadata,
}

impl<T: DriverTransport> CuaClient<T> {
    pub fn connect(transport: T, session: impl Into<String>) -> Result<Self, CuaError> {
        let session = session.into();
        if session.is_empty()
            || session.len() > 128
            || !session
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(CuaError::InvalidSession);
        }
        let response = transport.exchange(&DaemonRequest {
            method: "metadata".to_string(),
            name: None,
            args: None,
            session_id: None,
            observation_origin: None,
            client_kind: None,
        })?;
        if !response.ok {
            return Err(CuaError::Protocol(
                "metadata request was rejected".to_string(),
            ));
        }
        let metadata: DaemonMetadata = serde_json::from_value(
            response
                .result
                .ok_or_else(|| CuaError::Protocol("metadata result is missing".to_string()))?,
        )
        .map_err(|error| CuaError::Protocol(error.to_string()))?;
        validate_metadata(&metadata)?;
        Ok(Self {
            transport,
            session,
            metadata,
        })
    }

    pub fn metadata(&self) -> &DaemonMetadata {
        &self.metadata
    }

    /// Only the operations with an explicit translation contract may cross
    /// this boundary. The Driver still applies its own managed policy.
    pub fn call(&self, operation: DriverOperation, mut args: Value) -> Result<Value, CuaError> {
        let object = args
            .as_object_mut()
            .ok_or_else(|| CuaError::Protocol("tool arguments must be an object".to_string()))?;
        for reserved in ["session", "_session_id", "_transport_session_id"] {
            if object.contains_key(reserved) {
                return Err(CuaError::Protocol(format!("reserved argument {reserved}")));
            }
        }
        object.insert("session".to_string(), Value::String(self.session.clone()));
        let response = self.transport.exchange(&DaemonRequest {
            method: "call".to_string(),
            name: Some(operation.as_str().to_string()),
            args: Some(args),
            session_id: Some(self.session.clone()),
            observation_origin: Some("direct".to_string()),
            client_kind: Some("unknown".to_string()),
        })?;
        if !response.ok {
            return Err(CuaError::DriverRejected {
                exit_code: response.exit_code,
                refusal_code: None,
                detail: response.error,
            });
        }
        let result = response
            .result
            .ok_or_else(|| CuaError::Protocol("tool result is missing".to_string()))?;
        if result.get("isError").and_then(Value::as_bool) == Some(true) {
            return Err(CuaError::DriverRejected {
                exit_code: None,
                refusal_code: result
                    .pointer("/structuredContent/refusal/code")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                detail: None,
            });
        }
        Ok(result)
    }

    /// Extract the structured tool result used by desktop and browser target
    /// translators. Text-only responses cannot authorize a semantic action.
    pub fn call_structured(
        &self,
        operation: DriverOperation,
        args: Value,
    ) -> Result<Value, CuaError> {
        self.call(operation, args)?
            .get("structuredContent")
            .cloned()
            .ok_or_else(|| CuaError::Protocol("structuredContent is missing".to_string()))
    }

    pub fn end_session(&self) -> Result<(), CuaError> {
        let response = self.transport.exchange(&DaemonRequest {
            method: "session_end".to_string(),
            name: None,
            args: None,
            session_id: Some(self.session.clone()),
            observation_origin: Some("direct".to_string()),
            client_kind: Some("unknown".to_string()),
        })?;
        if response.ok {
            Ok(())
        } else {
            Err(CuaError::DriverRejected {
                exit_code: response.exit_code,
                refusal_code: None,
                detail: response.error,
            })
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriverOperation {
    ListWindows,
    GetAccessibilityTree,
    Click,
    SetValue,
    BrowserPrepare,
    GetBrowserState,
    BrowserNavigate,
    BrowserClick,
    BrowserType,
}

impl DriverOperation {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ListWindows => "list_windows",
            Self::GetAccessibilityTree => "get_accessibility_tree",
            Self::Click => "click",
            Self::SetValue => "set_value",
            Self::BrowserPrepare => "browser_prepare",
            Self::GetBrowserState => "get_browser_state",
            Self::BrowserNavigate => "browser_navigate",
            Self::BrowserClick => "browser_click",
            Self::BrowserType => "browser_type",
        }
    }
}

fn validate_metadata(metadata: &DaemonMetadata) -> Result<(), CuaError> {
    if metadata.driver_version != PINNED_DRIVER_VERSION
        || metadata.contract_version != PINNED_CONTRACT_VERSION
        || metadata.tools_list_schema_version != PINNED_TOOLS_SCHEMA_VERSION
        || metadata.capability_version != PINNED_CAPABILITY_VERSION
        || metadata.mcp_protocol_version != PINNED_MCP_PROTOCOL_VERSION
        || metadata.pid == 0
    {
        return Err(CuaError::VersionMismatch(format!(
            "driver={}, contract={}, tools={}, capability={}, mcp={}, pid={}",
            metadata.driver_version,
            metadata.contract_version,
            metadata.tools_list_schema_version,
            metadata.capability_version,
            metadata.mcp_protocol_version,
            metadata.pid
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    struct RecordingTransport {
        responses: Mutex<VecDeque<DaemonResponse>>,
        requests: Mutex<Vec<DaemonRequest>>,
    }

    impl RecordingTransport {
        fn new(responses: Vec<DaemonResponse>) -> Self {
            Self {
                responses: Mutex::new(responses.into()),
                requests: Mutex::new(Vec::new()),
            }
        }
    }

    impl DriverTransport for RecordingTransport {
        fn exchange(&self, request: &DaemonRequest) -> Result<DaemonResponse, CuaError> {
            self.requests.lock().unwrap().push(request.clone());
            self.responses
                .lock()
                .unwrap()
                .pop_front()
                .ok_or_else(|| CuaError::Protocol("no fake response".to_string()))
        }
    }

    fn metadata() -> DaemonResponse {
        DaemonResponse {
            ok: true,
            result: Some(serde_json::json!({
                "driver_version": PINNED_DRIVER_VERSION,
                "contract_version": PINNED_CONTRACT_VERSION,
                "tools_list_schema_version": PINNED_TOOLS_SCHEMA_VERSION,
                "capability_version": PINNED_CAPABILITY_VERSION,
                "mcp_protocol_version": PINNED_MCP_PROTOCOL_VERSION,
                "pid": 1234,
                "embedded": false
            })),
            error: None,
            exit_code: None,
        }
    }

    #[test]
    fn handshake_and_call_bind_the_exact_session() {
        let transport = RecordingTransport::new(vec![
            metadata(),
            DaemonResponse {
                ok: true,
                result: Some(serde_json::json!({"windows": []})),
                error: None,
                exit_code: None,
            },
            DaemonResponse {
                ok: true,
                result: None,
                error: None,
                exit_code: None,
            },
        ]);
        let client = CuaClient::connect(transport, "wind-task_1").unwrap();
        assert_eq!(client.metadata().pid, 1234);
        assert_eq!(
            client
                .call(DriverOperation::ListWindows, serde_json::json!({}))
                .unwrap(),
            serde_json::json!({"windows": []})
        );
        client.end_session().unwrap();
        let requests = client.transport.requests.lock().unwrap();
        assert_eq!(requests[0].method, "metadata");
        assert_eq!(requests[1].method, "call");
        assert_eq!(requests[1].name.as_deref(), Some("list_windows"));
        assert_eq!(requests[1].session_id.as_deref(), Some("wind-task_1"));
        assert_eq!(requests[1].args.as_ref().unwrap()["session"], "wind-task_1");
        assert_eq!(requests[2].method, "session_end");
        assert_eq!(requests[2].session_id.as_deref(), Some("wind-task_1"));
    }

    #[test]
    fn version_mismatch_refuses_before_any_action() {
        let mut wrong = metadata();
        wrong.result.as_mut().unwrap()["contract_version"] = serde_json::json!("0.7.0");
        let result = CuaClient::connect(RecordingTransport::new(vec![wrong]), "wind-task_1");
        assert!(matches!(result, Err(CuaError::VersionMismatch(_))));
    }

    #[test]
    fn reserved_session_arguments_are_refused() {
        let client =
            CuaClient::connect(RecordingTransport::new(vec![metadata()]), "wind-task_1").unwrap();
        let result = client.call(
            DriverOperation::Click,
            serde_json::json!({"session": "other"}),
        );
        assert!(matches!(result, Err(CuaError::Protocol(_))));
        assert_eq!(client.transport.requests.lock().unwrap().len(), 1);
    }

    #[test]
    fn daemon_rejection_remains_typed_without_message_matching() {
        let transport = RecordingTransport::new(vec![
            metadata(),
            DaemonResponse {
                ok: false,
                result: None,
                error: Some("ambiguous_window_target".to_string()),
                exit_code: Some(77),
            },
        ]);
        let client = CuaClient::connect(transport, "wind-task_1").unwrap();
        assert_eq!(
            client.call(DriverOperation::Click, serde_json::json!({"pid": 42})),
            Err(CuaError::DriverRejected {
                exit_code: Some(77),
                refusal_code: None,
                detail: Some("ambiguous_window_target".to_string())
            })
        );
    }

    #[test]
    fn structured_refusal_is_not_a_successful_outer_response() {
        let transport = RecordingTransport::new(vec![
            metadata(),
            DaemonResponse {
                ok: true,
                result: Some(
                    serde_json::json!({"isError": true, "structuredContent": {"refusal": {"code": "browser_ref_stale"}}}),
                ),
                error: None,
                exit_code: None,
            },
        ]);
        let client = CuaClient::connect(transport, "wind-task_1").unwrap();
        assert_eq!(
            client.call_structured(
                DriverOperation::BrowserClick,
                serde_json::json!({"ref": "old"})
            ),
            Err(CuaError::DriverRejected {
                exit_code: None,
                refusal_code: Some("browser_ref_stale".to_string()),
                detail: None,
            })
        );
    }
}
