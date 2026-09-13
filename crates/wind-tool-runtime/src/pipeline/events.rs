//! Event append helper shared by the pipeline modules. Events are appended in
//! the same transaction as the state change they describe.

use serde_json::{Map, Value};
use wind_domain::{CorrelationId, SessionId};
use wind_event_runtime::{EventPointer, EventRuntimeError, EventStore};
use wind_storage::WriteTx;

pub(crate) fn append_tool_event(
    events: &EventStore,
    tx: &WriteTx<'_>,
    kind: &str,
    session_id: &SessionId,
    _turn_id: Option<&wind_domain::TurnId>,
    payload: Value,
) -> Result<EventPointer, EventRuntimeError> {
    let correlation = CorrelationId::new("corr_tool_pipeline")
        .map_err(|error| EventRuntimeError::InvalidEvent(error.to_string()))?;
    let payload_map: Map<String, Value> = match payload {
        Value::Object(map) => map,
        other => {
            let mut map = Map::new();
            map.insert("value".to_string(), other);
            map
        }
    };
    let draft = events.draft(kind, session_id, &correlation, payload_map)?;
    events.append(tx, draft)
}
