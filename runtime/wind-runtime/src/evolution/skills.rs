//! Successful trajectory to a staged skill candidate (WP12).
//!
//! A successful tool-call flow is only a *candidate*. [`generate_skill_candidate`]
//! derives a complete manifest (identity, tools, minimum permissions,
//! verification cases) and a SHA-256 content hash, and [`SkillStagingArea`]
//! parks it in `AwaitingVerification`. A staged candidate is never activated on
//! the host here; isolated execution and independent verification happen later.

use std::collections::BTreeMap;

use serde::Serialize;

use wind_evolution::digest::sha256_hex;
use wind_kernel::string_enum;
use wind_skills::manifest::{
    ResourceLimits, SkillManifest, ToolRequirement, VerificationSpec, SKILL_SCHEMA_VERSION,
};

use wind_memory::lessons::LessonScope;

/// Whether the captured flow ended successfully.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrajectoryOutcome {
    Success,
    Failure,
}

/// One observed tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrajectoryStep {
    pub tool: String,
    pub arguments_digest: String,
    pub succeeded: bool,
    pub observation: String,
}

impl TrajectoryStep {
    pub fn new(
        tool: impl Into<String>,
        arguments_digest: impl Into<String>,
        succeeded: bool,
    ) -> Self {
        Self {
            tool: tool.into(),
            arguments_digest: arguments_digest.into(),
            succeeded,
            observation: String::new(),
        }
    }

    pub fn with_observation(mut self, observation: impl Into<String>) -> Self {
        self.observation = observation.into();
        self
    }
}

/// A captured sequence of tool calls from one run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trajectory {
    pub trajectory_id: String,
    pub run_id: String,
    pub scope: LessonScope,
    pub steps: Vec<TrajectoryStep>,
    pub outcome: TrajectoryOutcome,
}

impl Trajectory {
    pub fn new(
        trajectory_id: impl Into<String>,
        run_id: impl Into<String>,
        scope: LessonScope,
        steps: Vec<TrajectoryStep>,
    ) -> Self {
        Self {
            trajectory_id: trajectory_id.into(),
            run_id: run_id.into(),
            scope,
            steps,
            outcome: TrajectoryOutcome::Success,
        }
    }

    pub fn with_outcome(mut self, outcome: TrajectoryOutcome) -> Self {
        self.outcome = outcome;
        self
    }

    fn tools(&self) -> Vec<String> {
        let mut tools: Vec<String> = Vec::new();
        for step in &self.steps {
            if !tools.contains(&step.tool) {
                tools.push(step.tool.clone());
            }
        }
        tools
    }
}

/// Positive and negative verification cases bound to a candidate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VerificationCases {
    pub positive: Vec<String>,
    pub negative: Vec<String>,
}

string_enum!(
    /// Where a generated candidate stands in the sandbox.
    SkillStagingState {
        AwaitingVerification => "AWAITING_VERIFICATION",
        Verified => "VERIFIED",
        Rejected => "REJECTED",
    }
);

/// A generated skill package that has not been trusted or activated.
#[derive(Debug, Clone, PartialEq)]
pub struct SkillCandidate {
    pub candidate_id: String,
    pub manifest: SkillManifest,
    pub verification: VerificationCases,
    /// SHA-256 of the manifest plus its verification cases.
    pub content_hash: String,
    pub state: SkillStagingState,
    /// Invariant: a generated candidate is only ever staged in a sandbox.
    pub sandbox_only: bool,
}

impl SkillCandidate {
    pub fn is_awaiting_verification(&self) -> bool {
        self.state == SkillStagingState::AwaitingVerification
    }
}

/// Why a trajectory cannot become a skill.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SkillCandidateError {
    #[error("trajectory {0} did not succeed; only a successful flow becomes a skill")]
    TrajectoryNotSuccessful(String),
    #[error("trajectory {0} has no tool steps")]
    EmptyTrajectory(String),
    #[error("generated manifest is invalid: {0}")]
    InvalidManifest(String),
}

/// Skill ids derived from a trajectory are clean, lowercase and unique.
fn candidate_id(trajectory_id: &str) -> String {
    let slug: String = trajectory_id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let slug = slug.trim_matches('-').to_string();
    if slug.is_empty() {
        "learned-trajectory".to_string()
    } else {
        format!("learned-{slug}")
    }
}

fn is_mutating(tool: &str) -> bool {
    const MARKERS: &[&str] = &[
        "write", "mutate", "delete", "remove", "exec", "run", "send", "publish", "apply",
        "install", "create", "update", "push", "commit",
    ];
    let tool = tool.to_ascii_lowercase();
    MARKERS.iter().any(|marker| tool.contains(marker))
}

#[derive(Serialize)]
struct CandidateContent<'a> {
    manifest: &'a SkillManifest,
    verification: &'a VerificationCases,
}

fn content_hash(manifest: &SkillManifest, verification: &VerificationCases) -> String {
    let content = CandidateContent {
        manifest,
        verification,
    };
    let bytes = serde_json::to_vec(&content).unwrap_or_default();
    sha256_hex(&bytes)
}

/// Derive a staged [`SkillCandidate`] from a successful trajectory.
pub fn generate_skill_candidate(
    trajectory: &Trajectory,
) -> Result<SkillCandidate, SkillCandidateError> {
    if trajectory.outcome != TrajectoryOutcome::Success {
        return Err(SkillCandidateError::TrajectoryNotSuccessful(
            trajectory.trajectory_id.clone(),
        ));
    }
    if trajectory.steps.is_empty() {
        return Err(SkillCandidateError::EmptyTrajectory(
            trajectory.trajectory_id.clone(),
        ));
    }

    let tools = trajectory.tools();
    let id = candidate_id(&trajectory.trajectory_id);
    let description = format!(
        "learned skill from trajectory {}: {}",
        trajectory.trajectory_id,
        tools.join(" -> ")
    );
    let verification = VerificationCases {
        positive: trajectory
            .steps
            .iter()
            .enumerate()
            .map(|(index, step)| format!("step-{index}-{}", step.tool))
            .chain(std::iter::once(format!(
                "trajectory-{}-replays-successfully",
                trajectory.trajectory_id
            )))
            .collect(),
        negative: vec![
            "unauthorized-tool-is-rejected".to_string(),
            "missing-precondition-fails-closed".to_string(),
        ],
    };
    let manifest = SkillManifest {
        schema_version: SKILL_SCHEMA_VERSION,
        id: id.clone(),
        version: "1.0.0".to_string(),
        description,
        triggers: {
            let mut triggers = tools.clone();
            triggers.push(id.clone());
            triggers
        },
        input_schema: serde_json::json!({"type": "object", "properties": {}}),
        output_schema: serde_json::json!({"type": "object", "properties": {}}),
        required_tools: tools
            .iter()
            .map(|tool| ToolRequirement::new(tool.clone(), 1))
            .collect(),
        permissions: tools
            .iter()
            .filter(|tool| is_mutating(tool))
            .cloned()
            .collect(),
        supported_app_versions: vec![],
        dependencies: vec![],
        verification: VerificationSpec {
            fixture: format!("{id}_fixture"),
            positive_cases: verification.positive.clone(),
            negative_cases: verification.negative.clone(),
        },
        failure_modes: vec![
            "a required tool is missing".to_string(),
            "a permission is not granted".to_string(),
        ],
        resource_limits: ResourceLimits::default(),
    };
    manifest
        .validate()
        .map_err(|error| SkillCandidateError::InvalidManifest(error.to_string()))?;

    let candidate = SkillCandidate {
        candidate_id: id,
        content_hash: content_hash(&manifest, &verification),
        manifest,
        verification,
        state: SkillStagingState::AwaitingVerification,
        sandbox_only: true,
    };
    Ok(candidate)
}

/// The isolated staging area for generated candidates.
#[derive(Debug, Clone, Default)]
pub struct SkillStagingArea {
    staged: BTreeMap<String, SkillCandidate>,
    active_on_host: Vec<String>,
}

impl SkillStagingArea {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.staged.len()
    }

    pub fn is_empty(&self) -> bool {
        self.staged.is_empty()
    }

    /// Park a candidate in the sandbox. It is never activated on the host.
    pub fn stage(&mut self, candidate: SkillCandidate) -> &SkillCandidate {
        let id = candidate.candidate_id.clone();
        self.staged.insert(id.clone(), candidate);
        self.staged.get(&id).expect("just inserted")
    }

    pub fn get(&self, candidate_id: &str) -> Option<&SkillCandidate> {
        self.staged.get(candidate_id)
    }

    /// Record an independent verification result; the candidate still does not
    /// run on the host.
    pub fn record_verification(&mut self, candidate_id: &str, passed: bool) -> bool {
        match self.staged.get_mut(candidate_id) {
            Some(candidate) => {
                candidate.state = if passed {
                    SkillStagingState::Verified
                } else {
                    SkillStagingState::Rejected
                };
                true
            }
            None => false,
        }
    }

    pub fn awaiting_verification(&self) -> Vec<&SkillCandidate> {
        self.staged
            .values()
            .filter(|candidate| candidate.is_awaiting_verification())
            .collect()
    }

    /// The candidates that are actually active on the host. Always empty until a
    /// separate promotion authority acts.
    pub fn active_on_host(&self) -> &[String] {
        &self.active_on_host
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trajectory() -> Trajectory {
        Trajectory::new(
            "session-42",
            "run-7",
            LessonScope::project("demo"),
            vec![
                TrajectoryStep::new("repo.read", "sha256:read", true),
                TrajectoryStep::new("code.apply", "sha256:apply", true),
            ],
        )
    }

    #[test]
    fn a_successful_trajectory_yields_a_staged_candidate() {
        let candidate = generate_skill_candidate(&trajectory()).unwrap();
        assert!(candidate.manifest.validate().is_ok());
        assert!(candidate.content_hash.starts_with("sha256:"));
        assert_eq!(candidate.state, SkillStagingState::AwaitingVerification);
        assert!(candidate.sandbox_only);
        assert_eq!(candidate.manifest.required_tools.len(), 2);
        assert_eq!(
            candidate.manifest.permissions,
            vec!["code.apply".to_string()]
        );
        assert!(!candidate.verification.negative.is_empty());
    }

    #[test]
    fn staging_never_activates_on_the_host() {
        let candidate = generate_skill_candidate(&trajectory()).unwrap();
        let id = candidate.candidate_id.clone();
        let mut staging = SkillStagingArea::new();
        staging.stage(candidate);
        assert_eq!(staging.awaiting_verification().len(), 1);
        assert!(staging.active_on_host().is_empty());
        assert_eq!(
            staging.get(&id).unwrap().state,
            SkillStagingState::AwaitingVerification
        );
    }

    #[test]
    fn a_failed_or_empty_trajectory_is_refused() {
        let failed = trajectory().with_outcome(TrajectoryOutcome::Failure);
        assert!(matches!(
            generate_skill_candidate(&failed),
            Err(SkillCandidateError::TrajectoryNotSuccessful(_))
        ));
        let empty = Trajectory::new("t", "r", LessonScope::project("demo"), vec![]);
        assert!(matches!(
            generate_skill_candidate(&empty),
            Err(SkillCandidateError::EmptyTrajectory(_))
        ));
    }
}
