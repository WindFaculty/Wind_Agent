//! M1 delegation: the model proposes a plan of sub-agent tasks as a task DAG in
//! one call, this tool validates it and reports the verdict.
//!
//! **Scope of this milestone: validate and report, never persist.** An accepted
//! plan is not written anywhere. `plan_id` is a deterministic hash of the
//! canonical plan, so a follow-up call can name the same plan and a rejected one
//! can be fixed with a targeted edit. The persistence milestone owns the durable
//! row.
//!
//! Three decisions are load-bearing:
//!
//! 1. **A rejection is a value.** Every call returns `Ok(ToolOutcome)` whose
//!    `status` is `ACCEPTED`, `REJECTED` or `REJECTED_TOO_LARGE`. A model that
//!    cannot read the error cannot fix its own sub-plan (Claude Code's
//!    `AgentOutput`); a tool error here would arrive as an opaque failure, and
//!    the reference implementation (Magentic-One) retries silently before
//!    raising, which is exactly the loop this avoids. Every rejection carries an
//!    `error_code`, a `retryable` flag and the offending `node_refs` /
//!    `edge_refs`, so the model fixes the named items instead of re-emitting the
//!    whole plan.
//! 2. **The depth cap is enforced where the tool is built.** [`roster`] takes
//!    the host's depth and publishes nothing at or over the cap, so a nested
//!    agent is never shown the tool at all. A roster-filter bug is a recursion
//!    bug, and refusing at construction is cheaper than a permission check at
//!    call time (opencode's two-layer pattern). `execute` re-derives the budget
//!    from the *same* predicate and hands it to `dag::validate`, so a plan
//!    nested deeper than the budget is rejected with the task and both depths
//!    named rather than silently scheduled.
//! 3. **The depth is host state, not model state.** It is bound to the tool
//!    instance, so a model cannot claim to be shallower than it is, and the hop
//!    that hands over to a child is a real increment: an accepted call reports
//!    the `child_depth` its children run at, and that value is what the next
//!    hop is built from.
//!
//! Deliberately *not* copied: Claude Code's `Workflow` tool, which accepts
//! arbitrary JavaScript from the model and is therefore a code-execution
//! surface; and a prose "call this alone" rule with no code behind it. The plan
//! is a declarative graph this validator owns.

use crate::tools::concrete::object_schema;
use crate::tools::error::ToolError;
use crate::tools::registry::{Tool, ToolOutcome, ToolRunContext};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use wind_agent::tasks::{validate, DagError, DagLimits, OutputContract, TaskEdge, TaskNode};
use wind_kernel::TaskId;
use wind_tooling::domain::{
    arguments_hash, EffectStatus, PolicyClass, SideEffectClass, ToolDefinition, ToolOutputPolicy,
    ToolTimeoutPolicy,
};

/// Depth of the top-level agent: the one that owns the whole workspace.
pub const ROOT_DEPTH: u32 = 0;

/// Deepest task-tree level the model may ever reach, counted from the root.
///
/// `MAX_TASK_DEPTH` (8, `wind_agent::tasks::contract`) is the hard contract
/// ceiling: it stops a runaway planner before scheduling. This is the smaller,
/// model-facing cap, and 2 is the right number for three reasons. Each extra
/// level multiplies live workers and the blast radius of a bad plan, so the
/// limit that matters is the one the *model* is subject to, not the one the
/// scheduler tolerates. No surveyed system (Claude Code's Task tool, Roo Code,
/// opencode's subagent) shows the model more than one visible nesting level, so
/// 2 is generous rather than tight: the root proposes, a child may propose once
/// more, and the deepest worker cannot delegate. And because the deepest node a
/// plan may contain is `MAX_DELEGATION_DEPTH - host_depth`, a host at depth 1
/// can only propose a flat plan - the cap is a budget that shrinks with depth,
/// not a check on the root alone. Raising it is a one-constant change.
pub const MAX_DELEGATION_DEPTH: u32 = 2;

/// Hard node ceiling, identical to `DagLimits::default()`.
///
/// The schema deliberately does *not* spell `maxItems`: a schema violation is a
/// `ToolError` raised before this tool ever runs, and a plan that is too large
/// must come back as a `REJECTED_TOO_LARGE` value naming the count - never as an
/// error, never as a silent truncation to 64.
pub const MAX_PLAN_NODES: usize = 64;

/// Consecutive rejections this tool accepts before it stops inviting a plan.
///
/// Roo's `consecutiveMistakeCount`, in the shape WindAgent already uses for
/// bounded model feedback (`MAX_UNUSABLE_ROUNDS` / `MAX_STALLED_ROUNDS` in
/// `wind-agent`'s completion module). A 64-node plan is rejected often; without
/// a bound the model re-emits the same bad plan until its context is gone. It
/// never blocks a call - a rejection is still a value the model can read - it
/// only forces `retryable: false`, so the model stops trying to repair a plan
/// whose budget is spent.
pub const MAX_CONSECUTIVE_REJECTIONS: u32 = 3;

/// The host cap is reached: the tool exists here but must not spawn a level.
/// The one code that is not repairable by editing the plan, because the limit
/// is structural rather than a defect in the graph.
const DEPTH_CAP_REACHED: &str = "DEPTH_CAP_REACHED";
/// A `task_id`, parent or edge endpoint that is not a `TaskId` (`tsk_` prefix,
/// then only letters, digits, `_` or `-`).
const INVALID_TASK_ID: &str = "INVALID_TASK_ID";

/// Whether an agent at `depth` may still delegate. The single predicate behind
/// both guard layers, so the roster filter and the call-time budget cannot drift
/// apart.
pub const fn available_at(depth: u32) -> bool {
    child_depth(depth).is_some()
}

/// Depth the direct children of a plan proposed at `host` would run at, or
/// `None` when that would exceed [`MAX_DELEGATION_DEPTH`].
const fn child_depth(host: u32) -> Option<u32> {
    match host.checked_add(1) {
        Some(depth) if depth <= MAX_DELEGATION_DEPTH => Some(depth),
        _ => None,
    }
}

/// Depth budget a plan proposed at `host` may still spend on its own nesting.
///
/// The plan's own root node *is* a sub-agent, so it runs at
/// `child_depth(host)`, not at `host`; the budget therefore starts one level
/// down. A host at depth 1 is left with `0` and can only propose a flat plan.
const fn plan_max_depth(host: u32) -> u32 {
    match child_depth(host) {
        Some(child) => MAX_DELEGATION_DEPTH.saturating_sub(child),
        None => 0,
    }
}

/// The delegation tools published to an agent at `depth`.
///
/// Empty at or over the cap: that is the whole of the build-time guard. An
/// unregistered tool cannot be dispatched and is not in `model_schemas`, so the
/// recursion stops before the model can propose the next level.
pub fn roster(depth: u32) -> Vec<Arc<dyn Tool>> {
    available_at(depth)
        .then(|| {
            Arc::new(Delegate {
                depth,
                rejections: AtomicU32::new(0),
            }) as Arc<dyn Tool>
        })
        .into_iter()
        .collect()
}

/// The model-facing plan proposal tool, bound to the depth of the agent that
/// owns it.
pub struct Delegate {
    depth: u32,
    rejections: AtomicU32,
}

impl Delegate {
    /// Consecutive rejected plans, reset by every accepted one.
    pub fn consecutive_rejections(&self) -> u32 {
        self.rejections.load(Ordering::Relaxed)
    }

    /// The rejection payload. Every field is present on every path, so the model
    /// reads one shape and switches on `status`.
    fn refusal(&self, plan_id: Option<&str>, rejections: Vec<Rejection>) -> ToolOutcome {
        let consecutive = self.rejections.fetch_add(1, Ordering::Relaxed) + 1;
        let spent = consecutive >= MAX_CONSECUTIVE_REJECTIONS;
        let first = rejections.first();
        let findings = rejections
            .iter()
            .map(|rejection| {
                json!({
                    "error_code": rejection.code,
                    "retryable": rejection.retryable && !spent,
                    "message": rejection.message,
                    "node_refs": rejection.node_refs,
                    "edge_refs": rejection
                        .edge_refs
                        .iter()
                        .map(|(from, to)| json!([from, to]))
                        .collect::<Vec<Value>>(),
                })
            })
            .collect::<Vec<Value>>();
        let count = findings.len();
        ToolOutcome::new(
            json!({
                "status": "REJECTED",
                "plan_id": plan_id,
                "persisted": false,
                "host_depth": self.depth,
                "child_depth": Value::Null,
                "max_depth": plan_max_depth(self.depth),
                "max_nodes": MAX_PLAN_NODES,
                "order": [],
                "depths": [],
                "error_code": first.map(|rejection| Value::from(rejection.code)),
                "retryable": first
                    .map(|rejection| Value::from(rejection.retryable && !spent)),
                "errors": findings,
                "consecutive_rejections": consecutive,
            }),
            format!("delegate: REJECTED ({count} finding(s))"),
            EffectStatus::NotApplied,
        )
    }
}

impl Tool for Delegate {
    fn definition(&self) -> &ToolDefinition {
        // One descriptor per depth: the published sentences name the budget this
        // agent actually has. `roster` only ever builds depth 0 and 1, so those
        // two cover every instance that can exist.
        static ROOT: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        static DEPTH_ONE: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        match self.depth {
            1 => DEPTH_ONE.get_or_init(|| delegate_definition(1)),
            _ => ROOT.get_or_init(|| delegate_definition(ROOT_DEPTH)),
        }
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        // Second layer of the depth guard. The roster already withholds the
        // tool here; this is the same predicate re-derived per call, so a roster
        // built for the wrong depth still cannot spawn a level past the cap.
        let Some(child) = child_depth(self.depth) else {
            return Ok(self.refusal(
                None,
                vec![Rejection {
                    code: DEPTH_CAP_REACHED,
                    message: format!(
                        "an agent at depth {} is already at the delegation cap of \
                         {MAX_DELEGATION_DEPTH} and cannot spawn another level; do the work here",
                        self.depth
                    ),
                    node_refs: Vec::new(),
                    edge_refs: Vec::new(),
                    retryable: false,
                }],
            ));
        };
        let limits = DagLimits {
            max_depth: plan_max_depth(self.depth),
            max_nodes: MAX_PLAN_NODES,
        };

        let plan = match parse_plan(ctx.arguments()) {
            Ok(plan) => plan,
            Err(rejections) => return Ok(self.refusal(None, rejections)),
        };
        let plan_id = plan_id(&plan);

        match validate(&plan.nodes, &plan.edges, limits) {
            Ok(dag) => {
                // Reset on success: one good plan is evidence the model has
                // stopped guessing, exactly like reset-on-success in Roo's
                // mistake counter.
                self.rejections.store(0, Ordering::Relaxed);
                let depths: Vec<Value> = dag
                    .order()
                    .iter()
                    .map(|task| {
                        let depth = dag.depth_of(task).unwrap_or_default();
                        json!({
                            "task_id": task.as_str(),
                            "depth": depth,
                            "absolute_depth": child + depth,
                        })
                    })
                    .collect();
                let order: Vec<String> = dag
                    .order()
                    .iter()
                    .map(|task| task.as_str().to_string())
                    .collect();
                let tasks = plan.nodes.len();
                Ok(ToolOutcome::new(
                    json!({
                        "status": "ACCEPTED",
                        "plan_id": plan_id,
                        "persisted": false,
                        "host_depth": self.depth,
                        "child_depth": child,
                        "max_depth": limits.max_depth,
                        "max_nodes": limits.max_nodes,
                        "order": order,
                        "depths": depths,
                        "error_code": Value::Null,
                        "retryable": Value::Null,
                        "errors": [],
                        "consecutive_rejections": self.consecutive_rejections(),
                    }),
                    format!(
                        "delegate: ACCEPTED plan {plan_id} ({tasks} task(s), depth <= {})",
                        limits.max_depth
                    ),
                    EffectStatus::NotApplied,
                ))
            }
            Err(errors) => {
                // The node ceiling is its own status because it is a size verdict
                // rather than a defect: the model splits and resubmits, and the
                // payload must say so instead of looking like a broken graph.
                let too_large = errors
                    .iter()
                    .any(|error| matches!(error, DagError::TooManyNodes { .. }));
                let status = if too_large {
                    "REJECTED_TOO_LARGE"
                } else {
                    "REJECTED"
                };
                let rejections: Vec<Rejection> = errors.iter().map(rejection_of).collect();
                let mut outcome = self.refusal(Some(&plan_id), rejections);
                outcome.output["status"] = Value::from(status);
                outcome.summary = format!(
                    "delegate: {status} ({} finding(s))",
                    outcome.output["errors"]
                        .as_array()
                        .map(Vec::len)
                        .unwrap_or_default()
                );
                Ok(outcome)
            }
        }
    }
}

fn delegate_definition(depth: u32) -> ToolDefinition {
    // `child_depth` is an `Option` and the published text needs a number, so
    // derive it arithmetically: the roster only ever asks for a depth below the
    // cap, and `saturating_add` keeps this total even if that ever changes.
    let child = depth.saturating_add(1);
    let budget = plan_max_depth(depth);
    ToolDefinition {
        tool_id: "delegate".to_string(),
        version: 1,
        description: format!(
            "Propose a plan of sub-agent tasks as a task DAG and get the verdict. Nothing \
             runs: the plan is validated and a plan_id is returned so a later call can refer to \
             it. status is ACCEPTED, REJECTED or REJECTED_TOO_LARGE, and a rejection names an \
             error_code, a retryable flag and the offending node_refs and edge_refs so you can \
             fix just those items. Your budget is on the nodes description: the first task of a \
             plan you propose runs one level below you, at depth {child}, and no task may pass \
             depth {MAX_DELEGATION_DEPTH}."
        ),
        input_schema: object_schema(
            json!({
                "nodes": {
                    "type": "array",
                    "minItems": 1,
                    "description": format!(
                        "The tasks to run. The first task of this plan runs at depth {child}, and \
                         a task may sit at most {budget} level(s) below it, so nothing may pass \
                         depth {MAX_DELEGATION_DEPTH}: a deeper chain is REJECTED with \
                         PLAN_DEPTH_OVERFLOW naming the task and both depths. task_id must start \
                         with \"tsk_\" and contain only letters, digits, \"_\" or \"-\", and every \
                         task_id must be unique. At most {MAX_PLAN_NODES} nodes: a larger plan \
                         comes back REJECTED_TOO_LARGE with PLAN_TOO_MANY_NODES naming the \
                         count, never truncated. parent names the task that owns this one and \
                         must itself be a node of this plan."
                    ),
                    "items": {
                        "type": "object",
                        "properties": {
                            "task_id": {"type": "string", "minLength": 4, "maxLength": 64},
                            "goal": {"type": "string", "minLength": 1, "maxLength": 2000},
                            "parent": {"type": "string", "minLength": 4, "maxLength": 64},
                            "optional": {
                                "type": "boolean",
                                "description": "The task may be skipped if it fails. Defaults \
                                    to false."
                            }
                        },
                        "required": ["task_id", "goal"],
                        "additionalProperties": false
                    }
                },
                "edges": {
                    "type": "array",
                    "description": "Producer -> consumer dependencies: `to` waits for `from`. \
                        An edge whose producer `from` is not a node of this plan is ACCEPTED \
                        only when optional is true, because the consumer then runs without that \
                        input; the same edge with optional false (the default) is REJECTED with \
                        MISSING_PRODUCER. Edges that form a loop are REJECTED with CYCLE, and an \
                        edge to a node that is not in the plan is REJECTED with UNKNOWN_NODE. \
                        Only from, to and optional are accepted here; the artifact contracts are \
                        filled in when the plan is stored.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "from": {"type": "string", "minLength": 4, "maxLength": 64},
                            "to": {"type": "string", "minLength": 4, "maxLength": 64},
                            "optional": {
                                "type": "boolean",
                                "description": "This dependency is best-effort: an absent \
                                    producer is tolerated. Defaults to false."
                            }
                        },
                        "required": ["from", "to"],
                        "additionalProperties": false
                    }
                }
            }),
            &["nodes"],
        ),
        output_schema: object_schema(
            json!({
                "status": {
                    "type": "string",
                    "enum": ["ACCEPTED", "REJECTED", "REJECTED_TOO_LARGE"]
                },
                "plan_id": {
                    "type": "string",
                    "description": "Deterministic id of this plan, a hash of the canonical plan. \
                        Not durable yet: this milestone validates and reports, it does not store \
                        the plan."
                },
                "persisted": {
                    "type": "boolean",
                    "description": "Always false in this milestone."
                },
                "host_depth": {"type": "integer"},
                "child_depth": {
                    "type": "integer",
                    "description": "Depth the children of an accepted plan run at; null on a \
                        rejection."
                },
                "max_depth": {"type": "integer"},
                "max_nodes": {"type": "integer"},
                "order": {
                    "type": "array",
                    "description": "Topological order of an accepted plan; empty on a rejection."
                },
                "depths": {
                    "type": "array",
                    "description": "Per task: its depth within the plan and the absolute depth it \
                        runs at, counted from the root agent."
                },
                "error_code": {
                    "type": "string",
                    "description": "Code of the first finding; null when ACCEPTED."
                },
                "retryable": {
                    "type": "boolean",
                    "description": "Whether submitting a corrected plan can still make progress; \
                        false once the depth cap is reached or the consecutive rejection budget is \
                        spent. Null when ACCEPTED."
                },
                "errors": {
                    "type": "array",
                    "description": "Every finding, each with its own error_code, retryable, \
                        message, node_refs and edge_refs. Empty when ACCEPTED."
                },
                "consecutive_rejections": {
                    "type": "integer",
                    "description": "Rejected plans in a row; reset by an accepted one."
                }
            }),
            &[
                "status",
                "plan_id",
                "persisted",
                "host_depth",
                "child_depth",
                "max_depth",
                "max_nodes",
                "order",
                "depths",
                "error_code",
                "retryable",
                "errors",
                "consecutive_rejections",
            ],
        ),
        side_effect_class: SideEffectClass::ReadOnly,
        spawns_process: false,
        // The tool reads no file: it parses arguments the pipeline has already
        // validated against the schema above.
        required_capabilities: Vec::new(),
        default_policy_class: PolicyClass::Allow,
        timeout: ToolTimeoutPolicy::new(30_000, 120_000),
        output_limit: ToolOutputPolicy::new(64 * 1024, 64 * 1024),
    }
}

/// One machine-readable finding. `retryable` answers "can a corrected plan
/// still make progress here?"; the consecutive-rejection budget overrides it to
/// `false` once spent.
#[derive(Debug)]
struct Rejection {
    code: &'static str,
    message: String,
    node_refs: Vec<String>,
    edge_refs: Vec<(String, String)>,
    retryable: bool,
}

/// Map one `DagError` to its code, its reason and the exact items the model has
/// to touch.
///
/// Every code here is repairable by editing the plan, so `retryable` is `true`
/// for all of them; the only non-repairable condition is the host depth cap,
/// which `execute` reports separately. A code is stable machine-readable text,
/// not a message: the message is written for the model and will change, the code
/// will not.
fn rejection_of(error: &DagError) -> Rejection {
    match error {
        DagError::TooManyNodes { count, max } => Rejection {
            code: "PLAN_TOO_MANY_NODES",
            message: format!(
                "the plan has {count} nodes and the maximum is {max}; split it into several \
                 plans"
            ),
            node_refs: Vec::new(),
            edge_refs: Vec::new(),
            retryable: true,
        },
        DagError::DuplicateNode(task) => Rejection {
            code: "DUPLICATE_NODE",
            message: format!("task {task} is declared more than once; task ids must be unique"),
            node_refs: vec![task.to_string()],
            edge_refs: Vec::new(),
            retryable: true,
        },
        DagError::SelfEdge(task) => Rejection {
            code: "SELF_EDGE",
            message: format!("edge {task} -> {task} points a task at itself; drop the edge"),
            node_refs: vec![task.to_string()],
            edge_refs: vec![(task.to_string(), task.to_string())],
            retryable: true,
        },
        DagError::DuplicateEdge { from, to } => Rejection {
            code: "DUPLICATE_EDGE",
            message: format!("edge {from} -> {to} is declared more than once; keep one"),
            node_refs: vec![from.to_string(), to.to_string()],
            edge_refs: vec![(from.to_string(), to.to_string())],
            retryable: true,
        },
        DagError::UnknownNode(task) => Rejection {
            code: "UNKNOWN_NODE",
            message: format!(
                "edge target {task} is not a node of this plan; add it as a node or fix the edge"
            ),
            node_refs: vec![task.to_string()],
            edge_refs: Vec::new(),
            retryable: true,
        },
        DagError::MissingDependency { from, to } => Rejection {
            code: "MISSING_PRODUCER",
            message: format!(
                "task {to} requires {from}, but {from} is not a node of this plan; add {from}, \
                 drop the edge, or mark the edge optional"
            ),
            node_refs: vec![from.to_string(), to.to_string()],
            edge_refs: vec![(from.to_string(), to.to_string())],
            retryable: true,
        },
        DagError::Cycle(members) => Rejection {
            code: "CYCLE",
            message: format!(
                "these tasks form a dependency loop: {}; break one of those edges",
                members
                    .iter()
                    .map(TaskId::to_string)
                    .collect::<Vec<String>>()
                    .join(" -> ")
            ),
            node_refs: members.iter().map(TaskId::to_string).collect(),
            edge_refs: members
                .iter()
                .zip(members.iter().cycle().skip(1))
                .map(|(from, to)| (from.to_string(), to.to_string()))
                .collect(),
            retryable: true,
        },
        DagError::ParentUnknown { task, parent } => Rejection {
            code: "UNKNOWN_PARENT",
            message: format!("task {task} names parent {parent}, which is not a node of this plan"),
            node_refs: vec![task.to_string(), parent.to_string()],
            edge_refs: Vec::new(),
            retryable: true,
        },
        DagError::ParentCycle { task } => Rejection {
            code: "PARENT_CYCLE",
            message: format!("the parent chain of {task} loops back on itself"),
            node_refs: vec![task.to_string()],
            edge_refs: Vec::new(),
            retryable: true,
        },
        DagError::DepthOverflow { task, depth, max } => Rejection {
            code: "PLAN_DEPTH_OVERFLOW",
            message: format!(
                "task {task} sits at plan depth {depth} and the maximum for this agent is \
                 {max}; split the chain into two plans"
            ),
            node_refs: vec![task.to_string()],
            edge_refs: Vec::new(),
            retryable: true,
        },
    }
}

/// The proposed graph, after the model's strings became `TaskId`s.
#[derive(Debug)]
struct Plan {
    nodes: Vec<TaskNode>,
    edges: Vec<TaskEdge>,
}

fn parse_plan(arguments: &Value) -> Result<Plan, Vec<Rejection>> {
    let mut rejections = Vec::new();

    let mut nodes = Vec::new();
    for entry in entries(arguments, "nodes") {
        let raw = string(entry, "task_id").unwrap_or_default();
        let task_id = match TaskId::new(raw.as_str()) {
            Ok(id) => id,
            Err(error) => {
                rejections.push(bad_id(raw.clone(), &format!("task_id {raw:?} ({error})")));
                continue;
            }
        };
        let mut node = TaskNode::new(task_id);
        if let Some(parent) = string(entry, "parent") {
            match TaskId::new(parent.as_str()) {
                Ok(parent) => node = node.with_parent(parent),
                Err(error) => {
                    rejections.push(bad_id(
                        parent.clone(),
                        &format!("the parent of {raw}, {parent:?} ({error})"),
                    ));
                    continue;
                }
            }
        }
        if entry.get("optional").and_then(Value::as_bool) == Some(true) {
            node = node.optional();
        }
        nodes.push(node);
    }

    let mut edges = Vec::new();
    for entry in entries(arguments, "edges") {
        let from = match edge_endpoint(entry, "from") {
            Ok(id) => id,
            Err(rejection) => {
                rejections.push(rejection);
                continue;
            }
        };
        let to = match edge_endpoint(entry, "to") {
            Ok(id) => id,
            Err(rejection) => {
                rejections.push(rejection);
                continue;
            }
        };
        let optional = entry.get("optional").and_then(Value::as_bool) == Some(true);
        // The artifact contracts are persistence content and the persistence
        // milestone owns them. Until then an edge is named after the hop it
        // carries and inherits the edge's own optionality.
        let name = format!("{from}->{to}");
        let contract = || OutputContract {
            name: name.clone(),
            kind: "text".to_string(),
            required: !optional,
        };
        edges.push(TaskEdge {
            from,
            to,
            optional,
            output: contract(),
            input: contract(),
        });
    }

    if rejections.is_empty() {
        Ok(Plan { nodes, edges })
    } else {
        Err(rejections)
    }
}

fn bad_id(ref_name: String, detail: &str) -> Rejection {
    Rejection {
        code: INVALID_TASK_ID,
        message: format!(
            "{detail} is not a task id; ids start with \"tsk_\" and then contain only letters, \
             digits, \"_\" or \"-\""
        ),
        node_refs: vec![ref_name],
        edge_refs: Vec::new(),
        retryable: true,
    }
}

fn edge_endpoint(entry: &Value, field: &str) -> Result<TaskId, Rejection> {
    let raw = string(entry, field).unwrap_or_default();
    TaskId::new(raw.as_str())
        .map_err(|error| bad_id(raw.clone(), &format!("edge {field} {raw:?} ({error})")))
}

fn entries<'a>(arguments: &'a Value, field: &str) -> impl Iterator<Item = &'a Value> {
    arguments
        .get(field)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter(|entry| entry.is_object())
}

fn string(entry: &Value, field: &str) -> Option<String> {
    entry.get(field).and_then(Value::as_str).map(str::to_string)
}

/// Deterministic id of a plan: a hash of the canonical plan, so the same plan
/// always names itself and a rejected one can be corrected with a targeted edit
/// instead of a full re-emission.
///
/// **Not durable.** Nothing is stored in this milestone, so the id is recomputed
/// from the plan rather than read back from a row; the persistence milestone
/// keeps the same derivation and makes it authoritative.
fn plan_id(plan: &Plan) -> String {
    let canonical = json!({
        "nodes": plan
            .nodes
            .iter()
            .map(|node| json!({
                "task_id": node.task_id.as_str(),
                "parent": node.parent_id.as_ref().map(|parent| parent.as_str()),
                "optional": node.optional,
            }))
            .collect::<Vec<Value>>(),
        "edges": plan
            .edges
            .iter()
            .map(|edge| json!({
                "from": edge.from.as_str(),
                "to": edge.to.as_str(),
                "optional": edge.optional,
            }))
            .collect::<Vec<Value>>(),
    });
    // Unreachable: `canonical` is a JSON object this function just built, and
    // an object is the only shape `arguments_hash` rejects.
    let hash = arguments_hash(&canonical).unwrap_or_default();
    format!("pln_{}", &hash[..16.min(hash.len())])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn task(id: &str) -> TaskId {
        TaskId::new(id).unwrap()
    }

    fn edge(from: &str, to: &str, optional: bool) -> TaskEdge {
        let contract = || OutputContract {
            name: format!("{from}->{to}"),
            kind: "text".to_string(),
            required: !optional,
        };
        TaskEdge {
            from: task(from),
            to: task(to),
            optional,
            output: contract(),
            input: contract(),
        }
    }

    fn nodes_description(depth: u32) -> String {
        let tool = roster(depth).remove(0);
        let description = &tool.definition().input_schema["properties"]["nodes"];
        description["description"].as_str().unwrap().to_string()
    }

    /// One distinct code per `DagError` variant, none shared, all repairable.
    /// The count is the assertion that matters: a new variant added to
    /// `DagError` without a code here fails this test.
    #[test]
    fn every_dag_error_maps_to_its_own_repairable_code() {
        let cases = [
            (
                DagError::TooManyNodes { count: 65, max: 64 },
                "PLAN_TOO_MANY_NODES",
            ),
            (DagError::DuplicateNode(task("tsk_a")), "DUPLICATE_NODE"),
            (DagError::SelfEdge(task("tsk_a")), "SELF_EDGE"),
            (
                DagError::DuplicateEdge {
                    from: task("tsk_a"),
                    to: task("tsk_b"),
                },
                "DUPLICATE_EDGE",
            ),
            (DagError::UnknownNode(task("tsk_a")), "UNKNOWN_NODE"),
            (
                DagError::MissingDependency {
                    from: task("tsk_a"),
                    to: task("tsk_b"),
                },
                "MISSING_PRODUCER",
            ),
            (DagError::Cycle(vec![task("tsk_a"), task("tsk_b")]), "CYCLE"),
            (
                DagError::ParentUnknown {
                    task: task("tsk_a"),
                    parent: task("tsk_b"),
                },
                "UNKNOWN_PARENT",
            ),
            (
                DagError::ParentCycle {
                    task: task("tsk_a"),
                },
                "PARENT_CYCLE",
            ),
            (
                DagError::DepthOverflow {
                    task: task("tsk_a"),
                    depth: 3,
                    max: 2,
                },
                "PLAN_DEPTH_OVERFLOW",
            ),
        ];
        assert_eq!(cases.len(), 10, "a DagError variant is unmapped here");
        let mut codes: Vec<&str> = cases
            .iter()
            .map(|(error, code)| {
                let rejection = rejection_of(error);
                assert_eq!(rejection.code, *code, "wrong code for {error:?}");
                assert!(rejection.retryable, "{code} must stay repairable");
                assert!(!rejection.message.is_empty(), "{code} needs a reason");
                *code
            })
            .collect();
        codes.sort_unstable();
        let mapped = codes.len();
        codes.dedup();
        assert_eq!(codes.len(), mapped, "two variants share one code");
    }

    /// The two guard layers read one predicate, and the budget shrinks with the
    /// host depth. A copied depth would make every branch agree and this fail.
    #[test]
    fn the_depth_budget_shrinks_instead_of_being_copied() {
        assert!(available_at(0));
        assert!(available_at(1));
        assert!(!available_at(MAX_DELEGATION_DEPTH));
        assert!(!available_at(MAX_DELEGATION_DEPTH + 1));
        assert_eq!(child_depth(0), Some(1));
        assert_eq!(child_depth(1), Some(2));
        assert_eq!(child_depth(MAX_DELEGATION_DEPTH), None);
        // The plan's own root is a sub-agent, so its budget starts one level
        // down: one more level for the root, none for its child.
        assert_eq!(plan_max_depth(0), MAX_DELEGATION_DEPTH - 1);
        assert_eq!(plan_max_depth(1), 0);
        assert_eq!(plan_max_depth(MAX_DELEGATION_DEPTH), 0);
    }

    #[test]
    fn an_over_cap_roster_publishes_nothing() {
        assert_eq!(roster(ROOT_DEPTH).len(), 1);
        assert!(roster(MAX_DELEGATION_DEPTH).is_empty());
        assert!(roster(MAX_DELEGATION_DEPTH + 7).is_empty());
    }

    /// The model is told the budget it actually has, not the constant.
    #[test]
    fn the_published_description_names_the_agents_own_budget() {
        let root = roster(ROOT_DEPTH).remove(0);
        let nested = roster(1).remove(0);
        let root_description = root.definition().description.clone();
        let nested_description = nested.definition().description.clone();
        assert!(
            root_description.contains("at depth 1"),
            "{root_description}"
        );
        assert!(
            nested_description.contains("at depth 2"),
            "{nested_description}"
        );
        let root_nodes = nodes_description(0);
        let nested_nodes = nodes_description(1);
        assert!(root_nodes.contains("at most 1 level(s)"), "{root_nodes}");
        assert!(
            nested_nodes.contains("at most 0 level(s)"),
            "{nested_nodes}"
        );
        assert!(root_nodes.contains("64"), "the node limit is documented");
        assert!(root_nodes.contains("PLAN_TOO_MANY_NODES"));
    }

    /// The node ceiling is not a schema keyword, so the tool itself must see the
    /// oversize plan and refuse it as a value.
    #[test]
    fn the_node_ceiling_is_not_spelled_in_the_input_schema() {
        let tool = roster(ROOT_DEPTH).remove(0);
        let nodes = &tool.definition().input_schema["properties"]["nodes"];
        assert!(
            nodes.get("maxItems").is_none(),
            "maxItems would reject the plan as an error instead of a value"
        );
    }

    #[test]
    fn a_malformed_task_id_is_a_finding_not_a_panic() {
        let errors = parse_plan(&json!({"nodes": [{"task_id": "node_a", "goal": "g"}]}))
            .expect_err("a bare id carries no tsk_ prefix");
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].code, INVALID_TASK_ID);
        assert_eq!(errors[0].node_refs, vec!["node_a".to_string()]);
        assert!(errors[0].message.contains("tsk_"));
    }

    #[test]
    fn the_plan_id_ignores_spelling_and_not_the_graph() {
        let spelled_one_way = parse_plan(&json!({
            "nodes": [{"task_id": "tsk_a", "goal": "g"}, {"task_id": "tsk_b", "goal": "g"}],
            "edges": [{"from": "tsk_a", "to": "tsk_b"}]
        }))
        .expect("valid plan");
        let spelled_another_way = parse_plan(&json!({
            "nodes": [{"task_id": "tsk_a", "goal": "g"}, {"task_id": "tsk_b", "goal": "g"}],
            "edges": [{"optional": false, "to": "tsk_b", "from": "tsk_a"}]
        }))
        .expect("valid plan");
        assert_eq!(plan_id(&spelled_one_way), plan_id(&spelled_another_way));
        assert!(plan_id(&spelled_one_way).starts_with("pln_"));

        let reversed = Plan {
            nodes: spelled_one_way.nodes.clone(),
            edges: vec![edge("tsk_b", "tsk_a", false)],
        };
        assert_ne!(
            plan_id(&spelled_one_way),
            plan_id(&reversed),
            "a different graph must not claim the same id"
        );
    }

    /// The zeroclaw bug shipped a depth field that was copied instead of
    /// incremented, which made `depth >= max_depth` inert. Pin the increment.
    #[test]
    fn the_depth_increment_is_arithmetic_not_a_copy() {
        let mut depth = ROOT_DEPTH;
        let mut hops = 0;
        while let Some(child) = child_depth(depth) {
            assert_eq!(child, depth + 1);
            depth = child;
            hops += 1;
        }
        assert_eq!(hops, MAX_DELEGATION_DEPTH as usize);
        assert_eq!(depth, MAX_DELEGATION_DEPTH);
    }
}
