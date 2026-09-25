//! P18.1 task analyzer: turn the task text and the L3 architecture into a
//! deterministic task analysis (intent, scope, risk, ranked capabilities,
//! retrieval targets).
//!
//! The analyzer never sees raw L1/L2/L3 and never calls a model: the adapter
//! hands it an [`ArchitectureModel`] derived from the index.

use crate::agent_phase::AgentPhase;
use crate::planner::architecture::{routing_tokens, tokens, ArchitectureModel, CapabilityMatch};
use crate::planner::intent::{classify_intent, TaskIntent};
use crate::planner::plan::{PlanTarget, TargetKind};
use crate::planner::risk::{derive_risk, RiskProfile, RiskSignals};
use crate::planner::scope::{classify_scope, ScopeLevel, ScopeSignals};

/// One analysis request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRequest {
    /// Natural-language task description.
    pub task: String,
    /// Phase the agent is in when it asks (P18.7 mix).
    pub agent_state: AgentPhase,
}

impl TaskRequest {
    pub fn new(task: impl Into<String>) -> Self {
        Self {
            task: task.into(),
            agent_state: AgentPhase::Understand,
        }
    }

    pub fn with_state(mut self, agent_state: AgentPhase) -> Self {
        self.agent_state = agent_state;
        self
    }
}

/// P18.1: the deterministic analysis of one task.
#[derive(Debug, Clone, PartialEq)]
pub struct TaskAnalysis {
    pub task: String,
    pub intent: TaskIntent,
    pub scope: ScopeLevel,
    pub risk: RiskProfile,
    /// Capability matches, strongest first; empty when nothing matched.
    pub matches: Vec<CapabilityMatch>,
    /// Retrieval targets, strongest first.
    pub targets: Vec<PlanTarget>,
    /// Task tokens the architecture does not know (open questions input).
    pub unresolved_tokens: Vec<String>,
}

impl TaskAnalysis {
    /// The strongest capability this task touches, when one was found.
    pub fn primary_capability(&self) -> Option<&str> {
        self.matches.first().map(|matched| matched.area.as_str())
    }

    /// Every matched capability, strongest first.
    pub fn capability_areas(&self) -> Vec<&str> {
        self.matches
            .iter()
            .map(|matched| matched.area.as_str())
            .collect()
    }
}

/// Upper bound on plan targets; the full ranking is deterministic but the
/// context pack (P19) never needs an unbounded list.
const MAX_TARGETS: usize = 24;

/// P18.1: analyze one task against the architecture model.
pub fn analyze(model: &ArchitectureModel, request: &TaskRequest) -> TaskAnalysis {
    let task_tokens = routing_tokens(&request.task);
    let intent = classify_intent(&tokens(&request.task));
    let matches = model.route(&request.task);

    let mut targets = Vec::new();
    for matched in matches.iter().take(3) {
        collect_capability_targets(model, matched, &task_tokens, &mut targets);
    }
    targets.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| b.kind.rank().cmp(&a.kind.rank()))
            .then_with(|| a.value.cmp(&b.value))
    });
    let mut seen = std::collections::BTreeSet::new();
    targets.retain(|target| seen.insert((target.kind, target.value.clone())));
    targets.truncate(MAX_TARGETS);

    let scope = classify_scope(scope_signals(&targets));
    let paths: Vec<String> = targets
        .iter()
        .filter(|target| matches!(target.kind, TargetKind::File | TargetKind::Subsystem))
        .map(|target| target.value.clone())
        .collect();
    let documentation_only = !targets.is_empty()
        && targets.iter().all(|target| {
            matches!(target.kind, TargetKind::Document | TargetKind::Capability)
                || target.value.ends_with(".md")
        });
    let risk = derive_risk(&RiskSignals {
        intent,
        scope,
        tokens: &task_tokens,
        paths: &paths,
        documentation_only,
    });

    let unresolved_tokens = task_tokens
        .iter()
        .filter(|token| !model.knows_token(token))
        .cloned()
        .collect();

    TaskAnalysis {
        task: request.task.clone(),
        intent,
        scope,
        risk,
        matches,
        targets,
        unresolved_tokens,
    }
}

fn collect_capability_targets(
    model: &ArchitectureModel,
    matched: &CapabilityMatch,
    task_tokens: &[String],
    targets: &mut Vec<PlanTarget>,
) {
    let Some(capability) = model.capability(&matched.area) else {
        return;
    };

    let mut produced = 0usize;
    for responsibility in &capability.responsibilities {
        let hits = token_hits(&responsibility.label, task_tokens);
        if hits == 0 {
            continue;
        }
        for target in &responsibility.targets {
            targets.push(PlanTarget {
                kind: if target.ends_with(".md") {
                    TargetKind::Document
                } else {
                    TargetKind::File
                },
                value: target.clone(),
                area: Some(capability.area.clone()),
                reason: format!("responsibility: {}", responsibility.label),
                score: matched.score + 4.0 * hits as f64,
            });
            produced += 1;
        }
    }

    for symbol in &capability.symbols {
        let hits = token_hits(&symbol.name, task_tokens);
        if hits == 0 {
            continue;
        }
        targets.push(PlanTarget {
            kind: TargetKind::Symbol,
            value: symbol.qualified_name.clone(),
            area: Some(capability.area.clone()),
            reason: format!("symbol: {}", symbol.name),
            score: matched.score + 2.0 * hits as f64,
        });
        targets.push(PlanTarget {
            kind: TargetKind::File,
            value: symbol.path.clone(),
            area: Some(capability.area.clone()),
            reason: format!("symbol location: {}", symbol.name),
            score: matched.score + 2.0 * hits as f64,
        });
        produced += 1;
    }

    for subsystem in &capability.subsystems {
        let hits = token_hits(&subsystem.path, task_tokens);
        if hits == 0 {
            continue;
        }
        targets.push(PlanTarget {
            kind: TargetKind::Subsystem,
            value: subsystem.path.clone(),
            area: Some(capability.area.clone()),
            reason: format!("subsystem: {}", subsystem.path),
            score: matched.score + hits as f64,
        });
        produced += 1;
    }

    if produced == 0 {
        targets.push(PlanTarget {
            kind: TargetKind::Capability,
            value: capability.area.clone(),
            area: Some(capability.area.clone()),
            reason: "capability boundary".to_string(),
            score: matched.score,
        });
    }
}

fn token_hits(text: &str, task_tokens: &[String]) -> usize {
    let text_tokens = tokens(text);
    task_tokens
        .iter()
        .filter(|token| text_tokens.contains(token))
        .count()
}

fn scope_signals(targets: &[PlanTarget]) -> ScopeSignals {
    let mut files = std::collections::BTreeSet::new();
    let mut components = std::collections::BTreeSet::new();
    let mut areas = std::collections::BTreeSet::new();
    let mut symbols = 0usize;
    for target in targets {
        if let Some(area) = &target.area {
            areas.insert(area.clone());
        }
        match target.kind {
            TargetKind::File => {
                files.insert(target.value.clone());
                if let Some((directory, _)) = target.value.rsplit_once('/') {
                    components.insert(directory.to_string());
                }
            }
            TargetKind::Subsystem => {
                components.insert(target.value.clone());
            }
            TargetKind::Symbol => symbols += 1,
            TargetKind::Capability | TargetKind::Document => {}
        }
    }
    ScopeSignals {
        symbols,
        files: files.len(),
        components: components.len(),
        areas: areas.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::planner::architecture::{ArchitectureFacts, FactFile, FactResponsibility};

    fn model() -> ArchitectureModel {
        let mut facts = ArchitectureFacts::new("ws");
        let mut agent = crate::planner::architecture::CapabilityFacts {
            package: "wind-agent".to_string(),
            area: "core/agent".to_string(),
            root: "core/agent/wind-agent".to_string(),
            dependencies: Vec::new(),
            imports: Vec::new(),
            calls: Vec::new(),
            modules: vec!["core/agent/wind-agent/src/completion".to_string()],
            files: vec![FactFile {
                path: "core/agent/wind-agent/src/completion/classifier.rs".to_string(),
                content_hash: "h".to_string(),
                test: false,
            }],
            symbols: Vec::new(),
            documents: vec![crate::planner::architecture::FactDocument {
                path: "core/agent/wind-agent/README.md".to_string(),
                headings: vec!["wind-agent".to_string()],
                responsibilities: vec![FactResponsibility {
                    label: "Completion classification".to_string(),
                    targets: vec!["core/agent/wind-agent/src/completion/classifier.rs".to_string()],
                }],
                invariants: Vec::new(),
            }],
            entry_points: vec!["core/agent/wind-agent/src/lib.rs".to_string()],
        };
        agent.files.push(FactFile {
            path: "core/agent/wind-agent/src/lib.rs".to_string(),
            content_hash: "h".to_string(),
            test: false,
        });
        facts.capabilities.push(agent);
        ArchitectureModel::derive(facts)
    }

    #[test]
    fn analysis_is_deterministic() {
        let model = model();
        let request = TaskRequest::new("fix completion classification");
        let first = analyze(&model, &request);
        let second = analyze(&model, &request);
        assert_eq!(first, second);
    }

    #[test]
    fn analysis_resolves_the_primary_capability_and_targets() {
        let analysis = analyze(&model(), &TaskRequest::new("fix completion classification"));
        assert_eq!(analysis.primary_capability(), Some("core/agent"));
        assert_eq!(analysis.intent, TaskIntent::Fix);
        assert!(
            analysis
                .targets
                .iter()
                .any(|target| target.value.contains("classifier.rs")),
            "the routing responsibility must resolve to its file: {:?}",
            analysis.targets
        );
        assert!(analysis.unresolved_tokens.is_empty());
    }

    #[test]
    fn unknown_words_are_reported_not_routed() {
        let analysis = analyze(&model(), &TaskRequest::new("refactor zzzunknown"));
        assert!(analysis
            .unresolved_tokens
            .contains(&"zzzunknown".to_string()));
    }
}
