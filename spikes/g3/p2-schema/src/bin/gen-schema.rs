use std::path::{Path, PathBuf};

use schemars::schema_for;
use serde_json::json;
use windagent_protocol::{PROTOCOL_SCHEMA_VERSION, SessionUpdateNotification};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out_dir = std::env::args().nth(1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("schema"));
    std::fs::create_dir_all(&out_dir)?;

    let schema = schema_for!(SessionUpdateNotification);
    let mut root = serde_json::to_value(schema)?;
    root["$id"] = json!("https://windagent.invalid/protocol.schema.json");
    // Annotation for consumers; validators ignore unknown keywords.
    root["schema_version"] = json!(PROTOCOL_SCHEMA_VERSION);

    let path = out_dir.join("protocol.schema.json");
    let pretty = serde_json::to_string_pretty(&root)?;
    std::fs::write(&path, format!("{pretty}\n"))?;
    println!("wrote {}", Path::new(&path).display());
    Ok(())
}
