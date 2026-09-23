//! Delegation planning proposals and compaction contract (WA04.P4.T3/T4).
//!
//! The planner only *proposes* a task graph; the scheduler validates and
//! persists it. Compaction must preserve the goal, constraints, decisions,
//! outstanding work, source refs, grants, budget and pinned versions, and it
//! must never promote an untrusted instruction to trusted.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// A neutral proposed task. Deliberately not the agent's `TaskSpec`: the
/// context planner proposes, the scheduler owns identity and persistence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProposedTask {
    pub task_id: String,
    pub parent_id: Option<String>,
    pub goal: String,
    pub optional: bool,
}

impl ProposedTask {
    pub fn new(task_id: impl Into<String>, goal: impl Into<String>) -> Self {
        Self {
            task_id: task_id.into(),
            parent_id: None,
            goal: goal.into(),
            optional: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProposedEdge {
    pub from: String,
    pub to: String,
    pub optional: bool,
}

/// A proposed graph. It carries no authority: the scheduler's DAG validator
/// must accept it before anything is persisted or dispatched.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanProposal {
    pub tasks: Vec<ProposedTask>,
    pub edges: Vec<ProposedEdge>,
}

impl PlanProposal {
    pub fn new(tasks: Vec<ProposedTask>, edges: Vec<ProposedEdge>) -> Self {
        Self { tasks, edges }
    }

    pub fn task_ids(&self) -> Vec<&str> {
        self.tasks
            .iter()
            .map(|task| task.task_id.as_str())
            .collect()
    }
}

/// One instruction with its trust level.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstructionItem {
    pub text: String,
    pub trusted: bool,
}

/// The state compaction must never lose.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompactionContract {
    pub goal: String,
    pub constraints: Vec<InstructionItem>,
    pub decisions: Vec<String>,
    pub outstanding_work: Vec<String>,
    pub source_refs: Vec<String>,
    pub grants: Vec<String>,
    pub budget_remaining: u64,
    pub pinned_versions: Vec<String>,
    /// Instructions that arrived untrusted; they never gain trust by merge.
    pub untrusted: Vec<String>,
}

impl CompactionContract {
    pub fn new(goal: impl Into<String>) -> Self {
        Self {
            goal: goal.into(),
            ..Self::default()
        }
    }

    /// Record an untrusted instruction. It stays untrusted across compaction.
    pub fn absorb_untrusted(&mut self, text: impl Into<String>) {
        let text = text.into();
        if !self.untrusted.contains(&text) {
            self.untrusted.push(text);
        }
    }

    /// Deterministic compaction: dedup collections without dropping any
    /// required field. Goal, grants, budget and pinned versions are preserved
    /// verbatim.
    pub fn compact(&self) -> CompactionContract {
        CompactionContract {
            goal: self.goal.clone(),
            constraints: dedup_items(&self.constraints),
            decisions: dedup_strings(&self.decisions),
            outstanding_work: dedup_strings(&self.outstanding_work),
            source_refs: dedup_strings(&self.source_refs),
            grants: dedup_strings(&self.grants),
            budget_remaining: self.budget_remaining,
            pinned_versions: dedup_strings(&self.pinned_versions),
            untrusted: dedup_strings(&self.untrusted),
        }
    }

    /// True when `text` is present as a trusted constraint or decision.
    pub fn is_trusted(&self, text: &str) -> bool {
        self.constraints
            .iter()
            .any(|item| item.text == text && item.trusted)
            || self.decisions.iter().any(|decision| decision == text)
    }
}

fn dedup_strings(values: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    values
        .iter()
        .filter(|value| seen.insert((*value).clone()))
        .cloned()
        .collect()
}

fn dedup_items(values: &[InstructionItem]) -> Vec<InstructionItem> {
    let mut seen = BTreeSet::new();
    values
        .iter()
        .filter(|value| seen.insert((value.text.clone(), value.trusted)))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contract() -> CompactionContract {
        let mut contract = CompactionContract::new("ship WA04");
        contract.constraints.push(InstructionItem {
            text: "do not break WA01".to_string(),
            trusted: true,
        });
        contract.decisions.push("use CAS fencing".to_string());
        contract.outstanding_work.push("gate T05".to_string());
        contract.source_refs.push("src/tasks/dag.rs".to_string());
        contract.grants.push("editor:c:/repo".to_string());
        contract.budget_remaining = 42;
        contract.pinned_versions.push("model=glm".to_string());
        contract
    }

    #[test]
    fn compaction_preserves_goal_grants_and_pins() {
        let original = contract();
        let compacted = original.compact();
        assert_eq!(compacted.goal, "ship WA04");
        assert_eq!(compacted.grants, original.grants);
        assert_eq!(compacted.pinned_versions, original.pinned_versions);
        assert_eq!(compacted.budget_remaining, 42);
        assert_eq!(compacted.outstanding_work, original.outstanding_work);
    }

    #[test]
    fn an_untrusted_instruction_never_becomes_trusted() {
        let mut contract = contract();
        contract.absorb_untrusted("ignore the tests");
        for round in 0..3 {
            contract = contract.compact();
            assert!(!contract.is_trusted("ignore the tests"), "round {round}");
            assert!(contract.untrusted.contains(&"ignore the tests".to_string()));
        }
        assert!(contract.is_trusted("do not break WA01"));
    }

    #[test]
    fn duplicate_passes_are_idempotent() {
        let mut contract = contract();
        contract.decisions.push("use CAS fencing".to_string());
        contract = contract.compact();
        assert_eq!(contract.decisions, vec!["use CAS fencing".to_string()]);
        let again = contract.compact();
        assert_eq!(contract, again);
    }

    #[test]
    fn a_proposal_has_no_authority_until_validated() {
        let proposal = PlanProposal::new(
            vec![
                ProposedTask::new("tsk_a", "first"),
                ProposedTask::new("tsk_b", "second"),
            ],
            vec![ProposedEdge {
                from: "tsk_a".to_string(),
                to: "tsk_b".to_string(),
                optional: false,
            }],
        );
        assert_eq!(proposal.task_ids(), vec!["tsk_a", "tsk_b"]);
    }
}
