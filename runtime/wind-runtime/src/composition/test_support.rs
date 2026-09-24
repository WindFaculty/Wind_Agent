//! Shared fixtures for runtime unit tests (P02).

use crate::composition::{RuntimeOptions, WindRuntime};
use crate::{
    AgentSettings, CostRoutingSettings, GatewaySettings, LoggingMode, ProviderConfig,
    ProviderInstanceSettings,
};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

/// A real runtime over a tempdir with the deterministic scripted provider.
pub(crate) fn scripted_runtime(root: &Path) -> Arc<WindRuntime> {
    let model = "scripted/main";
    let config = ProviderConfig {
        config_version: 1,
        default_instance: Some("scripted-main".to_string()),
        instances: vec![ProviderInstanceSettings {
            id: "scripted-main".to_string(),
            provider: "scripted".to_string(),
            protocol: "scripted".to_string(),
            endpoint: None,
            credential_ref: None,
            model: model.to_string(),
            scenario: Some("g04-fix-bug".to_string()),
            fallback_models: Vec::new(),
            connect_timeout_ms: None,
            first_token_timeout_ms: None,
            idle_timeout_ms: None,
            overall_timeout_ms: None,
            max_output_tokens: None,
        }],
        gateway: GatewaySettings::default(),
        agent: AgentSettings {
            model: Some(model.to_string()),
            ..AgentSettings::default()
        },
        cost: CostRoutingSettings::default(),
        loaded_files: Vec::new(),
    };
    let mut options = RuntimeOptions::new(root);
    options.logging_mode = LoggingMode::External;
    options.env = Some(BTreeMap::new());
    options.provider_config = Some(config);
    Arc::new(WindRuntime::open(options).expect("runtime opens"))
}
