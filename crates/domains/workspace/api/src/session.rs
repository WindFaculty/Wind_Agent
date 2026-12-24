use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_types::SafeU64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LineRange {
    pub start_line: SafeU64,
    pub end_line: SafeU64,
}
