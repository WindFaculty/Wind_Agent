//! Which installation the host runs as: development or production.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
/// Development and production keep separate data, keys and app identity.
pub enum Profile {
    Dev,
    Production,
}

impl Profile {
    pub fn app_identifier(self) -> &'static str {
        match self {
            Self::Dev => "io.windagent.v2.dev",
            Self::Production => "io.windagent.v2",
        }
    }

    pub fn credential_namespace(self) -> &'static str {
        match self {
            Self::Dev => "WindAgentV2.Dev",
            Self::Production => "WindAgentV2.Prod",
        }
    }
}
