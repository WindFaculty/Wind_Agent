use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_types::ProviderId;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CredentialStatus {
    pub provider_id: ProviderId,
    pub has_key: bool,
}
