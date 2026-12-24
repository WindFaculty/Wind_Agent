use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_types::optional;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentInfo {
    pub name: String,
    pub command: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub version: Option<String>,
    pub enabled: bool,
}
