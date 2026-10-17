//! `settings_get` / `settings_set`: what the host serves and what it will do
//! with a runtime-scoped setting.
//!
//! Split out of `handler.rs` to keep that file under the 1000-line gate in
//! `tests/architecture/file_size.rs`, same reason as `request_support`.

use super::*;

impl RuntimeControl {
    pub(super) fn settings_get(&self, request: &ControlRequest) -> Result<Value, RuntimeError> {
        let _ = request;
        let value = json!({
            "effective": self.runtime.config().to_safe_json(),
            "selected_model": self.runtime.models.selected_model(),
            "router_backed": self.runtime.models.router_backed(),
            "providers": self.runtime.models.providers_config().to_safe_json(),
            "tool_policy": self.runtime.tools.policy_summary(),
        });
        Ok(value)
    }

    /// `settings_set`: accept a runtime-scoped setting the host can reason about
    /// and report exactly what happens to it.
    ///
    /// There is no in-process knob to rewire: the agent's model, the tool policy
    /// and provider configuration are loaded once from `config/*.toml` at boot
    /// (`composition/runtime_builder.rs:191-198`). The honest answer for a
    /// changed value is therefore `applied: false, requires_restart: true` — a
    /// silent success would recreate "UI says saved but the runtime never sees
    /// it". The caller persists the value where the host reads it at boot
    /// (`config/providers.toml`); this method makes the *running* host
    /// acknowledge the request instead of pretending it applied it. A key no
    /// host path consumes is refused outright.
    pub(super) fn settings_set(&self, request: &ControlRequest) -> Result<Value, RuntimeError> {
        let key = request
            .payload
            .get("key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .ok_or_else(|| {
                error(
                    request,
                    ErrorCode::InvalidCommand,
                    "settings_set requires a non-empty key",
                )
            })?;
        let value = request
            .payload
            .get("value")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                error(
                    request,
                    ErrorCode::InvalidCommand,
                    "settings_set requires a non-empty string value",
                )
            })?;
        match key {
            "runtime.model" => {
                let current = self.runtime.models.selected_model().unwrap_or_default();
                let applied = current == value;
                Ok(json!({
                    "key": key,
                    "value": value,
                    "applied": applied,
                    "requires_restart": !applied,
                    "owner": "wind-host",
                    "note": if applied {
                        "the running host already serves this model"
                    } else {
                        "the running host keeps its boot configuration; \
                         wind-host reads config/providers.toml on its next start"
                    },
                }))
            }
            other => Err(error(
                request,
                ErrorCode::InvalidCommand,
                format!(
                    "wind-host does not consume setting `{other}`; supported keys: runtime.model"
                ),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composition::test_support::scripted_runtime;
    use wind_kernel::RequestId;

    fn settings_set_request(key: &str, value: serde_json::Value) -> ControlRequest {
        let mut payload = serde_json::Map::new();
        payload.insert("key".to_string(), serde_json::json!(key));
        payload.insert("value".to_string(), value);
        ControlRequest {
            request_id: RequestId::new("req-test-settings-set").expect("canonical request id"),
            protocol_version: wind_protocol::control::CURRENT_CONTROL_PROTOCOL_VERSION,
            deadline_ms: None,
            idempotency_key: None,
            method: ControlMethod::SettingsSet,
            payload,
        }
    }

    /// `settings_set` must never report a value the running host did not apply.
    /// The scripted runtime's selection is fixed at boot, so a different model
    /// has to come back as `requires_restart`, and a key no host path consumes
    /// is refused instead of silently accepted.
    #[test]
    fn settings_set_reports_exactly_what_the_running_host_applies() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = scripted_runtime(dir.path());
        let control = RuntimeControl::new(Arc::clone(&runtime), dir.path().to_path_buf(), 1);

        let current = runtime
            .models
            .selected_model()
            .expect("the scripted runtime selects a model")
            .to_string();
        let response = control.handle(&settings_set_request(
            "runtime.model",
            serde_json::json!(current),
        ));
        assert!(response.ok, "{response:?}");
        let value = response.result.expect("settings_set result");
        assert_eq!(value["applied"], true);
        assert_eq!(value["requires_restart"], false);

        let response = control.handle(&settings_set_request(
            "runtime.model",
            serde_json::json!("openrouter/openai/gpt-4o-mini"),
        ));
        assert!(response.ok, "{response:?}");
        let value = response.result.expect("settings_set result");
        assert_eq!(value["applied"], false);
        assert_eq!(value["requires_restart"], true);
        assert!(
            value["note"]
                .as_str()
                .unwrap_or_default()
                .contains("boot configuration"),
            "{value:?}"
        );

        let response = control.handle(&settings_set_request(
            "security.privacyMode",
            serde_json::json!("local_only"),
        ));
        assert!(!response.ok, "{response:?}");
        assert_eq!(
            response.error.expect("typed error").code,
            ErrorCode::InvalidCommand
        );
    }
}
