//! Recording control: typed queries and `AppCore` wrappers
//! (desktop/10-film-recording).
//!
//! Every method is a thin pass-through to the host control plane: the capture
//! plugin owns the live recording state and the host owns the durable
//! integration receipt, so nothing here holds a recorder or reads a segment
//! file. Query structs use camelCase because the renderer sends the frozen
//! feature contract; response payloads stay snake_case and are shared with the
//! integration dispatch envelope.
//!
//! The recording profile is the one mapping this module owns:
//! `DesktopSettings::recording_profile` is a resolution choice
//! (`1080p60`/`1600p60`/`720p30`, `apps/desktop/src/onboarding.rs:365-379`)
//! while the capture plugin's `capture.start` takes an encoder profile
//! (`efficient`/`balanced`/`quality`, `adapter.rs:175-184`). The mapping is
//! stated once here so the settings choice actually reaches the encoder.

use serde::Deserialize;

use super::*;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingStartQuery {
    /// The UI normally lets the backend mint this; a caller may pin one.
    pub recording_id: Option<String>,
    pub target_id: Option<String>,
    pub target_kind: Option<String>,
    pub title: Option<String>,
    /// The operator's approval token for screen capture. Screen capture is a
    /// High-risk capability and the broker refuses a start without one; the
    /// desktop has no approval UI yet, so this stays an explicit wire field.
    pub approval_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingIdQuery {
    pub recording_id: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingExportQuery {
    pub recording_id: String,
    pub export_id: Option<String>,
    /// Absent means "every decodable segment of the recording".
    pub segment_ids: Option<Vec<String>>,
}

/// The encoder profile the persisted settings choice means.
pub fn capture_profile(recording_profile: &str) -> &'static str {
    match recording_profile {
        "720p30" => "efficient",
        "1600p60" => "quality",
        _ => "balanced",
    }
}

impl AppCore {
    /// Run one control call against the host, spawning it if needed.
    fn recording_call<T>(
        &mut self,
        call: impl FnOnce(&mut ControlClient<PipeTransport>) -> Result<T, ControlClientError>,
    ) -> Result<T, AppError> {
        self.ensure_host()?;
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| AppError::State("host client is not connected".to_string()))?;
        Ok(call(client)?)
    }

    pub fn recording_start(
        &mut self,
        query: RecordingStartQuery,
    ) -> Result<serde_json::Value, AppError> {
        let key = self.next_key("recording-start");
        let recording_id = query
            .recording_id
            .unwrap_or_else(|| key.replace("desktop-", "rec-"));
        let profile = capture_profile(&self.settings.recording_profile);
        self.recording_call(|client| {
            client.recording_start(
                &recording_id,
                query.target_id.as_deref(),
                query.target_kind.as_deref(),
                query.title.as_deref(),
                Some(profile),
                query.approval_id.as_deref(),
                &key,
            )
        })
    }

    pub fn recording_pause(
        &mut self,
        query: RecordingIdQuery,
    ) -> Result<serde_json::Value, AppError> {
        let key = self.next_key("recording-pause");
        self.recording_call(|client| client.recording_pause(&query.recording_id, &key))
    }

    pub fn recording_resume(
        &mut self,
        query: RecordingIdQuery,
    ) -> Result<serde_json::Value, AppError> {
        let key = self.next_key("recording-resume");
        self.recording_call(|client| client.recording_resume(&query.recording_id, &key))
    }

    pub fn recording_stop(
        &mut self,
        query: RecordingIdQuery,
    ) -> Result<serde_json::Value, AppError> {
        let key = self.next_key("recording-stop");
        self.recording_call(|client| client.recording_stop(&query.recording_id, &key))
    }

    pub fn recording_status(
        &mut self,
        query: RecordingIdQuery,
    ) -> Result<serde_json::Value, AppError> {
        self.recording_call(|client| client.recording_status(&query.recording_id))
    }

    pub fn recording_export(
        &mut self,
        query: RecordingExportQuery,
    ) -> Result<serde_json::Value, AppError> {
        let key = self.next_key("recording-export");
        let export_id = query
            .export_id
            .unwrap_or_else(|| key.replace("desktop-", "export-"));
        self.recording_call(|client| {
            client.recording_export(
                &query.recording_id,
                &export_id,
                query.segment_ids.as_deref(),
                &key,
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{capture_profile, RecordingExportQuery, RecordingStartQuery};
    use serde_json::json;

    #[test]
    fn the_settings_choice_maps_to_the_plugins_encoder_profile() {
        assert_eq!(capture_profile("720p30"), "efficient");
        assert_eq!(capture_profile("1600p60"), "quality");
        assert_eq!(capture_profile("1080p60"), "balanced");
        // An unknown value is the balanced default, never a silent 4K claim.
        assert_eq!(capture_profile("8k240"), "balanced");
    }

    #[test]
    fn query_structs_deserialize_from_the_renderer_casing() {
        let start: RecordingStartQuery = serde_json::from_value(json!({
            "recordingId": "rec-1",
            "targetId": "monitor-1",
            "targetKind": "monitor",
            "title": "take 1",
        }))
        .unwrap();
        assert_eq!(start.recording_id.as_deref(), Some("rec-1"));
        assert_eq!(start.target_kind.as_deref(), Some("monitor"));

        let export: RecordingExportQuery = serde_json::from_value(json!({
            "recordingId": "rec-1",
            "exportId": "art-1",
            "segmentIds": ["seg-000001"],
        }))
        .unwrap();
        assert_eq!(
            export.segment_ids.as_deref(),
            Some(&["seg-000001".to_string()][..])
        );
    }
}
