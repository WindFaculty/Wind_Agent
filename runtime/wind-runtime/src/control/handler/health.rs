//! Host readiness projection served by `control.health`.

use super::*;

impl RuntimeControl {
    pub(super) fn health(&self, request: &ControlRequest) -> Result<Value, RuntimeError> {
        let tasks = self
            .runtime
            .sessions
            .list(true)
            .map_err(|app| map_app(request, app))?;
        let degraded_reason = self.runtime.degraded_reason();
        let view = HealthView {
            status: if degraded_reason.is_some() {
                "DEGRADED".to_string()
            } else {
                "READY".to_string()
            },
            pid: std::process::id(),
            host_generation: self.generation,
            protocol_version: wind_protocol::control::CURRENT_CONTROL_PROTOCOL_VERSION,
            schema_version: wind_protocol::SCHEMA_VERSION,
            version: env!("CARGO_PKG_VERSION").to_string(),
            task_count: tasks.len() as u64,
            emergency_stopped: self.emergency_stopped(),
            degraded: degraded_reason.is_some(),
            degraded_reason,
            recovery: self.runtime.recovery().to_json(),
        };
        to_value(request, &view)
    }
}
