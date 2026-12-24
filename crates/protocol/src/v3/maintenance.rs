//! PH21 (TASK-ORCH-021): read-only Look around reports and nightly memory upkeep.
//!
//! All DTOs are additive protocol v3 types: strict (`deny_unknown_fields`),
//! optional fields follow the `company.rs` pattern, timestamps are `SafeU64` ms.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::v3::common::*;
use crate::v3::memory::MemoryScope;
pub use windagent_memory_api::{
    LookAroundRefKind, LookAroundReport, LookAroundStatus, LookAroundSuggestion, MemoryDiffItem,
    MemoryUpkeepDiffKind, MemoryUpkeepReport, MemoryUpkeepStatus,
};

pub const LOOK_AROUND_LIST: &str = "look_around/list";
pub const LOOK_AROUND_RUN_NOW: &str = "look_around/run_now";
pub const LOOK_AROUND_DISMISS: &str = "look_around/dismiss";
pub const MEMORY_UPKEEP_RUN: &str = "memory/upkeep/run";
pub const MEMORY_UPKEEP_LIST: &str = "memory/upkeep/list";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LookAroundListParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LookAroundListResult {
    pub reports: Vec<LookAroundReport>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LookAroundRunNowParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LookAroundRunNowResult {
    pub report: LookAroundReport,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LookAroundDismissParams {
    pub report_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LookAroundDismissResult {
    pub report_id: String,
    pub dismissed_ms: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MemoryUpkeepRunParams {
    pub scope: MemoryScope,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub workspace_id: Option<WorkspaceId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MemoryUpkeepRunResult {
    pub report: MemoryUpkeepReport,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MemoryUpkeepListParams {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub scope: Option<MemoryScope>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub workspace_id: Option<WorkspaceId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub limit: Option<SafeU64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MemoryUpkeepListResult {
    pub reports: Vec<MemoryUpkeepReport>,
}
