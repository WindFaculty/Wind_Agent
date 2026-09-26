//! Deterministic policy evaluation (G04-08).
//!
//! Precedence (locked by contract tests):
//! ```text
//! hard constraint (outside workspace / sandbox unavailable)
//!     > explicit DENY
//!     > highest-priority matching rule (specific > broad)
//!     > default by side-effect class
//! ```
//! A DENY decision always ends the pipeline; the engine has no edge to an
//! executor.

use crate::policy::config::{PolicyConfig, PolicyRule};
use crate::policy::contract::{MatchedRule, PolicyDecision, PolicyInput, PolicyOutcome};
use crate::policy::error::PolicyError;
use wind_kernel::Timestamp;
use wind_tooling::domain::SideEffectClass;

/// Compiled, immutable policy engine.
#[derive(Debug, Clone)]
pub struct PolicyEngine {
    config: PolicyConfig,
    /// Rules in evaluation order (priority desc, declaration order).
    ordered: Vec<PolicyRule>,
}

impl PolicyEngine {
    pub fn new(config: PolicyConfig) -> Result<Self, PolicyError> {
        config.validate()?;
        let mut indexed: Vec<(usize, PolicyRule)> =
            config.rules.iter().cloned().enumerate().collect();
        indexed.sort_by(|(left_index, left), (right_index, right)| {
            right
                .priority
                .cmp(&left.priority)
                .then(left_index.cmp(right_index))
        });
        let ordered = indexed.into_iter().map(|(_, rule)| rule).collect();
        Ok(Self { config, ordered })
    }

    pub fn from_toml(text: &str) -> Result<Self, PolicyError> {
        let config = PolicyConfig::from_toml(text)
            .map_err(|error| PolicyError::InvalidConfig(error.to_string()))?;
        Self::new(config)
    }

    pub fn config(&self) -> &PolicyConfig {
        &self.config
    }

    pub fn version(&self) -> u32 {
        self.config.version
    }

    /// Evaluate one operation description. `now` is injected so decisions are
    /// reproducible in tests.
    pub fn evaluate(&self, input: &PolicyInput, now: Timestamp) -> PolicyDecision {
        let mut matched = Vec::new();

        // 1. Hard constraints. These can never be overridden by a rule.
        if self.config.hard_deny_outside_workspace && !input.paths_in_scope {
            return self.decision(
                PolicyOutcome::Deny,
                "hard.deny.outside_workspace",
                format!(
                    "operation describes resources outside the workspace scope ({}); \
                     narrow the operation to the workspace, or set \
                     hard_deny_outside_workspace = false in config/policy.toml",
                    input.resource_paths.join(", ")
                ),
                input,
                now,
                matched,
            );
        }
        if self.config.hard_deny_sandbox_unavailable
            && !input.sandbox_available
            && input.side_effect_class != SideEffectClass::ReadOnly
        {
            return self.decision(
                PolicyOutcome::Deny,
                "hard.deny.sandbox_unavailable",
                format!(
                    "sandbox profile {} is unavailable for this operation; pick an available \
                     profile (config/sandbox.toml), run the operation as READ_ONLY, or set \
                     hard_deny_sandbox_unavailable = false in config/policy.toml",
                    input.sandbox_profile
                ),
                input,
                now,
                matched,
            );
        }

        // 2. Collect matching rules in precedence order.
        let matching: Vec<&PolicyRule> = self
            .ordered
            .iter()
            .filter(|rule| {
                rule.matches(
                    &input.tool_id,
                    input.side_effect_class,
                    input.paths_in_scope,
                    &input.sandbox_profile,
                )
            })
            .collect();
        for rule in &matching {
            matched.push(MatchedRule {
                rule_id: rule.rule_id.clone(),
                decision: rule.decision,
                reason: rule.reason.clone().unwrap_or_default(),
            });
        }

        // 3. Explicit DENY wins over every non-DENY rule.
        if let Some(deny) = matching
            .iter()
            .find(|rule| rule.decision == PolicyOutcome::Deny)
        {
            return self.decision(
                PolicyOutcome::Deny,
                &deny.rule_id,
                deny.reason
                    .clone()
                    .unwrap_or_else(|| format!("matched rule {}", deny.rule_id)),
                input,
                now,
                matched,
            );
        }

        // 4. Highest-priority matching rule (specific before broad).
        if let Some(rule) = matching.first() {
            return self.decision(
                rule.decision,
                &rule.rule_id,
                rule.reason
                    .clone()
                    .unwrap_or_else(|| format!("matched rule {}", rule.rule_id)),
                input,
                now,
                matched,
            );
        }

        // 5. Default by side-effect class. Missing rules never silently allow
        // mutations or external effects.
        let (outcome, reason) = match input.side_effect_class {
            SideEffectClass::ReadOnly => (
                self.config.default_read_only,
                "default policy for read-only operations".to_string(),
            ),
            SideEffectClass::ExternalSideEffect => (
                self.config.default_external,
                "default policy for external side effects".to_string(),
            ),
            _ => (
                self.config.default_mutation,
                "default policy for mutating operations".to_string(),
            ),
        };
        self.decision(outcome, "default", reason, input, now, matched)
    }

    #[allow(clippy::too_many_arguments)]
    fn decision(
        &self,
        outcome: PolicyOutcome,
        rule_id: &str,
        reason: String,
        input: &PolicyInput,
        now: Timestamp,
        matched: Vec<MatchedRule>,
    ) -> PolicyDecision {
        let mut ids: Vec<String> = matched.iter().map(|rule| rule.rule_id.clone()).collect();
        if !ids.iter().any(|id| id == rule_id) {
            ids.insert(0, rule_id.to_string());
        }
        PolicyDecision {
            outcome,
            matched_rules: ids,
            reason,
            arguments_hash: input.arguments_hash.clone(),
            policy_version: self.config.version,
            risky: input.side_effect_class != SideEffectClass::ReadOnly,
            matched,
            decided_at: now,
        }
    }
}
