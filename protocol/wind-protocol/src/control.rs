//! Control-plane wire contract (WA03.P1).
//!
//! The desktop/host control plane speaks a single, versioned envelope over the
//! local IPC transport. This module owns the wire vocabulary only:
//!
//! * [`ControlRequest`] / [`ControlResponse`] — request/response framing with
//!   `request_id`, `protocol_version`, an optional `deadline_ms`, an explicit
//!   method allowlist and an idempotency key for every mutating method;
//! * [`ControlEvent`] — one durable event delivered by the snapshot/event tail;
//! * [`SnapshotWatermark`] — the sequence a snapshot was taken at, so a client
//!   can subscribe from exactly that point without losing or replaying a
//!   transition.
//!
//! The contract never contains a business service or a transport mechanism.
//! The transport (Windows named pipe) lives in `wind-platform`; the service and
//! client live in `wind-runtime::control`.

use crate::error::ContractError;
use crate::event::EventEnvelope;
use crate::version::IdempotencyKey;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use wind_kernel::{RequestId, RuntimeError, SessionId};

/// Control protocol version negotiated at connect time.
pub const CURRENT_CONTROL_PROTOCOL_VERSION: u32 = 1;
/// Oldest control protocol version this build still accepts (compatibility
/// window). Requests outside the window fail closed before dispatch.
pub const MIN_CONTROL_PROTOCOL_VERSION: u32 = 1;
/// Largest encoded control frame accepted on either direction (1 MiB).
pub const MAX_CONTROL_MESSAGE_BYTES: usize = 1_048_576;
/// Longest accepted request deadline (24h); `None` means "host default".
pub const MAX_CONTROL_DEADLINE_MS: u64 = 86_400_000;

/// Dispatchable control methods. This is the complete allowlist: a peer can
/// never reach the runtime through any method not enumerated here (no generic
/// shell bridge).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlMethod {
    Health,
    TaskCreate,
    TaskGet,
    TaskList,
    TaskStart,
    TaskPause,
    TaskResume,
    TaskCancel,
    TaskSnapshot,
    TaskSubscribe,
    SettingsGet,
    GrantsGet,
    EmergencyStop,
}

impl ControlMethod {
    pub const ALL: [ControlMethod; 13] = [
        ControlMethod::Health,
        ControlMethod::TaskCreate,
        ControlMethod::TaskGet,
        ControlMethod::TaskList,
        ControlMethod::TaskStart,
        ControlMethod::TaskPause,
        ControlMethod::TaskResume,
        ControlMethod::TaskCancel,
        ControlMethod::TaskSnapshot,
        ControlMethod::TaskSubscribe,
        ControlMethod::SettingsGet,
        ControlMethod::GrantsGet,
        ControlMethod::EmergencyStop,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            ControlMethod::Health => "health",
            ControlMethod::TaskCreate => "task_create",
            ControlMethod::TaskGet => "task_get",
            ControlMethod::TaskList => "task_list",
            ControlMethod::TaskStart => "task_start",
            ControlMethod::TaskPause => "task_pause",
            ControlMethod::TaskResume => "task_resume",
            ControlMethod::TaskCancel => "task_cancel",
            ControlMethod::TaskSnapshot => "task_snapshot",
            ControlMethod::TaskSubscribe => "task_subscribe",
            ControlMethod::SettingsGet => "settings_get",
            ControlMethod::GrantsGet => "grants_get",
            ControlMethod::EmergencyStop => "emergency_stop",
        }
    }

    /// Parse a method from the allowlist. Unknown methods return `None` and the
    /// caller rejects the frame before dispatch.
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(method: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|entry| entry.as_str() == method)
    }

    /// Whether the method may mutate durable state. Mutating methods require an
    /// `idempotency_key`, and the runtime refuses to replay them otherwise.
    pub const fn is_mutating(self) -> bool {
        matches!(
            self,
            ControlMethod::TaskCreate
                | ControlMethod::TaskStart
                | ControlMethod::TaskPause
                | ControlMethod::TaskResume
                | ControlMethod::TaskCancel
                | ControlMethod::EmergencyStop
        )
    }

    /// Required payload fields (mirrors the service's typed input).
    pub fn required_fields(self) -> &'static [&'static str] {
        match self {
            ControlMethod::Health
            | ControlMethod::TaskList
            | ControlMethod::SettingsGet
            | ControlMethod::GrantsGet
            | ControlMethod::EmergencyStop => &[],
            ControlMethod::TaskCreate => &["mode"],
            ControlMethod::TaskGet
            | ControlMethod::TaskStart
            | ControlMethod::TaskPause
            | ControlMethod::TaskResume
            | ControlMethod::TaskCancel
            | ControlMethod::TaskSnapshot => &["task_id"],
            ControlMethod::TaskSubscribe => &["task_id", "after_sequence"],
        }
    }

    pub fn optional_fields(self) -> &'static [&'static str] {
        match self {
            ControlMethod::TaskCreate => &["workspace_root", "goal"],
            ControlMethod::TaskList => &["include_archived"],
            ControlMethod::TaskSubscribe => &["max_events", "retention"],
            ControlMethod::GrantsGet => &["task_id"],
            ControlMethod::EmergencyStop => &["reason"],
            _ => &[],
        }
    }
}

/// One request on the control plane.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlRequest {
    pub request_id: RequestId,
    pub protocol_version: u32,
    #[serde(default)]
    pub deadline_ms: Option<u64>,
    #[serde(default)]
    pub idempotency_key: Option<IdempotencyKey>,
    pub method: ControlMethod,
    #[serde(default)]
    pub payload: Map<String, Value>,
}

impl ControlRequest {
    pub fn from_json_str(raw: &str) -> Result<Self, ContractError> {
        let request: ControlRequest = serde_json::from_str(raw)?;
        request.validate()?;
        Ok(request)
    }

    pub fn to_json_string(&self) -> Result<String, ContractError> {
        Ok(serde_json::to_string(self)?)
    }

    pub fn validate(&self) -> Result<(), ContractError> {
        if !(MIN_CONTROL_PROTOCOL_VERSION..=CURRENT_CONTROL_PROTOCOL_VERSION)
            .contains(&self.protocol_version)
        {
            return Err(ContractError::UnsupportedProtocolVersion {
                found: self.protocol_version,
                supported: CURRENT_CONTROL_PROTOCOL_VERSION,
            });
        }
        if let Some(deadline) = self.deadline_ms {
            if deadline == 0 || deadline > MAX_CONTROL_DEADLINE_MS {
                return Err(ContractError::field(
                    "deadline_ms",
                    format!("must be 1..={MAX_CONTROL_DEADLINE_MS}"),
                ));
            }
        }
        if self.method.is_mutating() && self.idempotency_key.is_none() {
            return Err(ContractError::payload(
                self.method.as_str(),
                "mutating control methods require an idempotency_key",
            ));
        }
        for field in self.method.required_fields() {
            if !self.payload.contains_key(*field) {
                return Err(ContractError::payload(
                    self.method.as_str(),
                    format!("missing required field {field}"),
                ));
            }
        }
        let allowed = self
            .method
            .required_fields()
            .iter()
            .chain(self.method.optional_fields().iter())
            .copied()
            .collect::<Vec<_>>();
        for key in self.payload.keys() {
            if !allowed.contains(&key.as_str()) {
                return Err(ContractError::payload(
                    self.method.as_str(),
                    format!("unknown payload field {key}"),
                ));
            }
        }
        // `task_id` and `after_sequence` are canonical when present.
        if let Some(task) = self.payload.get("task_id") {
            validate_session_id(task)?;
        }
        if let Some(after) = self.payload.get("after_sequence") {
            if after.as_u64().is_none() {
                return Err(ContractError::payload(
                    self.method.as_str(),
                    "after_sequence must be an unsigned integer",
                ));
            }
        }
        Ok(())
    }

    pub fn task_id(&self) -> Option<Result<SessionId, ContractError>> {
        self.payload
            .get("task_id")
            .map(validate_session_id)
            .or_else(|| {
                if self.method.required_fields().contains(&"task_id") {
                    Some(Err(ContractError::payload(
                        self.method.as_str(),
                        "missing required field task_id",
                    )))
                } else {
                    None
                }
            })
    }
}

fn validate_session_id(value: &Value) -> Result<SessionId, ContractError> {
    match value.as_str() {
        Some(raw) => SessionId::new(raw).map_err(|error| {
            ContractError::field("task_id", format!("invalid session id: {error}"))
        }),
        None => Err(ContractError::field("task_id", "expected a string")),
    }
}

/// One response on the control plane. `ok` and the result/error pair are
/// mutually exclusive.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlResponse {
    pub request_id: RequestId,
    pub protocol_version: u32,
    pub ok: bool,
    #[serde(default)]
    pub result: Option<Value>,
    #[serde(default)]
    pub error: Option<RuntimeError>,
}

impl ControlResponse {
    pub fn success(request_id: RequestId, result: Value) -> Self {
        Self {
            request_id,
            protocol_version: CURRENT_CONTROL_PROTOCOL_VERSION,
            ok: true,
            result: Some(result),
            error: None,
        }
    }

    pub fn failure(request_id: RequestId, error: RuntimeError) -> Self {
        Self {
            request_id,
            protocol_version: CURRENT_CONTROL_PROTOCOL_VERSION,
            ok: false,
            result: None,
            error: Some(error),
        }
    }

    pub fn from_json_str(raw: &str) -> Result<Self, ContractError> {
        let response: ControlResponse = serde_json::from_str(raw)?;
        response.validate()?;
        Ok(response)
    }

    pub fn to_json_string(&self) -> Result<String, ContractError> {
        Ok(serde_json::to_string(self)?)
    }

    pub fn validate(&self) -> Result<(), ContractError> {
        if !(MIN_CONTROL_PROTOCOL_VERSION..=CURRENT_CONTROL_PROTOCOL_VERSION)
            .contains(&self.protocol_version)
        {
            return Err(ContractError::UnsupportedProtocolVersion {
                found: self.protocol_version,
                supported: CURRENT_CONTROL_PROTOCOL_VERSION,
            });
        }
        match (self.ok, &self.result, &self.error) {
            (true, Some(_), None) => Ok(()),
            (false, None, Some(_)) => Ok(()),
            _ => Err(ContractError::field(
                "ok",
                "ok responses carry only a result; failures carry only an error",
            )),
        }
    }

    /// Extract the error or a contract violation when a failure response is
    /// malformed.
    pub fn into_result(self) -> Result<Value, RuntimeError> {
        match (self.ok, self.result, self.error) {
            (true, Some(result), _) => Ok(result),
            (false, _, Some(error)) => Err(error),
            (_, result, _) => Err(RuntimeError::new(
                wind_kernel::ErrorCode::ProtocolError,
                format!(
                    "malformed control response (ok={}, has_result={})",
                    self.ok,
                    result.is_some()
                ),
                self.request_id.as_str(),
            )),
        }
    }
}

/// The sequence at which a snapshot was taken. A client subscribes from
/// `sequence`, so the first tail event has `sequence + 1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotWatermark {
    pub task_id: SessionId,
    pub sequence: u64,
    /// Host generation; a restart changes it and forces a resnapshot.
    pub generation: u64,
}

/// One durable event in the control event tail.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlEvent {
    pub task_id: SessionId,
    pub sequence: u64,
    pub event: EventEnvelope,
}

/// Bounded snapshot + tail batch. `cursor_expired` means the client fell
/// behind the retention window and must resnapshot instead of assuming it
/// replayed every transition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventTail {
    pub watermark: SnapshotWatermark,
    pub events: Vec<ControlEvent>,
    pub has_more: bool,
    pub cursor_expired: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use wind_kernel::RequestId;

    fn request(method: ControlMethod, key: Option<&str>) -> ControlRequest {
        ControlRequest {
            request_id: RequestId::new("req-1").unwrap(),
            protocol_version: CURRENT_CONTROL_PROTOCOL_VERSION,
            deadline_ms: None,
            idempotency_key: key.map(|k| IdempotencyKey::new(k).unwrap()),
            method,
            payload: Map::new(),
        }
    }

    #[test]
    fn method_allowlist_roundtrips_and_rejects_unknown() {
        for method in ControlMethod::ALL {
            assert_eq!(ControlMethod::from_str(method.as_str()), Some(method));
        }
        assert_eq!(ControlMethod::from_str("shell_exec"), None);
        assert_eq!(ControlMethod::from_str(""), None);
    }

    #[test]
    fn mutating_methods_require_idempotency() {
        let mut req = request(ControlMethod::EmergencyStop, None);
        assert!(req.validate().is_err());
        req.idempotency_key = Some(IdempotencyKey::new("idem_1").unwrap());
        assert!(req.validate().is_ok());
        // Read methods never require a key.
        assert!(request(ControlMethod::Health, None).validate().is_ok());
    }

    #[test]
    fn version_outside_window_is_rejected() {
        let mut req = request(ControlMethod::Health, None);
        req.protocol_version = 0;
        assert!(matches!(
            req.validate(),
            Err(ContractError::UnsupportedProtocolVersion { .. })
        ));
        req.protocol_version = CURRENT_CONTROL_PROTOCOL_VERSION + 1;
        assert!(req.validate().is_err());
    }

    #[test]
    fn required_and_unknown_fields_are_enforced() {
        let mut req = request(ControlMethod::TaskGet, None);
        assert!(req.validate().is_err());
        req.payload
            .insert("task_id".into(), serde_json::json!("ses_abc"));
        req.payload
            .insert("exec".into(), serde_json::json!("rm -rf"));
        assert!(req.validate().is_err(), "unknown payload field must fail");
    }

    #[test]
    fn response_result_and_error_are_exclusive() {
        let id = RequestId::new("req-2").unwrap();
        let ok = ControlResponse::success(id.clone(), serde_json::json!({"state": "READY"}));
        assert!(ok.validate().is_ok());
        assert_eq!(ok.into_result().unwrap()["state"], "READY");

        let err = ResponseFailure::build(id);
        assert!(err.validate().is_ok());
    }

    struct ResponseFailure;

    impl ResponseFailure {
        fn build(id: RequestId) -> ControlResponse {
            ControlResponse::failure(
                id,
                RuntimeError::new(wind_kernel::ErrorCode::NotFound, "no task", "corr_x"),
            )
        }
    }

    #[test]
    fn deadline_bounds_are_enforced() {
        let mut req = request(ControlMethod::Health, None);
        req.deadline_ms = Some(0);
        assert!(req.validate().is_err());
        req.deadline_ms = Some(MAX_CONTROL_DEADLINE_MS + 1);
        assert!(req.validate().is_err());
        req.deadline_ms = Some(1_000);
        assert!(req.validate().is_ok());
    }
}
