//! Final-output catalog methods on the shared control client
//! (desktop/04-projects).
//!
//! Kept in a child module so `client.rs` stays under the file-size gate; child
//! modules can extend the same `impl` block and reach the parent's privates.

use serde_json::{Map, Value};
use wind_protocol::control::ControlMethod;

use super::{ControlClient, ControlClientError, ControlTransport};

impl<T: ControlTransport> ControlClient<T> {
    /// The whole catalog, newest render first. The frozen renderer command has
    /// no query, so there is no filter payload on this wire method.
    pub fn projects_outputs_list(&mut self) -> Result<Value, ControlClientError> {
        self.request(ControlMethod::ProjectsOutputsList, Map::new(), None)
    }

    pub fn projects_output_get(&mut self, output_id: &str) -> Result<Value, ControlClientError> {
        self.request(
            ControlMethod::ProjectsOutputGet,
            output_payload(output_id),
            None,
        )
    }

    /// Open the folder that contains the delivered file.
    pub fn projects_open_folder(&mut self, output_id: &str) -> Result<Value, ControlClientError> {
        self.request(
            ControlMethod::ProjectsOpenFolder,
            output_payload(output_id),
            None,
        )
    }

    /// Export one output. `copy` writes a real file, so the method is mutating
    /// and carries the caller's idempotency key; a retry replays the receipt
    /// instead of copying twice.
    pub fn projects_export(
        &mut self,
        output_id: &str,
        target: &str,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        let mut payload = output_payload(output_id);
        payload.insert("target".to_string(), Value::String(target.to_string()));
        self.request(
            ControlMethod::ProjectsExport,
            payload,
            Some(idempotency_key),
        )
    }
}

fn output_payload(output_id: &str) -> Map<String, Value> {
    let mut payload = Map::new();
    payload.insert(
        "output_id".to_string(),
        Value::String(output_id.to_string()),
    );
    payload
}
