//! Writes the API v4 contract as one JSON file: types, methods, topics.

use std::path::PathBuf;

use serde_json::json;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let output = std::env::args_os().nth(1).map_or_else(
        || PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/schema/api.v4.json")),
        PathBuf::from,
    );
    let mut registry = windagent_api_v4::registry();
    let _ = registry
        .schemas
        .subschema_for::<windagent_api_v4::error::ApiError>();
    let document = json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$id": "https://windagent.invalid/api.v4.json",
        "x-api-version": windagent_api_v4::frame::API_VERSION,
        "x-methods": registry.methods,
        "x-topics": registry.topics,
        "$defs": registry.schemas.take_definitions(true),
    });
    std::fs::write(&output, serde_json::to_string_pretty(&document)? + "\n")?;
    println!("wrote {}", output.display());
    Ok(())
}
