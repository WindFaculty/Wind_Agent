use super::*;

impl AppCore {
    pub fn settings_snapshot(&mut self) -> Result<SettingsSnapshot, AppError> {
        let host = self.host_status();
        let router = self.router_status();
        let (tool_policy, grants, note) = if host.reachable {
            let client = self
                .client
                .as_mut()
                .ok_or_else(|| AppError::State("host client is not connected".to_string()))?;
            let settings = client.settings().unwrap_or(serde_json::Value::Null);
            let grants = client.grants().unwrap_or(serde_json::Value::Null);
            (
                settings
                    .get("tool_policy")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null),
                grants,
                "live from the host".to_string(),
            )
        } else {
            (
                serde_json::Value::Null,
                serde_json::Value::Null,
                "host offline: policy/grants are unavailable".to_string(),
            )
        };
        Ok(SettingsSnapshot {
            channel: self.channel.as_str().to_string(),
            badge: self.badge().to_string(),
            app_version: APP_VERSION.to_string(),
            build_digest: self.build_digest.clone(),
            workspace_root: self.settings.workspace_root.clone(),
            budget_usd: self.settings.budget_usd,
            model: self.settings.model.clone(),
            recording_profile: self.settings.recording_profile.clone(),
            privacy_mode: self.settings.privacy_mode,
            config_revision: self.config_revision(),
            host,
            router,
            tool_policy,
            grants,
            note,
        })
    }

    /// Write a redacted diagnostic bundle next to the app data and return its
    /// path. The bundle never contains a credential value.
    pub fn diagnostic_export(&mut self) -> Result<DiagnosticBundle, AppError> {
        let host = self.host_status();
        let dependencies = self.probe_dependencies()?;
        let doctor = match &self.settings.workspace_root {
            Some(workspace) => {
                let options = wind_runtime::diagnostics::DoctorOptions::new(workspace, APP_VERSION);
                wind_runtime::diagnostics::run_doctor(&options).to_json()
            }
            None => serde_json::json!({"status": "skip", "reason": "no workspace selected"}),
        };
        let mut redactions = 0u64;
        let host_log_tail =
            read_log_tail(&self.app_data_dir.join("logs").join("wind-host.err.log"))
                .into_iter()
                .map(|line| {
                    let (line, count) = redact(&line);
                    redactions += count;
                    line
                })
                .collect();
        let settings = serde_json::to_value(&self.settings).unwrap_or(serde_json::Value::Null);
        let bundle = DiagnosticBundle {
            app_version: APP_VERSION.to_string(),
            build_digest: self.build_digest.clone(),
            channel: self.channel.as_str().to_string(),
            generated_at: utc_timestamp(),
            workspace_root: self.settings.workspace_root.clone(),
            host,
            dependencies,
            doctor,
            settings,
            host_log_tail,
            redactions,
            note: "diagnostic export redacts key-like tokens and credential environment values"
                .to_string(),
        };
        let dir = self.app_data_dir.join("diagnostics");
        fs::create_dir_all(&dir)?;
        let path = dir.join(format!(
            "diagnostics-{}.json",
            utc_timestamp().replace(':', "-")
        ));
        let encoded = serde_json::to_string_pretty(&bundle)
            .map_err(|error| AppError::State(error.to_string()))?;
        fs::write(&path, encoded)?;
        Ok(bundle)
    }
}
