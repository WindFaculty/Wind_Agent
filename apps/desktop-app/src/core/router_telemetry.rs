//! Router telemetry reads over the host control plane
//! (`desktop/05-router-dashboard`).
//!
//! One method per V1 command; every read goes through `ensure_host` and the
//! shared control client, so the renderer never touches a database. Query
//! structs are camelCase on the IPC boundary (OWNERSHIP.md section 2); the
//! control-plane payload is snake_case either way.

use serde::Deserialize;

use super::*;

/// `router_dashboard_get` query. `windowHours` absent = host default (24).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardQuery {
    pub window_hours: Option<u32>,
}

/// `router_requests_list` query; every field is optional.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestsQuery {
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub result: Option<String>,
    pub session_id: Option<String>,
    pub limit: Option<u32>,
}

/// `router_request_get` query.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestByIdQuery {
    pub request_id: String,
}

impl AppCore {
    /// Reach the host, spawning it when necessary. A telemetry read is a real
    /// backend read: a host that cannot be reached is an error, not an empty
    /// dashboard.
    fn telemetry_client(&mut self) -> Result<&mut ControlClient<PipeTransport>, AppError> {
        self.ensure_host()?;
        self.client
            .as_mut()
            .ok_or_else(|| AppError::State("host client is not connected".to_string()))
    }

    pub fn router_dashboard_get(
        &mut self,
        query: DashboardQuery,
    ) -> Result<serde_json::Value, AppError> {
        let client = self.telemetry_client()?;
        Ok(client.router_dashboard_get(query.window_hours)?)
    }

    pub fn router_health_get(&mut self) -> Result<serde_json::Value, AppError> {
        let client = self.telemetry_client()?;
        Ok(client.router_health_get()?)
    }

    pub fn router_requests_list(
        &mut self,
        query: RequestsQuery,
    ) -> Result<serde_json::Value, AppError> {
        let client = self.telemetry_client()?;
        Ok(client.router_requests_list(
            query.provider_id.as_deref(),
            query.model.as_deref(),
            query.result.as_deref(),
            query.session_id.as_deref(),
            query.limit,
        )?)
    }

    pub fn router_request_get(
        &mut self,
        query: RequestByIdQuery,
    ) -> Result<serde_json::Value, AppError> {
        let client = self.telemetry_client()?;
        Ok(client.router_request_get(&query.request_id)?)
    }
}
