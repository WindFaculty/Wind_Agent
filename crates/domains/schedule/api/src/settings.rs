use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_types::SafeU64;

const fn default_zero_u64() -> SafeU64 {
    SafeU64::new(0)
}

fn default_webhook_bind() -> String {
    "127.0.0.1".to_string()
}

const fn default_webhook_rate_limit() -> SafeU64 {
    SafeU64::new(60)
}

const fn default_trigger_poll_interval_secs() -> SafeU64 {
    SafeU64::new(60)
}

/// Global trigger controls (PH20 · TASK-ORCH-020). Trigger definitions live
/// in the scheduler SQLite store; this settings block only holds the kill
/// switch and global limits. Default off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TriggerSettings {
    /// Kill switch for all triggers; scheduler cron/background runs are
    /// unaffected.
    #[serde(default)]
    pub enabled: bool,
    /// Loopback bind address for the local webhook listener: `127.0.0.1` or
    /// `::1` only.
    #[serde(default = "default_webhook_bind")]
    pub webhook_bind: String,
    /// Webhook listener port; 0 disables the listener.
    #[serde(default = "default_zero_u64")]
    pub webhook_port: SafeU64,
    /// Accepted webhook deliveries per trigger per minute.
    #[serde(default = "default_webhook_rate_limit")]
    pub webhook_rate_limit_per_min: SafeU64,
    /// Default GitHub poll interval when a trigger leaves its own interval 0.
    #[serde(default = "default_trigger_poll_interval_secs")]
    pub default_poll_interval_secs: SafeU64,
}

impl Default for TriggerSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            webhook_bind: default_webhook_bind(),
            webhook_port: SafeU64::new(0),
            webhook_rate_limit_per_min: default_webhook_rate_limit(),
            default_poll_interval_secs: default_trigger_poll_interval_secs(),
        }
    }
}
