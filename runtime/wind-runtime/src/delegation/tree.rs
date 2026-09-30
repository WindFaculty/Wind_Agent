use std::collections::{BTreeMap, BTreeSet, VecDeque};

use wind_kernel::TaskId;

use super::{ChildPlan, RolePolicy, SPAWN_SUBAGENT};

/// The child capability set: `parent grants` INTERSECT `role grants`.
///
/// Never a copy of the parent, and never a widening. A grant the role does not
/// list is dropped even when the parent holds it, which is the whole point: a
/// role that could hand its child everything it has would make the role a label
/// rather than a boundary. The one grant that survives on the role's own
/// authority is [`SPAWN_SUBAGENT`], and only when the parent granted it too.
pub fn derive_grants(parent: &[String], policy: &RolePolicy) -> Vec<String> {
    let allowed: BTreeSet<&str> = policy.grants.iter().map(String::as_str).collect();
    let mut out: Vec<String> = parent
        .iter()
        .filter(|grant| allowed.contains(grant.as_str()))
        .cloned()
        .collect();
    if policy.may_spawn && parent.iter().any(|grant| grant == SPAWN_SUBAGENT) {
        out.push(SPAWN_SUBAGENT.to_string());
    }
    out.sort();
    out.dedup();
    out
}

/// Plan order with every parent ahead of its children.
///
/// The insertion order of `tasks` is not a guarantee (a caller builds the list
/// any way it likes) and the DAG's topological order is driven by *data* edges,
/// which a supervision tree does not have. This walks the parent links instead,
/// and `validate` has already proved there is no parent cycle, so it
/// terminates.
pub(super) fn parent_first(tasks: &[ChildPlan]) -> Vec<ChildPlan> {
    let mut remaining: Vec<&ChildPlan> = tasks.iter().collect();
    let mut emitted: BTreeSet<TaskId> = BTreeSet::new();
    let mut ordered: Vec<ChildPlan> = Vec::with_capacity(tasks.len());
    while !remaining.is_empty() {
        let ready: Vec<&ChildPlan> = remaining
            .iter()
            .copied()
            .filter(|child| match &child.parent {
                None => true,
                Some(parent) => emitted.contains(parent),
            })
            .collect();
        if ready.is_empty() {
            // Unreachable for a validated plan; emitting the rest in submission
            // order beats spinning or dropping work.
            ordered.extend(remaining.iter().map(|child| (*child).clone()));
            break;
        }
        for child in ready {
            emitted.insert(child.task_id.clone());
            ordered.push(child.clone());
            remaining.retain(|candidate| candidate.task_id != child.task_id);
        }
    }
    ordered
}

pub(super) fn durable_children(
    tree: &BTreeMap<TaskId, Option<TaskId>>,
    task: &TaskId,
) -> Vec<TaskId> {
    tree.iter()
        .filter(|(_, parent)| parent.as_ref() == Some(task))
        .map(|(child, _)| child.clone())
        .collect()
}

/// Children of `parent`, transitively. The lifetime backstop counts the whole
/// tree, because "per parent turn" means the turn, not the direct edge: a loop
/// that spawns one child at a time never saturates a semaphore and never trips a
/// depth check either.
pub(super) fn durable_child_count(tree: &BTreeMap<TaskId, Option<TaskId>>, parent: &TaskId) -> u32 {
    let mut frontier = VecDeque::from([parent.clone()]);
    let mut seen: BTreeSet<TaskId> = BTreeSet::new();
    let mut count = 0_u32;
    while let Some(task) = frontier.pop_front() {
        for child in durable_children(tree, &task) {
            if seen.insert(child.clone()) {
                count = count.saturating_add(1);
                frontier.push_back(child);
            }
        }
    }
    count
}
