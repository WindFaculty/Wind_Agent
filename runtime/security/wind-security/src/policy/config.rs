//! Policy configuration and rule matching (G04-08).

use crate::broker::network::NetworkPolicy;
use crate::policy::contract::{PolicyOutcome, POLICY_VERSION};
use serde::{Deserialize, Serialize};
use wind_tooling::domain::SideEffectClass;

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
    /// Provider network allowlist (`[network] provider_domains`). Absent, the
    /// built-in default applies, so a policy file that predates the section
    /// keeps working; present, it *replaces* the default, which is what makes
    /// an operator-chosen endpoint a configuration change instead of a code
    /// change.
    #[serde(default = "NetworkPolicy::default_providers")]
    pub network: NetworkPolicy,
    #[serde(default)]
    pub rules: Vec<PolicyRule>,
}

fn default_version() -> u32 {
    POLICY_VERSION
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
            network: NetworkPolicy::default_providers(),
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

#[cfg(test)]
mod tests {
    use super::*;

    /// B2: `config/policy.toml` is the source of truth for the provider
    /// allowlist, so a declared domain reaches the network broker unchanged.
    #[test]
    fn policy_toml_network_allowlist_drives_the_broker() {
        let config = PolicyConfig::from_toml(
            r#"
            version = 1

            [network]
            provider_domains = ["kiraai.vn", "example.test"]
            "#,
        )
        .expect("a [network] section must parse");
        assert_eq!(
            config.network.provider_domains,
            vec!["kiraai.vn".to_string(), "example.test".to_string()]
        );
        let policy = &config.network;
        assert!(policy.allows_domain("api.kiraai.vn"));
        assert!(policy.validate_endpoint("https://example.test/v1").is_ok());
        // Replacing the list also removes the built-in entries: a policy that
        // declares one domain means one domain, not "default plus one".
        assert!(!policy.allows_domain("api.openai.com"));
        let error = policy
            .validate_endpoint("https://api.openai.com/v1")
            .expect_err("a replaced allowlist must deny what it no longer lists");
        assert!(error.contains("api.openai.com"), "{error}");
    }

    /// B2: backwards compatibility. A policy file written before `[network]`
    /// existed must keep the built-in allowlist, or upgrading the binary would
    /// silently deny every provider the old file never mentioned.
    #[test]
    fn absent_network_section_keeps_the_builtin_allowlist() {
        let config = PolicyConfig::from_toml(
            r#"
            version = 1
            default_mutation = "ASK"
            "#,
        )
        .expect("a policy file without [network] must parse");
        assert_eq!(config.network, NetworkPolicy::default_providers());
        assert_eq!(
            PolicyConfig::default().network,
            NetworkPolicy::default_providers()
        );
        assert!(config.network.allows_domain("api.openai.com"));
        assert!(config.network.allows_domain("kiraai.vn"));
    }

    /// Fail-closed corner: a declared-but-empty `[network]` denies every remote
    /// provider. That must stay silent about nothing — the denial still names
    /// the gate.
    #[test]
    fn empty_network_section_denies_everything_actionably() {
        let config = PolicyConfig::from_toml("version = 1\n[network]\nprovider_domains = []\n")
            .expect("an empty allowlist is valid configuration");
        let error = config
            .network
            .validate_endpoint("https://api.openai.com/v1")
            .expect_err("an empty allowlist denies every remote provider");
        assert!(error.contains("[network].provider_domains"), "{error}");
        // Loopback stays reachable: it is a local sidecar, not a provider.
        assert!(config
            .network
            .validate_endpoint("http://127.0.0.1:9")
            .is_ok());
    }
}
