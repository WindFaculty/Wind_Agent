//! Global Asset Library control handlers (`assets_*`, desktop/02-assets).
//!
//! The seven methods map one-to-one onto the library service; this module owns
//! only wire decoding and typed error mapping. Files and SQL live in
//! `wind_adapters::assets`.

use serde_json::Value;
use wind_kernel::{ErrorCode, RuntimeError};
use wind_protocol::control::{ControlMethod, ControlRequest};

use crate::control::contract::{error, malformed};
use crate::control::handler::request_support::to_value;
use wind_adapters::assets::{AssetError, AssetImportRequest, AssetLibrary, AssetListQuery};

/// Route one `assets_*` request. The caller guarantees the method belongs to
/// this namespace.
pub(crate) fn dispatch(
    library: &AssetLibrary,
    request: &ControlRequest,
) -> Result<Value, RuntimeError> {
    match request.method {
        ControlMethod::AssetsList => list(library, request),
        ControlMethod::AssetsGet => get(library, request),
        ControlMethod::AssetsImport => import(library, request),
        ControlMethod::AssetsUpdate => update(library, request),
        ControlMethod::AssetsDelete => delete(library, request),
        ControlMethod::AssetsUsageGet => usage(library, request),
        ControlMethod::AssetsVersionsList => versions(library, request),
        _ => Err(malformed(
            request,
            "assets::dispatch only serves assets_* methods",
        )),
    }
}

fn list(library: &AssetLibrary, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let query = AssetListQuery {
        search: optional_string(request, "search")?,
        asset_type: optional_string(request, "type")?,
        tags: string_array(request, "tags")?,
        sort: optional_string(request, "sort")?,
    };
    let items = library
        .list(&query)
        .map_err(|failure| map_asset(request, failure))?;
    to_value(request, &items)
}

fn get(library: &AssetLibrary, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let asset_id = required_string(request, "asset_id")?;
    let detail = library
        .detail(&asset_id)
        .map_err(|failure| map_asset(request, failure))?;
    to_value(request, &detail)
}

fn import(library: &AssetLibrary, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let source = required_string(request, "source_path")?;
    let detail = library
        .import(AssetImportRequest {
            source_path: std::path::PathBuf::from(source),
            asset_type: optional_string(request, "type")?,
            tags: string_array(request, "tags")?,
        })
        .map_err(|failure| map_asset(request, failure))?;
    to_value(request, &detail)
}

fn update(library: &AssetLibrary, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let asset_id = required_string(request, "asset_id")?;
    let name = optional_string(request, "name")?;
    let tags = match request.payload.get("tags") {
        Some(_) => Some(string_array(request, "tags")?),
        None => None,
    };
    let detail = library
        .update(&asset_id, name, tags)
        .map_err(|failure| map_asset(request, failure))?;
    to_value(request, &detail)
}

fn delete(library: &AssetLibrary, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let asset_id = required_string(request, "asset_id")?;
    let report = library
        .delete(&asset_id)
        .map_err(|failure| map_asset(request, failure))?;
    to_value(request, &report)
}

fn usage(library: &AssetLibrary, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let asset_id = required_string(request, "asset_id")?;
    let rows = library
        .usage(&asset_id)
        .map_err(|failure| map_asset(request, failure))?;
    to_value(request, &rows)
}

fn versions(library: &AssetLibrary, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let asset_id = required_string(request, "asset_id")?;
    let rows = library
        .versions(&asset_id)
        .map_err(|failure| map_asset(request, failure))?;
    to_value(request, &rows)
}

fn required_string(request: &ControlRequest, field: &str) -> Result<String, RuntimeError> {
    optional_string(request, field)?.ok_or_else(|| {
        error(
            request,
            ErrorCode::InvalidCommand,
            format!("{field} must be a non-empty string"),
        )
    })
}

fn optional_string(request: &ControlRequest, field: &str) -> Result<Option<String>, RuntimeError> {
    match request.payload.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                return Err(error(
                    request,
                    ErrorCode::InvalidCommand,
                    format!("{field} must be a non-empty string"),
                ));
            }
            Ok(Some(trimmed.to_string()))
        }
        Some(_) => Err(error(
            request,
            ErrorCode::InvalidCommand,
            format!("{field} must be a string"),
        )),
    }
}

fn string_array(request: &ControlRequest, field: &str) -> Result<Vec<String>, RuntimeError> {
    match request.payload.get(field) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(values)) => {
            let mut out = Vec::with_capacity(values.len());
            for value in values {
                let Some(text) = value.as_str() else {
                    return Err(error(
                        request,
                        ErrorCode::InvalidCommand,
                        format!("{field} must be an array of strings"),
                    ));
                };
                out.push(text.to_string());
            }
            Ok(out)
        }
        Some(_) => Err(error(
            request,
            ErrorCode::InvalidCommand,
            format!("{field} must be an array of strings"),
        )),
    }
}

/// Map a library failure onto the wire error taxonomy. Not found and invalid
/// input stay distinct so the renderer can show the right panel.
fn map_asset(request: &ControlRequest, failure: AssetError) -> RuntimeError {
    match failure {
        AssetError::NotFound(_) => error(request, ErrorCode::NotFound, failure.to_string()),
        AssetError::Invalid(_) => error(request, ErrorCode::InvalidCommand, failure.to_string()),
        AssetError::Storage(storage) => RuntimeError::new(
            storage.code(),
            storage.to_string(),
            request.request_id.as_str(),
        ),
        AssetError::Io { .. } => error(request, ErrorCode::Internal, failure.to_string()),
    }
}
