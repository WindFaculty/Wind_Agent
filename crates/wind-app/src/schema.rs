//! Composed schema generation for the `wind schema`/doctor commands (P11).
//!
//! `wind-protocol` owns the command/event/error/id/protocol-version schemas and
//! `wind-model` owns the model protocol schema; this module only concatenates
//! them in canonical order for the CLI and doctor checks. P12 moves schema
//! verification behind the runtime facade.

use wind_protocol::schema::{self as protocol, GeneratedSchema};

/// Generate every committed schema artifact: protocol schemas plus the model
/// protocol schema, in canonical order.
pub fn generate_all() -> Vec<GeneratedSchema> {
    let mut artifacts = protocol::generate_all();
    let model = GeneratedSchema {
        path: wind_model::schema::MODEL_PROTOCOL_SCHEMA_FILE,
        content: protocol::render(&wind_model::schema::model_protocol_schema()),
    };
    let insert_at = artifacts
        .iter()
        .position(|artifact| artifact.path == protocol::PROTOCOL_VERSION_FILE)
        .unwrap_or(artifacts.len());
    artifacts.insert(insert_at, model);
    artifacts
}
