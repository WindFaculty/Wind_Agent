use super::*;

impl AppCore {
    // -- onboarding --------------------------------------------------------

    pub fn probe_dependencies(&self) -> Result<DependencyReport, AppError> {
        LocalDependencyProbe::new()
            .probe()
            .map_err(|error| AppError::State(error.to_string()))
    }

    /// Remove the provider credential from the OS credential store. The host
    /// confirms the resulting state, so the UI never assumes the delete landed.
    pub fn delete_credential(&mut self) -> Result<CredentialStatus, AppError> {
        self.ensure_host()?;
        let key = self.next_key("credential");
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| AppError::State("host client is not connected".to_string()))?;
        client.credential_delete(CREDENTIAL_PROVIDER, &key)?;
        Ok(self.credential_status())
    }

    /// What the host reports about the configured integrations. A host that
    /// cannot be reached, or that answers a shape this build cannot read, yields
    /// the explicit unavailable view — never a list of healthy look-alikes.
    pub fn integration_status(&mut self) -> IntegrationsView {
        if let Err(error) = self.ensure_host() {
            return integrations_unavailable(&format!("host is not reachable: {error}"));
        }
        let Some(client) = self.client.as_mut() else {
            return integrations_unavailable("host client is not connected");
        };
        match client.integration_status(None) {
            Ok(payload) => integrations_view(&payload),
            Err(error) => integrations_unavailable(&format!("integration status failed: {error}")),
        }
    }

    /// The host's approval queue. A host that cannot be reached, or that answers
    /// a shape this build cannot read, yields the explicit unavailable view —
    /// never an empty queue, which the UI would render as "nothing to approve".
    pub fn grants(&mut self) -> GrantsView {
        if let Err(error) = self.ensure_host() {
            return grants_unavailable(&format!("host is not reachable: {error}"));
        }
        let Some(client) = self.client.as_mut() else {
            return grants_unavailable("host client is not connected");
        };
        match client.grants() {
            Ok(payload) => grants_view(&payload),
            Err(error) => grants_unavailable(&format!("grants failed: {error}")),
        }
    }

    /// Approve or deny one pending approval. This is the resolve path the
    /// approval queue was missing: without it an effectful tool call leaves the
    /// turn in `WAITING_APPROVAL` until the approval expires. The host owns the
    /// decision -- expiry, one-shot consumption and principal checks all live
    /// behind it -- so this only carries the verdict and the reason.
    pub fn decide_grant(
        &mut self,
        approval_id: &str,
        approved: bool,
        reason: Option<&str>,
    ) -> Result<(), AppError> {
        if approval_id.trim().is_empty() {
            return Err(AppError::State(
                "an approval id must not be blank".to_string(),
            ));
        }
        self.ensure_host()?;
        let key = self.next_key("decide-grant");
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| AppError::State("host client is not connected".to_string()))?;
        client.grants_decide(approval_id.trim(), approved, reason, &key)?;
        Ok(())
    }

    pub fn credential_status(&mut self) -> CredentialStatus {
        let provider = CREDENTIAL_PROVIDER.to_string();
        let Some(client) = self.client.as_mut() else {
            return CredentialStatus {
                provider,
                present: false,
                backend: "unavailable".to_string(),
                note: "start the host to read the credential status".to_string(),
            };
        };
        match client.credential_status(CREDENTIAL_PROVIDER) {
            Ok(value) => CredentialStatus {
                provider,
                present: value
                    .get("present")
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false),
                backend: value
                    .get("backend")
                    .and_then(|value| value.as_str())
                    .unwrap_or("unknown")
                    .to_string(),
                note: "credential status reported by the host (value never returned)".to_string(),
            },
            Err(error) => CredentialStatus {
                provider,
                present: false,
                backend: "unavailable".to_string(),
                note: format!("credential status failed: {error}"),
            },
        }
    }

    /// Store the provider credential in the OS credential store through the
    /// host. The value is write-only and never returned or logged.
    pub fn configure_credential(&mut self, secret: &str) -> Result<CredentialStatus, AppError> {
        if secret.trim().is_empty() {
            return Err(AppError::State(
                "a credential must not be blank".to_string(),
            ));
        }
        self.ensure_host()?;
        let key = self.next_key("credential");
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| AppError::State("host client is not connected".to_string()))?;
        client.credential_put(CREDENTIAL_PROVIDER, secret, &key)?;
        Ok(self.credential_status())
    }

    /// Write the workspace provider profile (`config/providers.toml`) for the
    /// selected live model. The file holds a `secret://<provider>` reference,
    /// never a key. Existing files are only replaced when `force` is set.
    ///
    /// Two shapes, chosen by whether the Router tab has saved anything:
    ///
    /// - **No router config**: the single `openrouter` instance below. Byte for
    ///   byte what this function always wrote, so an onboarding-only workspace
    ///   produces the same profile it did before the Router tab existed.
    /// - **Router config present**: one `[[instance]]` per saved provider, the
    ///   selected one first and the rest as `fallback_models` on it in priority
    ///   order. `providers.toml` has no priority key, so ordering is the only
    ///   way to express it (`routing/candidate.rs:88` walks the fallback list).
    pub fn write_provider_profile(&mut self, force: bool) -> Result<PathBuf, AppError> {
        let workspace = self.workspace_root()?;
        let config_dir = Path::new(&workspace).join("config");
        fs::create_dir_all(&config_dir)?;
        let path = config_dir.join("providers.toml");
        if path.exists() && !force {
            return Ok(path);
        }
        let model = self.settings.model.clone();
        let text = if self.router_config().providers.is_empty() {
            super::router::onboarding_profile(&model)
        } else {
            self.router_profile(&model)
        };
        fs::write(&path, text)?;
        Ok(path)
    }

    pub fn onboarding(&mut self) -> Result<OnboardingSnapshot, AppError> {
        let dependencies = self.probe_dependencies()?;
        let workspace_root = self.settings.workspace_root.clone();
        let workspace_valid = workspace_root
            .as_deref()
            .is_some_and(|root| Path::new(root).is_dir());
        let host = self.host_status();
        let credential = self.credential_status();
        let missing_required: Vec<String> = dependencies
            .missing_required()
            .iter()
            .map(|status| status.name.clone())
            .collect();
        let ready =
            workspace_valid && host.reachable && credential.present && missing_required.is_empty();
        let state = if !workspace_valid {
            "EMPTY"
        } else if !host.reachable {
            "OFFLINE"
        } else if !missing_required.is_empty() {
            "ERROR"
        } else if !credential.present {
            "EMPTY"
        } else {
            "READY"
        };
        let note = match state {
            "EMPTY" if !workspace_valid => "select a workspace to continue".to_string(),
            "EMPTY" => "store a provider credential to finish onboarding".to_string(),
            "OFFLINE" => "host is not reachable on this channel".to_string(),
            "ERROR" => format!("required tools missing: {}", missing_required.join(", ")),
            _ => "onboarding complete".to_string(),
        };
        Ok(OnboardingSnapshot {
            ready,
            state: state.to_string(),
            workspace_root,
            workspace_valid,
            budget_usd: self.settings.budget_usd,
            model: self.settings.model.clone(),
            recording_profile: self.settings.recording_profile.clone(),
            dependencies,
            credential,
            host,
            note,
        })
    }
}

/// Project the host's `integration_status` payload (`{ "capabilities": [...] }`)
/// onto the typed view. Anything else is reported as unavailable: a capability
/// the app cannot read must not be rendered as if it were healthy.
pub(super) fn integrations_view(payload: &serde_json::Value) -> IntegrationsView {
    let Some(capabilities) = payload
        .get("capabilities")
        .and_then(serde_json::Value::as_array)
    else {
        return integrations_unavailable("host reported no integration capability list");
    };
    let mut integrations = Vec::with_capacity(capabilities.len());
    for capability in capabilities {
        let Some(status) = integration_status(capability) else {
            return integrations_unavailable(
                "host reported an integration capability this build cannot read",
            );
        };
        integrations.push(status);
    }
    IntegrationsView::from_statuses(integrations)
}

/// Project the host's `grants_get` payload (`{ "tool_policy": <string>,
/// "pending_approvals": [{ "approval_id", "operation_id", "state" }] }`) onto
/// the typed view. Anything else is reported as unavailable: a partial approval
/// queue must not be rendered as a short queue, and a failed parse must not be
/// rendered as an empty one — "nothing needs approval" is the one claim the
/// renderer cannot verify on its own.
pub(super) fn grants_view(payload: &serde_json::Value) -> GrantsView {
    let Some(tool_policy) = payload
        .get("tool_policy")
        .and_then(serde_json::Value::as_str)
    else {
        return grants_unavailable("host reported no tool policy");
    };
    let Some(rows) = payload
        .get("pending_approvals")
        .and_then(serde_json::Value::as_array)
    else {
        return grants_unavailable("host reported no pending approval list");
    };
    let mut pending = Vec::with_capacity(rows.len());
    for row in rows {
        let text = |key: &str| row.get(key).and_then(serde_json::Value::as_str);
        let (Some(approval_id), Some(operation_id), Some(state)) =
            (text("approval_id"), text("operation_id"), text("state"))
        else {
            return grants_unavailable("host reported a pending approval this build cannot read");
        };
        pending.push(PendingGrant {
            approval_id: approval_id.to_string(),
            operation_id: operation_id.to_string(),
            state: state.to_string(),
        });
    }
    GrantsView {
        available: true,
        note: "approval queue reported by the host".to_string(),
        tool_policy: tool_policy.to_string(),
        pending,
    }
}

fn grants_unavailable(note: &str) -> GrantsView {
    GrantsView {
        available: false,
        note: note.to_string(),
        tool_policy: String::new(),
        pending: Vec::new(),
    }
}

fn integrations_unavailable(note: &str) -> IntegrationsView {
    IntegrationsView {
        available: false,
        note: note.to_string(),
        integrations: Vec::new(),
    }
}

fn integration_status(value: &serde_json::Value) -> Option<IntegrationStatus> {
    let text = |key: &str| value.get(key).and_then(serde_json::Value::as_str);
    let health = match text("state")? {
        "READY" => IntegrationHealth::Healthy,
        "DEGRADED" => IntegrationHealth::Degraded,
        "DETECTED" => IntegrationHealth::Detected,
        "UNAVAILABLE" => IntegrationHealth::Unavailable,
        _ => return None,
    };
    let detail = text("detail").unwrap_or_default();
    Some(IntegrationStatus {
        integration_id: text("integration_id")?.to_string(),
        capability: text("capability")?.to_string(),
        // A handshake that reported no application version stays `unknown`
        // rather than borrowing the app's own version.
        version: text("application_version").unwrap_or("unknown").to_string(),
        health,
        supported_operations: value
            .get("tools")
            .and_then(serde_json::Value::as_array)
            .map(|tools| {
                tools
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default(),
        // The control API exposes no permission list, so none is claimed.
        permissions: Vec::new(),
        degraded_reason: (health != IntegrationHealth::Healthy && !detail.is_empty())
            .then_some(detail.to_string()),
    })
}
