use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_types::{ModelRef, SafeU64, WorkspaceId, optional};

const fn default_true() -> bool {
    true
}

const fn default_memory_idle_after_s() -> SafeU64 {
    SafeU64::new(60)
}

fn default_memory_upkeep_schedule() -> String {
    "0 3 * * *".to_string()
}

fn default_memory_upkeep_max_loss_percent() -> SafeU64 {
    SafeU64::new(25)
}

fn default_look_around_schedule() -> String {
    "0 8-20/4 * * 1-5".to_string()
}

fn default_look_around_max_items() -> SafeU64 {
    SafeU64::new(10)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MemorySettings {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub model: Option<ModelRef>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub fallback_model: Option<ModelRef>,
    #[serde(default = "default_memory_idle_after_s")]
    pub idle_after_s: SafeU64,
    /// PH21 nightly memory upkeep (opt-in, default off).
    #[serde(default)]
    pub upkeep: MemoryUpkeepSettings,
}

/// PH21 nightly memory upkeep settings. Disabled by default: it never spends
/// model calls or edits memory until the owner opts in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MemoryUpkeepSettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_memory_upkeep_schedule")]
    pub schedule: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub timezone: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub model: Option<ModelRef>,
    #[serde(default = "default_true")]
    pub only_when_changed: bool,
    #[serde(default = "default_memory_upkeep_max_loss_percent")]
    pub max_loss_percent: SafeU64,
}

impl Default for MemoryUpkeepSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            schedule: default_memory_upkeep_schedule(),
            timezone: None,
            model: None,
            only_when_changed: true,
            max_loss_percent: default_memory_upkeep_max_loss_percent(),
        }
    }
}

impl Default for MemorySettings {
    fn default() -> Self {
        Self {
            enabled: true,
            model: None,
            fallback_model: None,
            idle_after_s: default_memory_idle_after_s(),
            upkeep: MemoryUpkeepSettings::default(),
        }
    }
}

/// PH21 read-only Look around settings (host-global job).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LookAroundSettings {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_look_around_schedule")]
    pub schedule: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub timezone: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub model: Option<ModelRef>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub workspace_id: Option<WorkspaceId>,
    #[serde(default = "default_look_around_max_items")]
    pub max_items: SafeU64,
}

impl Default for LookAroundSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            schedule: default_look_around_schedule(),
            timezone: None,
            model: None,
            workspace_id: None,
            max_items: default_look_around_max_items(),
        }
    }
}
