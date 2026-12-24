use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_gateway_api::DecisionBackendRef;
use windagent_types::{SafeU64, optional};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserSettings {
    pub enabled: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub driver_decision: Option<DecisionBackendRef>,
    pub max_steps: SafeU64,
}
