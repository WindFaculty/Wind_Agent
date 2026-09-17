//! DAG validation before scheduling (WA04.P1.T2).
//!
//! The planner only proposes a graph; this validator decides whether the graph
//! may be persisted. It rejects cycles, missing non-optional dependencies,
//! parent loops, duplicate/self edges and depth overflow. Optional edges whose
//! producer is absent are tolerated (the consumer may run without that input).

use super::contract::{TaskEdge, MAX_TASK_DEPTH};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use wind_kernel::TaskId;

/// Bounds applied to a proposed graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagLimits {
    pub max_depth: u32,
    pub max_nodes: usize,
}

impl Default for DagLimits {
    fn default() -> Self {
        Self {
            max_depth: MAX_TASK_DEPTH,
            max_nodes: 64,
        }
    }
}

/// One proposed task node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskNode {
    pub task_id: TaskId,
    pub parent_id: Option<TaskId>,
    pub optional: bool,
}

impl TaskNode {
    pub fn new(task_id: TaskId) -> Self {
        Self {
            task_id,
            parent_id: None,
            optional: false,
        }
    }

    pub fn with_parent(mut self, parent: TaskId) -> Self {
        self.parent_id = Some(parent);
        self
    }

    pub fn optional(mut self) -> Self {
        self.optional = true;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DagError {
    TooManyNodes {
        count: usize,
        max: usize,
    },
    DuplicateNode(TaskId),
    SelfEdge(TaskId),
    DuplicateEdge {
        from: TaskId,
        to: TaskId,
    },
    UnknownNode(TaskId),
    MissingDependency {
        from: TaskId,
        to: TaskId,
    },
    Cycle(Vec<TaskId>),
    ParentUnknown {
        task: TaskId,
        parent: TaskId,
    },
    ParentCycle {
        task: TaskId,
    },
    DepthOverflow {
        task: TaskId,
        depth: u32,
        max: u32,
    },
}

/// A graph that passed validation, exposed with precomputed order and depth.
#[derive(Debug, Clone)]
pub struct ValidatedDag {
    nodes: BTreeMap<TaskId, TaskNode>,
    edges: Vec<TaskEdge>,
    depth: BTreeMap<TaskId, u32>,
    order: Vec<TaskId>,
}

impl ValidatedDag {
    pub fn nodes(&self) -> impl Iterator<Item = &TaskNode> {
        self.nodes.values()
    }

    pub fn edges(&self) -> &[TaskEdge] {
        &self.edges
    }

    pub fn depth_of(&self, task: &TaskId) -> Option<u32> {
        self.depth.get(task).copied()
    }

    /// Topological order: dependencies before dependents.
    pub fn order(&self) -> &[TaskId] {
        &self.order
    }

    pub fn contains(&self, task: &TaskId) -> bool {
        self.nodes.contains_key(task)
    }

    /// Producers a task waits on (only non-optional or satisfied edges).
    pub fn dependencies_of(&self, task: &TaskId) -> Vec<&TaskEdge> {
        self.edges.iter().filter(|edge| edge.to == *task).collect()
    }

    pub fn consumers_of(&self, task: &TaskId) -> Vec<&TaskEdge> {
        self.edges.iter().filter(|edge| edge.from == *task).collect()
    }
}

/// Validate a proposed graph; all errors are returned so a planner sees the
/// complete picture instead of one failure at a time.
pub fn validate(
    nodes: &[TaskNode],
    edges: &[TaskEdge],
    limits: DagLimits,
) -> Result<ValidatedDag, Vec<DagError>> {
    let mut errors = Vec::new();

    if nodes.len() > limits.max_nodes {
        errors.push(DagError::TooManyNodes {
            count: nodes.len(),
            max: limits.max_nodes,
        });
    }

    let mut node_map: BTreeMap<TaskId, TaskNode> = BTreeMap::new();
    for node in nodes {
        if node_map.insert(node.task_id.clone(), node.clone()).is_some() {
            errors.push(DagError::DuplicateNode(node.task_id.clone()));
        }
    }

    let mut seen_edges: BTreeSet<(TaskId, TaskId)> = BTreeSet::new();
    for edge in edges {
        if edge.from == edge.to {
            errors.push(DagError::SelfEdge(edge.from.clone()));
            continue;
        }
        if !seen_edges.insert((edge.from.clone(), edge.to.clone())) {
            errors.push(DagError::DuplicateEdge {
                from: edge.from.clone(),
                to: edge.to.clone(),
            });
            continue;
        }
        if !node_map.contains_key(&edge.to) {
            errors.push(DagError::UnknownNode(edge.to.clone()));
        }
        if !node_map.contains_key(&edge.from) {
            // An optional edge may reference an absent producer; a required
            // dependency may not.
            if edge.optional {
                continue;
            }
            errors.push(DagError::MissingDependency {
                from: edge.from.clone(),
                to: edge.to.clone(),
            });
        }
    }

    for node in node_map.values() {
        if let Some(parent) = &node.parent_id {
            if !node_map.contains_key(parent) {
                errors.push(DagError::ParentUnknown {
                    task: node.task_id.clone(),
                    parent: parent.clone(),
                });
            }
        }
    }

    if errors.iter().any(|error| {
        matches!(
            error,
            DagError::UnknownNode(_)
                | DagError::MissingDependency { .. }
                | DagError::SelfEdge(_)
                | DagError::DuplicateEdge { .. }
                | DagError::DuplicateNode(_)
                | DagError::ParentUnknown { .. }
        )
    }) {
        return Err(errors);
    }

    let (order, cycle) = topological_order(&node_map, edges);
    if let Some(cycle) = cycle {
        errors.push(DagError::Cycle(cycle));
    }

    if let Some(task) = parent_cycle(&node_map) {
        errors.push(DagError::ParentCycle { task });
    }

    if !errors.is_empty() {
        return Err(errors);
    }

    let depth = compute_depth(&node_map, edges, &order, limits.max_depth, &mut errors);
    if !errors.is_empty() {
        return Err(errors);
    }

    Ok(ValidatedDag {
        nodes: node_map,
        edges: edges.to_vec(),
        depth,
        order,
    })
}

fn topological_order(
    nodes: &BTreeMap<TaskId, TaskNode>,
    edges: &[TaskEdge],
) -> (Vec<TaskId>, Option<Vec<TaskId>>) {
    let mut indegree: BTreeMap<TaskId, usize> = nodes.keys().cloned().map(|id| (id, 0)).collect();
    let mut adjacency: BTreeMap<TaskId, Vec<TaskId>> = BTreeMap::new();
    for edge in edges {
        if !nodes.contains_key(&edge.from) || !nodes.contains_key(&edge.to) {
            continue;
        }
        adjacency
            .entry(edge.from.clone())
            .or_default()
            .push(edge.to.clone());
        *indegree.entry(edge.to.clone()).or_default() += 1;
    }

    let mut queue: VecDeque<TaskId> = indegree
        .iter()
        .filter(|(_, degree)| **degree == 0)
        .map(|(id, _)| id.clone())
        .collect();
    let mut order = Vec::new();
    while let Some(task) = queue.pop_front() {
        order.push(task.clone());
        if let Some(successors) = adjacency.get(&task) {
            for successor in successors {
                if let Some(degree) = indegree.get_mut(successor) {
                    *degree = degree.saturating_sub(1);
                    if *degree == 0 {
                        queue.push_back(successor.clone());
                    }
                }
            }
        }
    }

    if order.len() == nodes.len() {
        (order, None)
    } else {
        let cycle: Vec<TaskId> = nodes
            .keys()
            .filter(|id| !order.contains(id))
            .cloned()
            .collect();
        (order, Some(cycle))
    }
}

fn parent_cycle(nodes: &BTreeMap<TaskId, TaskNode>) -> Option<TaskId> {
    for start in nodes.keys() {
        let mut seen = BTreeSet::new();
        let mut current = Some(start.clone());
        while let Some(task) = current {
            if !seen.insert(task.clone()) {
                return Some(start.clone());
            }
            current = nodes.get(&task).and_then(|node| node.parent_id.clone());
        }
    }
    None
}

fn compute_depth(
    nodes: &BTreeMap<TaskId, TaskNode>,
    edges: &[TaskEdge],
    order: &[TaskId],
    max_depth: u32,
    errors: &mut Vec<DagError>,
) -> BTreeMap<TaskId, u32> {
    let mut depth: BTreeMap<TaskId, u32> = nodes.keys().cloned().map(|id| (id, 0)).collect();
    for task in order {
        let current = depth.get(task).copied().unwrap_or(0);
        for edge in edges.iter().filter(|edge| edge.from == *task) {
            if !nodes.contains_key(&edge.to) {
                continue;
            }
            let next = current.saturating_add(1);
            let entry = depth.entry(edge.to.clone()).or_insert(0);
            if next > *entry {
                *entry = next;
            }
        }
        if current > max_depth {
            errors.push(DagError::DepthOverflow {
                task: task.clone(),
                depth: current,
                max: max_depth,
            });
        }
    }
    depth
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::contract::OutputContract;

    fn task(id: &str) -> TaskId {
        TaskId::new(id).unwrap()
    }

    fn contract(name: &str) -> OutputContract {
        OutputContract {
            name: name.to_string(),
            kind: "patch".to_string(),
            required: true,
        }
    }

    fn edge(from: &str, to: &str, optional: bool) -> TaskEdge {
        TaskEdge {
            from: task(from),
            to: task(to),
            optional,
            output: contract("out"),
            input: contract("in"),
        }
    }

    #[test]
    fn valid_chain_has_order_and_depth() {
        let nodes = vec![
            TaskNode::new(task("tsk_a")),
            TaskNode::new(task("tsk_b")).with_parent(task("tsk_a")),
            TaskNode::new(task("tsk_c")).with_parent(task("tsk_b")),
        ];
        let edges = vec![edge("tsk_a", "tsk_b", false), edge("tsk_b", "tsk_c", false)];
        let dag = validate(&nodes, &edges, DagLimits::default()).unwrap();
        assert_eq!(
            dag.order(),
            &[task("tsk_a"), task("tsk_b"), task("tsk_c")]
        );
        assert_eq!(dag.depth_of(&task("tsk_c")), Some(2));
    }

    #[test]
    fn cycle_is_rejected() {
        let nodes = vec![TaskNode::new(task("tsk_a")), TaskNode::new(task("tsk_b"))];
        let edges = vec![edge("tsk_a", "tsk_b", false), edge("tsk_b", "tsk_a", false)];
        let errors = validate(&nodes, &edges, DagLimits::default()).unwrap_err();
        assert!(errors
            .iter()
            .any(|error| matches!(error, DagError::Cycle(_))));
    }

    #[test]
    fn missing_dependency_is_rejected_but_optional_is_tolerated() {
        let nodes = vec![TaskNode::new(task("tsk_b"))];
        let required = vec![edge("tsk_a", "tsk_b", false)];
        let errors = validate(&nodes, &required, DagLimits::default()).unwrap_err();
        assert!(errors
            .iter()
            .any(|error| matches!(error, DagError::MissingDependency { .. })));

        let optional = vec![edge("tsk_a", "tsk_b", true)];
        assert!(validate(&nodes, &optional, DagLimits::default()).is_ok());
    }

    #[test]
    fn depth_overflow_is_rejected() {
        let mut nodes = vec![TaskNode::new(task("tsk_0"))];
        let mut edges = Vec::new();
        for index in 1..5 {
            nodes.push(TaskNode::new(task(&format!("tsk_{index}"))));
            edges.push(edge(&format!("tsk_{}", index - 1), &format!("tsk_{index}"), false));
        }
        let limits = DagLimits {
            max_depth: 2,
            max_nodes: 64,
        };
        let errors = validate(&nodes, &edges, limits).unwrap_err();
        assert!(errors
            .iter()
            .any(|error| matches!(error, DagError::DepthOverflow { .. })));
    }

    #[test]
    fn parent_loop_is_rejected() {
        let nodes = vec![
            TaskNode::new(task("tsk_a")).with_parent(task("tsk_b")),
            TaskNode::new(task("tsk_b")).with_parent(task("tsk_a")),
        ];
        let errors = validate(&nodes, &[], DagLimits::default()).unwrap_err();
        assert!(errors
            .iter()
            .any(|error| matches!(error, DagError::ParentCycle { .. })));
    }
}
