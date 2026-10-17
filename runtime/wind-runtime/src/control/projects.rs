//! Final-output catalog control handlers (`projects_*`, desktop/04-projects).
//!
//! The four methods map one-to-one onto [`OutputCatalog`]; this module owns
//! only wire decoding and typed error mapping. SQL and file actions live in
//! `wind_adapters::projects`.

use serde_json::Value;
use wind_kernel::{ErrorCode, RuntimeError};
use wind_protocol::control::{ControlMethod, ControlRequest};

use crate::control::contract::{error, malformed};
use crate::control::handler::request_support::to_value;
use wind_adapters::projects::{OutputCatalog, OutputListQuery, ProjectError};

/// Route one `projects_*` request. The caller guarantees the method belongs to
/// this namespace.
pub(crate) fn dispatch(
    catalog: &OutputCatalog,
    request: &ControlRequest,
) -> Result<Value, RuntimeError> {
    match request.method {
        ControlMethod::ProjectsOutputsList => list(catalog, request),
        ControlMethod::ProjectsOutputGet => get(catalog, request),
        ControlMethod::ProjectsOpenFolder => open_folder(catalog, request),
        ControlMethod::ProjectsExport => export(catalog, request),
        _ => Err(malformed(
            request,
            "projects::dispatch only serves projects_* methods",
        )),
    }
}

fn list(catalog: &OutputCatalog, request: &ControlRequest) -> Result<Value, RuntimeError> {
    // The frozen renderer command carries no query, so the control surface runs
    // the default view: every status, newest first. Filters/sorting exist on
    // the service and are exercised by its tests.
    let items = catalog
        .list(&OutputListQuery::default())
        .map_err(|failure| map_project(request, failure))?;
    to_value(request, &items)
}

fn get(catalog: &OutputCatalog, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let output_id = required_string(request, "output_id")?;
    let detail = catalog
        .detail(&output_id)
        .map_err(|failure| map_project(request, failure))?;
    to_value(request, &detail)
}

fn open_folder(catalog: &OutputCatalog, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let output_id = required_string(request, "output_id")?;
    let report = catalog
        .open_folder(&output_id)
        .map_err(|failure| map_project(request, failure))?;
    to_value(request, &report)
}

fn export(catalog: &OutputCatalog, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let output_id = required_string(request, "output_id")?;
    let target = required_string(request, "target")?;
    let report = catalog
        .export(&output_id, &target)
        .map_err(|failure| map_project(request, failure))?;
    to_value(request, &report)
}

fn required_string(request: &ControlRequest, field: &str) -> Result<String, RuntimeError> {
    match request.payload.get(field) {
        Some(Value::String(value)) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                return Err(error(
                    request,
                    ErrorCode::InvalidCommand,
                    format!("{field} must be a non-empty string"),
                ));
            }
            Ok(trimmed.to_string())
        }
        _ => Err(error(
            request,
            ErrorCode::InvalidCommand,
            format!("{field} must be a non-empty string"),
        )),
    }
}

/// Map a catalog failure onto the wire error taxonomy. Missing output, invalid
/// input, an escaped path and an unimplemented target all stay distinct so the
/// renderer can show the right panel.
fn map_project(request: &ControlRequest, failure: ProjectError) -> RuntimeError {
    match failure {
        ProjectError::NotFound(_) => error(request, ErrorCode::NotFound, failure.to_string()),
        ProjectError::Invalid(_) => error(request, ErrorCode::InvalidCommand, failure.to_string()),
        ProjectError::OutsideWorkspace(_) => error(
            request,
            ErrorCode::PathOutsideWorkspace,
            failure.to_string(),
        ),
        ProjectError::Unsupported(_) => error(
            request,
            ErrorCode::CapabilityUnsupported,
            failure.to_string(),
        ),
        ProjectError::Storage(storage) => RuntimeError::new(
            storage.code(),
            storage.to_string(),
            request.request_id.as_str(),
        ),
        ProjectError::Io { .. } => error(request, ErrorCode::Internal, failure.to_string()),
    }
}
