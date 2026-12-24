//! Settings group: host-owned application configuration.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use windagent_agent_api::{ContextProfile, ContextSettings};
pub use windagent_assistant_api::VoiceSettings;
pub use windagent_code_api::{CodeGraphSettings, LspInstalledEntry, LspSettings};
pub use windagent_company_api::CompanySettings;
pub use windagent_desktop_api::BrowserSettings;
pub use windagent_extension_api::{
    AcpAgentConfig, AcpAgentSource, AcpDeclarationPin, AcpEnvVar, AcpInstallMethod, ApprovedHook,
    ExternalAgentSetting, HooksSettings, SkillStateEntry, SkillsSettings,
};
pub use windagent_gateway_api::SearchBackend;
pub use windagent_gateway_api::WebSearchSettings;
pub use windagent_gateway_api::{
    AutoModelSettings, BreakerSettings, Budget, DecisionBackend, DecisionBackendRef,
    GatewayPolicySettings, ModelRateLimitConfig, ModelTiers, RoutingSettings,
};
pub use windagent_gateway_api::{SafetyBackend, SafetyJudgeMode, SafetyJudgeSettings};
pub use windagent_memory_api::{LookAroundSettings, MemorySettings, MemoryUpkeepSettings};
pub use windagent_policy_api::{SandboxMode, SandboxSettings};
pub use windagent_schedule_api::TriggerSettings;
pub use windagent_scm_api::GitAiSettings;
pub use windagent_session_api::CheckpointSettings;
pub use windagent_setting_api::{
    BACKGROUND_HEARTBEAT_SECONDS, BACKGROUND_LEASE_SECONDS, BackgroundSettings, HostPermissionMode,
    HostSettings, OrchestrationSettings, TraySettings,
};

pub const SETTINGS_GET: &str = "settings/get";
pub const SETTINGS_UPDATE: &str = "settings/update";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SettingsGetParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SettingsGetResult {
    pub settings: HostSettings,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SettingsUpdateParams {
    pub settings: HostSettings,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SettingsUpdateResult {
    pub settings: HostSettings,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::v3::*;

    const MINIMAL_HOST_SETTINGS: &str = r#"{
        "max_steps": 200,
        "command_timeout_s": 120,
        "external_agents": [],
        "acp_agents": []
    }"#;

    #[test]
    fn host_auto_defaults_and_partial_safety_settings() {
        let mut raw: serde_json::Value = serde_json::from_str(MINIMAL_HOST_SETTINGS).unwrap();
        let settings: HostSettings = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(settings.default_execution, None);
        assert_eq!(
            settings.effective_default_execution(),
            super::super::vm::SessionExecution::Vm
        );
        assert_eq!(
            settings.host_permission_mode.unwrap_or_default(),
            HostPermissionMode::Auto
        );
        assert!(settings.safety_judge.is_none());
        raw["default_execution"] = json!("host");
        raw["safety_judge"] = json!({});
        let settings: HostSettings = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(
            settings.default_execution,
            Some(super::super::vm::SessionExecution::Host)
        );
        assert_eq!(
            settings.effective_default_execution(),
            super::super::vm::SessionExecution::Host
        );
        let judge = settings.safety_judge.unwrap();
        assert!(judge.enabled);
        assert_eq!(judge.backend, SafetyBackend::Local);
        assert_eq!(judge.mode, SafetyJudgeMode::Decision);
        assert_eq!(judge.model, "nimble:9b-q4_K_M");
        assert_eq!(judge.block_threshold, "0.05");
        assert_eq!(judge.deadline_ms.get(), 1500);
        assert_eq!(judge.load_timeout_ms.get(), 20000);
        assert_eq!(judge.max_consecutive_blocks.get(), 3);
        assert_eq!(judge.api_model, None);
        assert_eq!(judge.api_deadline_ms.get(), 8000);
        raw["host_permission_mode"] = json!("ask");
        raw["safety_judge"] = json!({"enabled":false,"mode":"chat","backend":"local_then_api"});
        let settings: HostSettings = serde_json::from_value(raw).unwrap();
        assert_eq!(settings.host_permission_mode, Some(HostPermissionMode::Ask));
        assert_eq!(
            settings.safety_judge,
            Some(SafetyJudgeSettings {
                enabled: false,
                mode: SafetyJudgeMode::Chat,
                backend: SafetyBackend::LocalThenApi,
                ..judge
            })
        );
    }

    #[test]
    fn old_settings_without_company_field_still_load_disabled() {
        let settings: HostSettings =
            serde_json::from_str(MINIMAL_HOST_SETTINGS).expect("old settings load");
        assert_eq!(settings.company, None);
        // Serializing again omits the absent optional group.
        let encoded = serde_json::to_value(&settings).expect("serializes");
        assert!(encoded.get("company").is_none(), "{encoded}");
    }

    #[test]
    fn company_settings_defaults_disabled_but_require_budget() {
        let company: CompanySettings = serde_json::from_value(json!({})).expect("empty loads");
        assert!(!company.enabled);
        assert!(company.require_background_budget);
        assert!(!company.allow_same_model_review);
        assert_eq!(company, CompanySettings::default());

        let enabled: CompanySettings =
            serde_json::from_value(json!({ "enabled": true })).expect("loads");
        assert!(enabled.enabled);
        assert!(enabled.require_background_budget);

        let round_tripped: CompanySettings =
            serde_json::from_value(serde_json::to_value(&enabled).expect("serializes"))
                .expect("round-trips");
        assert_eq!(round_tripped, enabled);
    }

    #[test]
    fn host_settings_with_company_round_trips() {
        let mut value: serde_json::Value =
            serde_json::from_str(MINIMAL_HOST_SETTINGS).expect("loads");
        value
            .as_object_mut()
            .expect("object")
            .insert("company".to_string(), json!({ "enabled": true }));
        let settings: HostSettings = serde_json::from_value(value).expect("loads with company");
        assert_eq!(
            settings.company,
            Some(CompanySettings {
                enabled: true,
                ..CompanySettings::default()
            })
        );
    }

    #[test]
    fn orchestration_settings_default_to_three_and_round_trip() {
        let defaults: HostSettings =
            serde_json::from_str(MINIMAL_HOST_SETTINGS).expect("old settings load");
        assert_eq!(defaults.orchestration, None);
        assert!(defaults.effective_orchestration_enabled());
        assert!(!defaults.effective_triggers_enabled());
        assert!(!defaults.effective_worker_desktop_enabled());
        assert_eq!(defaults.effective_circuit_breaker_failures(), 3);
        assert_eq!(defaults.effective_orchestration_max_depth(), 2);
        assert!(defaults.effective_coordinator_can_approve());

        let orchestration: OrchestrationSettings =
            serde_json::from_value(json!({})).expect("empty orchestration settings");
        assert_eq!(orchestration, OrchestrationSettings::default());
        assert!(orchestration.enabled);
        assert_eq!(orchestration.circuit_breaker_failures, 3);
        assert_eq!(orchestration.max_depth, 2);
        assert_eq!(orchestration.max_parallel_workers.get(), 6);
        assert_eq!(orchestration.min_free_disk_gb.get(), 40);
        assert!(orchestration.coordinator_can_approve);
        assert!(orchestration.external_workers_enabled);
        assert!(defaults.effective_orchestration_external_workers_enabled());

        let custom: OrchestrationSettings =
            serde_json::from_value(json!({ "circuit_breaker_failures": 2, "max_depth": 1 }))
                .expect("custom threshold");
        assert_eq!(custom.circuit_breaker_failures, 2);
        assert_eq!(custom.max_depth, 1);
        assert_eq!(custom.max_parallel_workers.get(), 6);
        assert_eq!(custom.min_free_disk_gb.get(), 40);
        assert!(custom.external_workers_enabled);

        let mut value: serde_json::Value =
            serde_json::from_str(MINIMAL_HOST_SETTINGS).expect("loads");
        value.as_object_mut().expect("object").insert(
            "orchestration".to_string(),
            json!({
                "enabled": true,
                "circuit_breaker_failures": 5,
                "max_depth": 3,
                "max_parallel_workers": 4,
                "min_free_disk_gb": 10
            }),
        );
        let settings: HostSettings =
            serde_json::from_value(value).expect("loads with orchestration");
        assert!(settings.effective_orchestration_enabled());
        assert_eq!(settings.effective_circuit_breaker_failures(), 5);
        assert_eq!(settings.effective_orchestration_max_depth(), 3);
        assert_eq!(settings.effective_orchestration_max_parallel_workers(), 4);
        assert_eq!(settings.effective_orchestration_min_free_disk_gb(), 10);
        assert_eq!(
            settings.orchestration,
            Some(OrchestrationSettings {
                enabled: true,
                circuit_breaker_failures: 5,
                max_depth: 3,
                max_parallel_workers: SafeU64::new(4),
                min_free_disk_gb: SafeU64::new(10),
                coordinator_can_approve: true,
                triggers: TriggerSettings::default(),
                external_workers_enabled: true,
                worker_desktop: false,
            })
        );

        let toggled: OrchestrationSettings =
            serde_json::from_value(json!({ "enabled": true, "coordinator_can_approve": false }))
                .expect("toggle off");
        assert!(!toggled.coordinator_can_approve);
        let encoded = serde_json::to_value(&toggled).expect("encode");
        assert_eq!(encoded["coordinator_can_approve"], false);
        let mut with_off: serde_json::Value =
            serde_json::from_str(MINIMAL_HOST_SETTINGS).expect("loads");
        with_off.as_object_mut().expect("object").insert(
            "orchestration".to_string(),
            json!({ "enabled": true, "coordinator_can_approve": false }),
        );
        let parsed: HostSettings = serde_json::from_value(with_off).expect("loads");
        assert!(!parsed.effective_coordinator_can_approve());

        assert!(serde_json::from_value::<OrchestrationSettings>(json!({ "bogus": 1 })).is_err());
    }

    #[test]
    fn git_ai_settings_default_and_round_trip() {
        let defaults: HostSettings =
            serde_json::from_str(MINIMAL_HOST_SETTINGS).expect("old settings load");
        assert_eq!(defaults.git_ai, None);
        let effective = defaults.effective_git_ai_settings();
        assert!(effective.enabled);
        assert_eq!(effective.model_ref, None);
        assert_eq!(effective.commit_message_template, "{basePrompt}");
        assert_eq!(effective.pull_request_template, "{basePrompt}");
        assert_eq!(effective, GitAiSettings::default());

        let settings: HostSettings = serde_json::from_value(json!({
            "max_steps": 200,
            "command_timeout_s": 120,
            "external_agents": [],
            "acp_agents": [],
            "git_ai": {
                "enabled": true,
                "commit_message_template": "{branch}: {stagedFiles}",
                "pull_request_template": "PR {branch} <- {baseBranch}"
            }
        }))
        .expect("git_ai settings load");
        let git_ai = settings.effective_git_ai_settings();
        assert!(git_ai.enabled);
        assert_eq!(git_ai.commit_message_template, "{branch}: {stagedFiles}");
        assert_eq!(git_ai.pull_request_template, "PR {branch} <- {baseBranch}");
        let encoded = serde_json::to_value(&settings).expect("encode");
        let decoded: HostSettings = serde_json::from_value(encoded).expect("decode");
        assert_eq!(decoded.git_ai, settings.git_ai);
        assert!(serde_json::from_value::<GitAiSettings>(json!({ "bogus": 1 })).is_err());
    }
}
