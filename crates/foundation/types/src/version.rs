//! File version token used for optimistic concurrency.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::SafeU64;

/// Version token of a file, used for optimistic concurrency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VersionToken {
    pub sha256: String,
    pub size: SafeU64,
    pub mtime_ms: SafeU64,
}
