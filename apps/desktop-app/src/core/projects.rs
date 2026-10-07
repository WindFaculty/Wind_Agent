//! Final-output catalog: typed queries and `AppCore` wrappers.
//!
//! Every method is a thin pass-through to the host control plane — the catalog
//! itself (metadata rows and file actions) lives in the host process, reached
//! over the named pipe exactly like missions and tasks. Nothing here reads the
//! database or opens a folder directly.
//!
//! Query structs use camelCase because the renderer sends the frozen feature
//! contract (`shared/types/projects.ts`); responses come back as `Value` and
//! are already camelCase from the host.

use serde::Deserialize;

use super::*;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputIdQuery {
    pub output_id: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectsExportQuery {
    pub output_id: String,
    pub target: String,
}

impl AppCore {
    /// Run one control call against the host, spawning it if needed.
    fn project_call<T>(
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

    pub fn projects_outputs_list(&mut self) -> Result<serde_json::Value, AppError> {
        self.project_call(|client| client.projects_outputs_list())
    }

    pub fn projects_output_get(
        &mut self,
        query: OutputIdQuery,
    ) -> Result<serde_json::Value, AppError> {
        self.project_call(|client| client.projects_output_get(&query.output_id))
    }

    pub fn projects_open_folder(
        &mut self,
        query: OutputIdQuery,
    ) -> Result<serde_json::Value, AppError> {
        self.project_call(|client| client.projects_open_folder(&query.output_id))
    }

    pub fn projects_export(
        &mut self,
        query: ProjectsExportQuery,
    ) -> Result<serde_json::Value, AppError> {
        let key = self.next_key("project-export");
        self.project_call(|client| {
            client.projects_export(&query.output_id, &query.target, &key)
        })
    }
}
