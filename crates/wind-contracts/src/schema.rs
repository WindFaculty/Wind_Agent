//! Compatibility aggregation (P11) for the deprecated `schema` module.
//!
//! Protocol schemas are owned by `wind-protocol::schema`; the model protocol
//! schema is owned by `wind-model::schema`. `generate_all` only concatenates
//! the two owners in the historical order so `wind schema generate|check` and
//! the doctor keep working until P13.

pub use wind_model::schema::{model_protocol_schema, MODEL_PROTOCOL_SCHEMA_FILE};
pub use wind_protocol::schema::{
    command_envelope_schema, errors_schema, event_envelope_schema, ids_schema,
    protocol_version_document, render, GeneratedSchema, COMMAND_ENVELOPE_SCHEMA_FILE,
    ERRORS_SCHEMA_FILE, EVENT_ENVELOPE_SCHEMA_FILE, IDS_SCHEMA_FILE, PROTOCOL_VERSION_FILE,
};

/// Generate every committed schema artifact in canonical order.
pub fn generate_all() -> Vec<GeneratedSchema> {
    let mut artifacts = wind_protocol::schema::generate_all();
    let model = GeneratedSchema {
        path: MODEL_PROTOCOL_SCHEMA_FILE,
        content: render(&model_protocol_schema()),
    };
    let insert_at = artifacts
        .iter()
        .position(|artifact| artifact.path == PROTOCOL_VERSION_FILE)
        .unwrap_or(artifacts.len());
    artifacts.insert(insert_at, model);
    artifacts
}
