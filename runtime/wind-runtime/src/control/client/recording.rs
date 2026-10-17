//! Recording methods on the shared control client (desktop/10-film-recording).
//!
//! Kept in a child module so `client.rs` stays under the file-size gate; the
//! typed methods mirror `control/recording.rs` on the host side. Mutating calls
//! carry an idempotency key; `recording_status` is a read.

use serde_json::{Map, Value};
use wind_protocol::control::ControlMethod;

use super::{ControlClient, ControlClientError, ControlTransport};

impl<T: ControlTransport> ControlClient<T> {
    /// Start a recording through the capture plugin. `target_id`/`target_kind`/
    /// `title`/`profile` default in the plugin adapter when omitted.
    /// `approval_id` is the operator's approval token when one has been
    /// granted for screen capture; without it the broker refuses the start.
    #[allow(clippy::too_many_arguments)]
    pub fn recording_start(
        &mut self,
        recording_id: &str,
        target_id: Option<&str>,
        target_kind: Option<&str>,
        title: Option<&str>,
        profile: Option<&str>,
        approval_id: Option<&str>,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        let mut payload = recording_payload(recording_id);
        for (field, value) in [
            ("target_id", target_id),
            ("target_kind", target_kind),
            ("title", title),
            ("profile", profile),
            ("approval_id", approval_id),
        ] {
            if let Some(value) = value {
                payload.insert(field.to_string(), Value::String(value.to_string()));
            }
        }
        self.request(
            ControlMethod::RecordingStart,
            payload,
            Some(idempotency_key),
        )
    }

    pub fn recording_pause(
        &mut self,
        recording_id: &str,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        self.request(
            ControlMethod::RecordingPause,
            recording_payload(recording_id),
            Some(idempotency_key),
        )
    }

    pub fn recording_resume(
        &mut self,
        recording_id: &str,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        self.request(
            ControlMethod::RecordingResume,
            recording_payload(recording_id),
            Some(idempotency_key),
        )
    }

    pub fn recording_stop(
        &mut self,
        recording_id: &str,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        self.request(
            ControlMethod::RecordingStop,
            recording_payload(recording_id),
            Some(idempotency_key),
        )
    }

    pub fn recording_status(&mut self, recording_id: &str) -> Result<Value, ControlClientError> {
        self.request(
            ControlMethod::RecordingStatus,
            recording_payload(recording_id),
            None,
        )
    }

    /// Merge finalized segments into `export_id`. Absent `segment_ids` asks
    /// the plugin to export every decodable segment of the recording.
    pub fn recording_export(
        &mut self,
        recording_id: &str,
        export_id: &str,
        segment_ids: Option<&[String]>,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        let mut payload = recording_payload(recording_id);
        payload.insert(
            "export_id".to_string(),
            Value::String(export_id.to_string()),
        );
        if let Some(segment_ids) = segment_ids {
            payload.insert(
                "segment_ids".to_string(),
                Value::Array(
                    segment_ids
                        .iter()
                        .map(|id| Value::String(id.clone()))
                        .collect(),
                ),
            );
        }
        self.request(
            ControlMethod::RecordingExport,
            payload,
            Some(idempotency_key),
        )
    }
}

fn recording_payload(recording_id: &str) -> Map<String, Value> {
    let mut payload = Map::new();
    payload.insert(
        "recording_id".to_string(),
        Value::String(recording_id.to_string()),
    );
    payload
}
