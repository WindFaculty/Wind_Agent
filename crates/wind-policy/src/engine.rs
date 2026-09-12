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

use crate::config::{PolicyConfig, PolicyRule};
use crate::error::PolicyError;
use wind_contracts::policy::{MatchedRule, PolicyDecision, PolicyInput, PolicyOutcome};
use wind_contracts::tool::SideEffectClass;
use wind_domain::Timestamp;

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
                "operation describes resources outside the workspace scope".to_string(),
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
                    "sandbox profile {} is unavailable for this operation",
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wind_contracts::policy::PolicyInput;
    use wind_domain::{OperationId, PrincipalId, WorkspaceId};

    fn input(tool_id: &str, side_effect: SideEffectClass, in_scope: bool) -> PolicyInput {
        PolicyInput {
            principal_id: PrincipalId::new("prn_1").unwrap(),
            workspace_id: WorkspaceId::new("wsp_1").unwrap(),
            session_id: Some("ses_1".to_string()),
            turn_id: Some("trn_1".to_string()),
            tool_id: tool_id.to_string(),
            tool_version: 1,
            side_effect_class: side_effect,
            default_policy_class: wind_contracts::tool::PolicyClass::Allow,
            arguments_hash: "hash1".to_string(),
            resource_paths: vec!["src/main.rs".to_string()],
            paths_in_scope: in_scope,
            sandbox_profile: "workspace-write".to_string(),
            sandbox_available: true,
        }
    }

    fn engine(toml_text: &str) -> PolicyEngine {
        PolicyEngine::from_toml(toml_text).unwrap()
    }

    fn now() -> Timestamp {
        Timestamp::from_unix_seconds(1_800_000_000).unwrap()
    }

    #[test]
    fn read_only_default_allows_and_mutation_default_asks() {
        let engine = PolicyEngine::new(PolicyConfig::default()).unwrap();
        let read = engine.evaluate(&input("read_file", SideEffectClass::ReadOnly, true), now());
        assert_eq!(read.outcome, PolicyOutcome::Allow);
        let write = engine.evaluate(
            &input("write_file", SideEffectClass::WorkspaceMutation, true),
            now(),
        );
        assert_eq!(write.outcome, PolicyOutcome::Ask);
        let external = engine.evaluate(
            &input("post_webhook", SideEffectClass::ExternalSideEffect, true),
            now(),
        );
        assert_eq!(external.outcome, PolicyOutcome::Deny);
    }

    #[test]
    fn outside_workspace_is_hard_deny() {
        let engine = engine(
            r#"
            version = 1
            [[rules]]
            rule_id = "allow.everything"
            decision = "ALLOW"
            priority = 100
            "#,
        );
        let decision = engine.evaluate(
            &input("write_file", SideEffectClass::WorkspaceMutation, false),
            now(),
        );
        assert_eq!(decision.outcome, PolicyOutcome::Deny);
        assert!(decision
            .matched_rules
            .contains(&"hard.deny.outside_workspace".to_string()));
    }

    #[test]
    fn explicit_deny_beats_broad_allow() {
        let engine = engine(
            r#"
            version = 1
            [[rules]]
            rule_id = "allow.fs"
            decision = "ALLOW"
            tool_id = "fs.*"
            priority = 1
            [[rules]]
            rule_id = "deny.delete"
            decision = "DENY"
            tool_id = "fs.delete"
            priority = 50
            "#,
        );
        let decision = engine.evaluate(
            &input("fs.delete", SideEffectClass::WorkspaceMutation, true),
            now(),
        );
        assert_eq!(decision.outcome, PolicyOutcome::Deny);
        assert_eq!(decision.matched_rules[0], "deny.delete");
    }

    #[test]
    fn more_specific_ask_beats_broad_allow() {
        let engine = engine(
            r#"
            version = 1
            [[rules]]
            rule_id = "allow.read"
            decision = "ALLOW"
            tool_id = "read_*"
            priority = 10
            [[rules]]
            rule_id = "ask.process"
            decision = "ASK"
            side_effect_class = "PROCESS"
            priority = 5
            "#,
        );
        let decision = engine.evaluate(&input("exec", SideEffectClass::Process, true), now());
        assert_eq!(decision.outcome, PolicyOutcome::Ask);
        assert_eq!(decision.matched_rules[0], "ask.process");
    }

    #[test]
    fn sandbox_unavailable_fails_closed() {
        let engine = PolicyEngine::new(PolicyConfig::default()).unwrap();
        let mut request = input("write_file", SideEffectClass::WorkspaceMutation, true);
        request.sandbox_available = false;
        let decision = engine.evaluate(&request, now());
        assert_eq!(decision.outcome, PolicyOutcome::Deny);
        assert!(decision
            .matched_rules
            .contains(&"hard.deny.sandbox_unavailable".to_string()));
        // Read-only tools are not affected by the process sandbox constraint.
        let mut read = input("read_file", SideEffectClass::ReadOnly, true);
        read.sandbox_available = false;
        assert_eq!(engine.evaluate(&read, now()).outcome, PolicyOutcome::Allow);
    }

    #[test]
    fn decision_is_reproducible() {
        let engine = PolicyEngine::new(PolicyConfig::default()).unwrap();
        let request = input("write_file", SideEffectClass::WorkspaceMutation, true);
        let first = engine.evaluate(&request, now());
        let second = engine.evaluate(&request, now());
        assert_eq!(first, second);
        assert_eq!(first.arguments_hash, "hash1");
        assert_eq!(first.policy_version, 1);
        let _ = OperationId::new("op_x").unwrap();
        let encoded = serde_json::to_value(&first).unwrap();
        assert_eq!(encoded["outcome"], json!("ASK"));
    }

    #[test]
    fn toml_roundtrip_and_validation() {
        let engine = engine(
            r#"
            version = 1
            default_mutation = "DENY"
            [[rules]]
            rule_id = "allow.tests"
            decision = "ALLOW"
            tool_id = "read_file"
            "#,
        );
        assert_eq!(engine.config().rules.len(), 1);
        assert!(PolicyConfig::from_toml("not = [valid").is_err());
        let duplicate = r#"
            version = 1
            [[rules]]
            rule_id = "a"
            decision = "ALLOW"
            [[rules]]
            rule_id = "a"
            decision = "DENY"
        "#;
        assert!(PolicyEngine::from_toml(duplicate).is_err());
    }
}
