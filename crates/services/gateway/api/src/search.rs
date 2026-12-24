//! Web search: where it looks and what it cites.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_types::{SafeU64, optional};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SearchBackend {
    GeminiGrounding,
    Exa,
    Browser,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WebSearchSettings {
    pub backends: Vec<SearchBackend>,
    pub max_results: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchCitation {
    pub n: SafeU64,
    pub title: String,
    pub url: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub date: Option<String>,
    pub backend: SearchBackend,
}
