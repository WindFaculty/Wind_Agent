//! Delegation view for Runs (WA04.P4.T4).
//!
//! Mirrors the durable scheduler state the host exposes: the task tree, parent
//! budget reservations (including `usage unknown`) and why a task is waiting.
//! When the host has not exposed delegation data the view is explicitly
//! unavailable instead of inventing numbers.

use std::collections::BTreeMap;

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TaskTreeNode {
    pub task_id: String,
    pub parent_id: Option<String>,
    pub state: String,
    pub depth: u32,
    pub optional: bool,
}

impl TaskTreeNode {
    pub fn new(
        task_id: impl Into<String>,
        parent_id: Option<String>,
        state: impl Into<String>,
    ) -> Self {
        Self {
            task_id: task_id.into(),
            parent_id,
            state: state.into(),
            depth: 0,
            optional: false,
        }
    }
}

/// A parent -> child reservation. `reserved` is `None` when the host only
/// knows the reservation exists (usage unknown).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReservationSummary {
    pub parent_id: String,
    pub child_id: String,
    pub reserved_units: Option<u64>,
    pub usage_unknown: bool,
}

/// Why a task is not running.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WaitReason {
    pub task_id: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DelegationView {
    pub available: bool,
    pub note: String,
    pub task_tree: Vec<TaskTreeNode>,
    pub reservations: Vec<ReservationSummary>,
    pub wait_reasons: Vec<WaitReason>,
}

impl DelegationView {
    /// Honest default before the host exposes delegation state.
    pub fn unavailable() -> Self {
        Self {
            available: false,
            note: "worker delegation is not exposed by the control API yet".to_string(),
            task_tree: Vec::new(),
            reservations: Vec::new(),
            wait_reasons: Vec::new(),
        }
    }

    pub fn from_nodes(
        nodes: Vec<TaskTreeNode>,
        reservations: Vec<ReservationSummary>,
        wait_reasons: Vec<WaitReason>,
    ) -> Self {
        Self {
            available: true,
            note: String::new(),
            task_tree: nodes,
            reservations,
            wait_reasons,
        }
    }

    /// Build a depth-annotated tree from `(task, parent)` pairs. The result is
    /// deterministic and never recurses unboundedly on a malformed parent loop.
    pub fn children_of(&self, parent: &str) -> Vec<&TaskTreeNode> {
        self.task_tree
            .iter()
            .filter(|node| node.parent_id.as_deref() == Some(parent))
            .collect()
    }

    /// Total reserved units across known reservations.
    pub fn reserved_total(&self) -> u64 {
        self.reservations
            .iter()
            .filter_map(|reservation| reservation.reserved_units)
            .sum()
    }

    pub fn has_unknown_usage(&self) -> bool {
        self.reservations
            .iter()
            .any(|reservation| reservation.usage_unknown)
    }
}

/// Compute tree depth for each task id from parent links, tolerating a parent
/// loop by stopping at the first repeat.
pub fn annotate_depth(nodes: &mut [TaskTreeNode]) {
    let parents: BTreeMap<String, Option<String>> = nodes
        .iter()
        .map(|node| (node.task_id.clone(), node.parent_id.clone()))
        .collect();
    for node in nodes.iter_mut() {
        let mut depth = 0u32;
        let mut seen = std::collections::BTreeSet::new();
        let mut current = node.parent_id.clone();
        while let Some(parent) = current {
            if !seen.insert(parent.clone()) {
                break;
            }
            depth = depth.saturating_add(1);
            current = parents.get(&parent).cloned().flatten();
        }
        node.depth = depth;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_view_invents_nothing() {
        let view = DelegationView::unavailable();
        assert!(!view.available);
        assert!(view.task_tree.is_empty());
        assert_eq!(view.reserved_total(), 0);
    }

    #[test]
    fn tree_depth_is_annotated_without_looping() {
        let mut nodes = vec![
            TaskTreeNode::new("tsk_root", None, "COMPLETED"),
            TaskTreeNode::new("tsk_child", Some("tsk_root".to_string()), "RUNNING"),
            TaskTreeNode::new(
                "tsk_grand",
                Some("tsk_child".to_string()),
                "WAITING_CHILDREN",
            ),
        ];
        annotate_depth(&mut nodes);
        assert_eq!(nodes[0].depth, 0);
        assert_eq!(nodes[1].depth, 1);
        assert_eq!(nodes[2].depth, 2);
    }

    #[test]
    fn reservation_summary_surfaces_unknown_usage() {
        let view = DelegationView::from_nodes(
            Vec::new(),
            vec![ReservationSummary {
                parent_id: "tsk_root".to_string(),
                child_id: "tsk_child".to_string(),
                reserved_units: None,
                usage_unknown: true,
            }],
            vec![WaitReason {
                task_id: "tsk_grand".to_string(),
                reason: "dependency tsk_child is still running".to_string(),
            }],
        );
        assert!(view.available);
        assert!(view.has_unknown_usage());
        assert_eq!(view.wait_reasons.len(), 1);
    }
}
