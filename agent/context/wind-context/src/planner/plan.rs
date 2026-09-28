//! P18.3 need scoring and the retrieval plan.
//!
//! The planner never answers "use level L2". It answers *what to fetch*:
//!
//! ```text
//! RetrievalPlan { primary, supporting, verification, targets, depth, budget }
//! ```
//!
//! Level mix follows the agent phase (P18.7) and high-risk mutations force
//! targeted L1 verification (P18.2).

use crate::agent_phase::AgentPhase;
use crate::evidence::Authority;
use crate::planner::intent::TaskIntent;
use crate::planner::risk::RiskProfile;
use crate::planner::scope::ScopeLevel;
use crate::planner::task::TaskAnalysis;

/// What a plan target names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TargetKind {
    /// One symbol definition.
    Symbol,
    /// One file.
    File,
    /// One module directory inside a capability.
    Subsystem,
    /// One capability area.
    Capability,
    /// One documentation file.
    Document,
}

impl TargetKind {
    pub const fn rank(self) -> u8 {
        match self {
            Self::Symbol => 4,
            Self::File => 3,
            Self::Subsystem => 2,
            Self::Capability => 1,
            Self::Document => 0,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Symbol => "symbol",
            Self::File => "file",
            Self::Subsystem => "subsystem",
            Self::Capability => "capability",
            Self::Document => "document",
        }
    }
}

/// One concrete entity to retrieve. `score` is the deterministic routing
/// score; ties break by kind rank then value.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanTarget {
    pub kind: TargetKind,
    pub value: String,
    pub area: Option<String>,
    /// Why this target was selected (responsibility label, symbol match, ...).
    pub reason: String,
    pub score: f64,
}

/// One level the context should fetch, with the reason it was requested.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetrievalNeed {
    pub level: Authority,
    pub reason: String,
}

/// One deterministic verification the plan demands (P18.2/P20).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationNeed {
    pub level: Authority,
    /// File or symbol the verification must cover.
    pub target: String,
    /// True when the task may not complete without this verification.
    pub mandatory: bool,
    pub reason: String,
}

/// Token budget split guidance (P19 refines the actual packing).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlannerBudget {
    pub primary_targets: u32,
    pub supporting_targets: u32,
    pub max_files: u32,
    pub max_symbols: u32,
}

impl PlannerBudget {
    fn for_scope(scope: ScopeLevel) -> Self {
        let (files, symbols) = match scope {
            ScopeLevel::Symbol | ScopeLevel::File => (6, 12),
            ScopeLevel::Component => (10, 20),
            ScopeLevel::Subsystem => (16, 32),
            ScopeLevel::CrossSystem => (24, 48),
        };
        Self {
            primary_targets: files,
            supporting_targets: files / 2,
            max_files: files,
            max_symbols: symbols,
        }
    }
}

/// What triggered this planning pass (P18.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PlanRequest {
    pub phase: AgentPhase,
    /// The previous attempt failed: expand relations (L2).
    pub failure: bool,
    /// An architecture assumption was contradicted: refresh L3.
    pub architectural_surprise: bool,
}

/// P18.3: the deterministic retrieval plan.
#[derive(Debug, Clone, PartialEq)]
pub struct RetrievalPlan {
    pub task: String,
    pub intent: TaskIntent,
    pub scope: ScopeLevel,
    pub risk: RiskProfile,
    pub primary: Vec<RetrievalNeed>,
    pub supporting: Vec<RetrievalNeed>,
    pub verification: Vec<VerificationNeed>,
    pub targets: Vec<PlanTarget>,
    pub depth: u32,
    pub budget: PlannerBudget,
}

/// P18.7: the fixed level mix per agent phase.
fn base_mix(phase: AgentPhase) -> (Vec<Authority>, Vec<Authority>) {
    match phase {
        AgentPhase::Understand | AgentPhase::Plan => {
            (vec![Authority::L3, Authority::L2], vec![Authority::L1])
        }
        AgentPhase::Implement => (vec![Authority::L2, Authority::L1], vec![Authority::L3]),
        AgentPhase::Verify => (vec![Authority::L1, Authority::L2], vec![Authority::L3]),
        AgentPhase::Repair => (vec![Authority::L1, Authority::L2], vec![Authority::L3]),
    }
}

/// P18.3/P18.7: build the retrieval plan from the task analysis.
pub fn build_plan(analysis: &TaskAnalysis, request: PlanRequest) -> RetrievalPlan {
    let (primary_levels, supporting_levels) = base_mix(request.phase);
    let mut primary: Vec<RetrievalNeed> = primary_levels
        .into_iter()
        .map(|level| RetrievalNeed {
            level,
            reason: format!("{} phase mix", request.phase.as_str()),
        })
        .collect();
    let supporting: Vec<RetrievalNeed> = supporting_levels
        .into_iter()
        .map(|level| RetrievalNeed {
            level,
            reason: format!("{} phase supporting mix", request.phase.as_str()),
        })
        .collect();

    if request.failure {
        // Every phase mix already carries L2, so a failure never adds a level:
        // it records *why* L2 stays. Pushing a second L2 instead would make
        // `primary` a tally rather than the level mix it claims to be.
        match primary.iter_mut().find(|need| need.level == Authority::L2) {
            Some(need) => {
                need.reason = format!("{}; previous attempt failed: expand relations", need.reason);
            }
            None => primary.push(RetrievalNeed {
                level: Authority::L2,
                reason: "previous attempt failed: expand relations".to_string(),
            }),
        }
    }
    if request.architectural_surprise {
        primary.insert(
            0,
            RetrievalNeed {
                level: Authority::L3,
                reason: "architectural surprise: refresh L3".to_string(),
            },
        );
    }

    let mut verification = Vec::new();
    if analysis.risk.requires_l1_verification() {
        for target in primary_verification_targets(analysis) {
            verification.push(VerificationNeed {
                level: Authority::L1,
                target,
                mandatory: true,
                reason: "high-risk mutation requires targeted L1 verification".to_string(),
            });
        }
    }

    let mut depth = analysis.scope.depth();
    if request.failure {
        depth = depth.saturating_add(1);
    }

    RetrievalPlan {
        task: analysis.task.clone(),
        intent: analysis.intent,
        scope: analysis.scope,
        risk: analysis.risk,
        primary,
        supporting,
        verification,
        targets: analysis.targets.clone(),
        depth,
        budget: PlannerBudget::for_scope(analysis.scope),
    }
}

fn primary_verification_targets(analysis: &TaskAnalysis) -> Vec<String> {
    let mut targets: Vec<String> = analysis
        .targets
        .iter()
        .filter(|target| {
            target.kind == TargetKind::File
                || target.kind == TargetKind::Symbol
                || target.kind == TargetKind::Subsystem
        })
        .map(|target| target.value.clone())
        .collect();
    targets.dedup();
    if targets.is_empty() {
        if let Some(area) = analysis.primary_capability() {
            targets.push(area.to_string());
        }
    }
    targets
}

#[cfg(test)]
mod tests {
    use super::*;

    fn analysis(scope: ScopeLevel, risk: RiskProfile) -> TaskAnalysis {
        TaskAnalysis {
            task: "fix a bug".to_string(),
            intent: TaskIntent::Fix,
            scope,
            risk,
            matches: Vec::new(),
            targets: vec![PlanTarget {
                kind: TargetKind::File,
                value: "src/lib.rs".to_string(),
                area: Some("core/agent".to_string()),
                reason: "responsibility".to_string(),
                score: 1.0,
            }],
            unresolved_tokens: Vec::new(),
        }
    }

    #[test]
    fn phase_mix_follows_the_state_machine() {
        let understand = build_plan(
            &analysis(ScopeLevel::File, RiskProfile::low()),
            PlanRequest {
                phase: AgentPhase::Understand,
                ..PlanRequest::default()
            },
        );
        assert_eq!(understand.primary[0].level, Authority::L3);
        assert_eq!(understand.primary[1].level, Authority::L2);

        let implement = build_plan(
            &analysis(ScopeLevel::File, RiskProfile::low()),
            PlanRequest {
                phase: AgentPhase::Implement,
                ..PlanRequest::default()
            },
        );
        assert_eq!(
            implement.primary,
            vec![
                RetrievalNeed {
                    level: Authority::L2,
                    reason: "IMPLEMENT phase mix".to_string(),
                },
                RetrievalNeed {
                    level: Authority::L1,
                    reason: "IMPLEMENT phase mix".to_string(),
                },
            ]
        );
    }

    #[test]
    fn failure_expands_relations_and_surprise_refreshes_architecture() {
        let mut risk = RiskProfile::low();
        risk.concurrency = crate::planner::risk::RiskLevel::High;
        let plan = build_plan(
            &analysis(ScopeLevel::Subsystem, risk),
            PlanRequest {
                phase: AgentPhase::Repair,
                failure: true,
                architectural_surprise: true,
            },
        );
        assert_eq!(plan.primary[0].level, Authority::L3);
        assert!(plan
            .primary
            .iter()
            .any(|need| need.reason.contains("failed")));
        assert!(plan.risk.requires_l1_verification());
        assert!(
            !plan.verification.is_empty(),
            "high risk needs L1 verification"
        );
        assert!(plan.verification.iter().all(|need| need.mandatory));
        assert_eq!(plan.depth, ScopeLevel::Subsystem.depth() + 1);
    }

    #[test]
    fn low_risk_needs_no_forced_verification() {
        let plan = build_plan(
            &analysis(ScopeLevel::File, RiskProfile::low()),
            PlanRequest::default(),
        );
        assert!(plan.verification.is_empty());
        assert_eq!(plan.budget.max_files, 6);
    }

    /// `primary` is a level mix, not a tally: a replan after a failure must
    /// not list the same authority twice. Every phase mix already contains
    /// L2, so the failure signal has to be recorded on the existing need.
    #[test]
    fn a_failed_replan_never_duplicates_an_authority_level() {
        for phase in AgentPhase::ALL {
            let plan = build_plan(
                &analysis(ScopeLevel::File, RiskProfile::low()),
                PlanRequest {
                    phase,
                    failure: true,
                    architectural_surprise: false,
                },
            );
            let mut levels: Vec<Authority> = plan.primary.iter().map(|need| need.level).collect();
            let before = levels.len();
            levels.sort();
            levels.dedup();
            assert_eq!(
                levels.len(),
                before,
                "{phase} replan duplicates a level: {:?}",
                plan.primary
            );
            assert_eq!(
                plan.primary
                    .iter()
                    .filter(|need| need.reason.contains("failed"))
                    .count(),
                1,
                "{phase} must record the failure exactly once: {:?}",
                plan.primary
            );
        }
    }
}
