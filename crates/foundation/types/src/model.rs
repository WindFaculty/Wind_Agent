use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{ModelId, ProviderId};

/// Model chosen for a call. `auto`/`auto` lets the host pick per turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelRef {
    pub provider_id: ProviderId,
    pub model_id: ModelId,
}

impl ModelRef {
    const AUTO: &str = "auto";

    /// Asks the host to pick a model for each turn.
    #[must_use]
    pub fn auto() -> Self {
        Self {
            provider_id: ProviderId::from(Self::AUTO),
            model_id: ModelId::from(Self::AUTO),
        }
    }

    #[must_use]
    pub fn is_auto(&self) -> bool {
        self.provider_id.as_str() == Self::AUTO && self.model_id.as_str() == Self::AUTO
    }
}
