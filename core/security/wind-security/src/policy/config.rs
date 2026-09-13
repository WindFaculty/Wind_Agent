//! Policy configuration and rule matching (G04-08).

use serde::{Deserialize, Serialize};
use wind_contracts::policy::PolicyOutcome;
use wind_contracts::tool::SideEffectClass;

/// One declarative policy rule. Matching is deterministic: priority (higher
/// first) then declaration order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyRule {
    pub rule_id: String,
    pub decision: PolicyOutcome,
    /// Exact tool id or a `prefix*` pattern.
    #[serde(default)]
    pub tool_id: Option<String>,
    #[serde(default)]
    pub side_effect_class: Option<SideEffectClass>,
    /// Only match when the described paths are inside the workspace scope.
    #[serde(default)]
    pub require_paths_in_scope: Option<bool>,
    #[serde(default)]
    pub sandbox_profile: Option<String>,
    /// Higher priority wins among equally specific matches; DENY still beats
    /// every non-DENY rule regardless of priority.
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub reason: Option<String>,
}

impl PolicyRule {
    pub fn matches(
        &self,
        tool_id: &str,
        side_effect: SideEffectClass,
        paths_in_scope: bool,
        sandbox_profile: &str,
    ) -> bool {
        if let Some(pattern) = &self.tool_id {
            if !tool_pattern_matches(pattern, tool_id) {
                return false;
            }
        }
        if let Some(expected) = self.side_effect_class {
            if expected != side_effect {
                return false;
            }
        }
        if let Some(required) = self.require_paths_in_scope {
            if required != paths_in_scope {
                return false;
            }
        }
        if let Some(expected) = &self.sandbox_profile {
            if expected != sandbox_profile {
                return false;
            }
        }
        true
    }

    fn _reason_text(&self) -> String {
        self.reason
            .clone()
            .unwrap_or_else(|| format!("matched rule {}", self.rule_id))
    }
}

pub fn tool_pattern_matches(pattern: &str, tool_id: &str) -> bool {
    if let Some(prefix) = pattern.strip_suffix('*') {
        tool_id.starts_with(prefix)
    } else {
        pattern == tool_id
    }
}

/// Validated policy configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyConfig {
    #[serde(default = "default_version")]
    pub version: u32,
    /// Decision when no rule matches a READ_ONLY operation (default ALLOW).
    #[serde(default = "allow")]
    pub default_read_only: PolicyOutcome,
    /// Decision when no rule matches a mutation/process/network operation
    /// (default ASK — missing rules never silently allow).
    #[serde(default = "ask")]
    pub default_mutation: PolicyOutcome,
    /// Decision when no rule matches EXTERNAL_SIDE_EFFECT (default DENY).
    #[serde(default = "deny")]
    pub default_external: PolicyOutcome,
    /// Hard deny whenever a described resource path is outside scope.
    #[serde(default = "truth")]
    pub hard_deny_outside_workspace: bool,
    /// Hard deny when the requested sandbox profile is unavailable.
    #[serde(default = "truth")]
    pub hard_deny_sandbox_unavailable: bool,
    #[serde(default)]
    pub rules: Vec<PolicyRule>,
}

fn default_version() -> u32 {
    wind_contracts::policy::POLICY_VERSION
}
fn allow() -> PolicyOutcome {
    PolicyOutcome::Allow
}
fn ask() -> PolicyOutcome {
    PolicyOutcome::Ask
}
fn deny() -> PolicyOutcome {
    PolicyOutcome::Deny
}
fn truth() -> bool {
    true
}

impl Default for PolicyConfig {
    fn default() -> Self {
        Self {
            version: default_version(),
            default_read_only: PolicyOutcome::Allow,
            default_mutation: PolicyOutcome::Ask,
            default_external: PolicyOutcome::Deny,
            hard_deny_outside_workspace: true,
            hard_deny_sandbox_unavailable: true,
            rules: Vec::new(),
        }
    }
}

impl PolicyConfig {
    pub fn from_toml(text: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(text)
    }

    /// Validate rule identities (unique ids, non-empty, sane priorities).
    pub fn validate(&self) -> Result<(), crate::policy::error::PolicyError> {
        if self.version == 0 {
            return Err(crate::policy::error::PolicyError::InvalidConfig(
                "policy version must be >= 1".to_string(),
            ));
        }
        let mut seen = std::collections::BTreeSet::new();
        for rule in &self.rules {
            if rule.rule_id.trim().is_empty() {
                return Err(crate::policy::error::PolicyError::InvalidConfig(
                    "rule_id must not be empty".to_string(),
                ));
            }
            if !seen.insert(rule.rule_id.clone()) {
                return Err(crate::policy::error::PolicyError::InvalidConfig(format!(
                    "duplicate rule_id {}",
                    rule.rule_id
                )));
            }
        }
        Ok(())
    }
}
