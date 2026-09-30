//! Lesson lifecycle (WA08.P2).
//!
//! A [`Lesson`] is a scoped, versioned, sourced statement. It moves through
//! `Proposed -> Validated -> Active -> Deprecated -> Revoked` and only moves
//! when the evidence supports it: one success run is an observation, never a
//! universal rule; a failure taxonomy keeps the unknown explicit; correlation
//! is never promoted to causation.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::MemoryError;

wind_kernel::string_enum!(
    /// Lesson lifecycle status.
    LessonStatus {
        Proposed => "PROPOSED",
        Validated => "VALIDATED",
        Active => "ACTIVE",
        Deprecated => "DEPRECATED",
        Revoked => "REVOKED",
    }
);

impl LessonStatus {
    /// Only active lessons may be retrieved into context.
    pub const fn is_retrievable(self) -> bool {
        matches!(self, LessonStatus::Active)
    }
}

/// The scope a lesson belongs to. Every unset field means "no narrower claim".
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LessonScope {
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub app: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub channel: Option<String>,
}

impl LessonScope {
    pub fn global() -> Self {
        Self::default()
    }

    pub fn project(project: impl Into<String>) -> Self {
        Self {
            project: Some(project.into()),
            ..Self::default()
        }
    }

    /// A lesson is visible to `query` only when every scope axis it constrains
    /// agrees. This is what stops project A's lesson from leaking into B.
    pub fn matches(&self, query: &LessonScope) -> bool {
        matches_axis(&self.user, &query.user)
            && matches_axis(&self.project, &query.project)
            && matches_axis(&self.app, &query.app)
            && matches_axis(&self.version, &query.version)
            && matches_axis(&self.channel, &query.channel)
    }

    /// Canonical identity of the scope, used for logs and grouping.
    pub fn key(&self) -> String {
        let axis = |name: &str, value: &Option<String>| match value {
            Some(value) => format!("{name}={value}"),
            None => format!("{name}=*"),
        };
        [
            axis("user", &self.user),
            axis("project", &self.project),
            axis("app", &self.app),
            axis("version", &self.version),
            axis("channel", &self.channel),
        ]
        .join(";")
    }
}

fn matches_axis(lesson: &Option<String>, query: &Option<String>) -> bool {
    match lesson {
        None => true,
        Some(value) => query.as_deref() == Some(value.as_str()),
    }
}

/// Whether the evidence came from a success or a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceKind {
    Success,
    Failure,
}

/// One piece of supporting evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LessonEvidence {
    pub run_id: String,
    pub kind: EvidenceKind,
    /// An `unknown` observation is allowed and is never interpreted as success.
    #[serde(default)]
    pub unknown: bool,
    #[serde(default)]
    pub detail: String,
}

/// A scoped, versioned, sourced lesson.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lesson {
    pub lesson_id: String,
    pub statement: String,
    pub scope: LessonScope,
    /// Runs that produced the evidence.
    #[serde(default)]
    pub source_run_ids: Vec<String>,
    #[serde(default)]
    pub evidence: Vec<LessonEvidence>,
    #[serde(default)]
    pub applicability: Vec<String>,
    #[serde(default)]
    pub contradictions: Vec<String>,
    pub status: LessonStatus,
    /// Confidence as a percentage (0-100).
    pub confidence: u8,
    /// A single observation is a hypothesis until validated.
    pub hypothesis: bool,
    pub version: u32,
    pub created_at_ms: u64,
    pub last_verified_ms: u64,
    #[serde(default)]
    pub expires_at_ms: Option<u64>,
    #[serde(default)]
    pub deprecation_reason: Option<String>,
    /// Revision of the source this lesson was verified against.
    #[serde(default)]
    pub source_revision: Option<String>,
    /// Subject the source revision belongs to.
    #[serde(default)]
    pub source_subject: Option<String>,
}

/// Minimum number of independent runs before a hypothesis may be validated.
pub const MIN_INDEPENDENT_RUNS: usize = 2;

/// Minimum confidence before a validated lesson may become active.
pub const MIN_ACTIVE_CONFIDENCE: u8 = 50;

impl Lesson {
    /// Start a lesson from one observation. It is always `Proposed`.
    pub fn propose(
        lesson_id: impl Into<String>,
        statement: impl Into<String>,
        scope: LessonScope,
        evidence: LessonEvidence,
        created_at_ms: u64,
    ) -> Self {
        let run_id = evidence.run_id.clone();
        Self {
            lesson_id: lesson_id.into(),
            statement: statement.into(),
            scope,
            source_run_ids: vec![run_id],
            evidence: vec![evidence],
            applicability: Vec::new(),
            contradictions: Vec::new(),
            status: LessonStatus::Proposed,
            confidence: 20,
            hypothesis: true,
            version: 1,
            created_at_ms,
            last_verified_ms: created_at_ms,
            expires_at_ms: None,
            deprecation_reason: None,
            source_revision: None,
            source_subject: None,
        }
    }

    /// Add another observation, deduplicating by run id.
    pub fn observe(&mut self, evidence: LessonEvidence) {
        if !self.source_run_ids.contains(&evidence.run_id) {
            self.source_run_ids.push(evidence.run_id.clone());
        }
        self.evidence.push(evidence);
        if self.confidence < 40 {
            self.confidence += 10;
        }
    }

    /// Record a contradiction. A contradiction blocks activation.
    pub fn contradict(&mut self, detail: impl Into<String>) {
        self.contradictions.push(detail.into());
    }

    /// `true` when the lesson is active and not past its expiry.
    pub fn is_usable(&self, now_ms: u64) -> bool {
        self.status.is_retrievable() && !self.is_expired(now_ms)
    }

    pub fn is_expired(&self, now_ms: u64) -> bool {
        self.expires_at_ms.is_some_and(|expires| now_ms >= expires)
    }

    /// Validate the hypothesis. Requires at least [`MIN_INDEPENDENT_RUNS`]
    /// independent runs and no unresolved contradiction.
    pub fn validate(&mut self, now_ms: u64) -> Result<LessonStatus, MemoryError> {
        if self.status != LessonStatus::Proposed {
            return Err(MemoryError::IllegalTransition {
                from: self.status.to_string(),
                to: LessonStatus::Validated.to_string(),
            });
        }
        if self.source_run_ids.len() < MIN_INDEPENDENT_RUNS {
            return Err(MemoryError::Invalid(format!(
                "one run is only an observation; {} independent runs are required",
                MIN_INDEPENDENT_RUNS
            )));
        }
        if !self.contradictions.is_empty() {
            return Err(MemoryError::Invalid(
                "a contradicted lesson cannot be validated".to_string(),
            ));
        }
        self.status = LessonStatus::Validated;
        self.hypothesis = false;
        self.confidence = self.confidence.max(60);
        self.last_verified_ms = now_ms;
        self.version += 1;
        Ok(self.status)
    }

    /// Activate a validated lesson.
    pub fn activate(&mut self, now_ms: u64) -> Result<LessonStatus, MemoryError> {
        if self.status != LessonStatus::Validated {
            return Err(MemoryError::IllegalTransition {
                from: self.status.to_string(),
                to: LessonStatus::Active.to_string(),
            });
        }
        if self.is_expired(now_ms) {
            return Err(MemoryError::Stale {
                lesson_id: self.lesson_id.clone(),
                source: "expiry".to_string(),
            });
        }
        if !self.contradictions.is_empty() {
            return Err(MemoryError::Invalid(
                "a contradicted lesson cannot be activated".to_string(),
            ));
        }
        if self.confidence < MIN_ACTIVE_CONFIDENCE {
            return Err(MemoryError::Invalid(format!(
                "confidence {} is below {MIN_ACTIVE_CONFIDENCE}",
                self.confidence
            )));
        }
        self.status = LessonStatus::Active;
        self.last_verified_ms = now_ms;
        self.version += 1;
        Ok(self.status)
    }

    /// Demote an active/validated lesson. Deprecated lessons are not retrieved.
    ///
    /// [`LessonStatus::Revoked`] is terminal: demoting a revoked lesson would
    /// walk it back into a merely deprecated state and erase the record that it
    /// was withdrawn, so the call is refused and leaves the lesson untouched.
    pub fn deprecate(&mut self, reason: impl Into<String>, now_ms: u64) -> LessonStatus {
        if self.status == LessonStatus::Revoked {
            return self.status;
        }
        self.status = LessonStatus::Deprecated;
        self.deprecation_reason = Some(reason.into());
        self.last_verified_ms = now_ms;
        self.version += 1;
        self.status
    }

    /// Permanently remove a lesson from retrieval.
    pub fn revoke(&mut self, reason: impl Into<String>, now_ms: u64) -> LessonStatus {
        self.status = LessonStatus::Revoked;
        self.deprecation_reason = Some(reason.into());
        self.last_verified_ms = now_ms;
        self.version += 1;
        self.status
    }

    /// A source revision change makes the lesson stale; refresh verifies it.
    pub fn refresh(&mut self, revision: impl Into<String>, now_ms: u64) {
        self.source_revision = Some(revision.into());
        self.last_verified_ms = now_ms;
    }
}

/// In-memory lesson store. Persistence is a composition-root concern.
#[derive(Debug, Clone, Default)]
pub struct LessonStore {
    lessons: BTreeMap<String, Lesson>,
}

impl LessonStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, lesson: Lesson) -> Option<Lesson> {
        self.lessons.insert(lesson.lesson_id.clone(), lesson)
    }

    pub fn get(&self, lesson_id: &str) -> Option<&Lesson> {
        self.lessons.get(lesson_id)
    }

    pub fn get_mut(&mut self, lesson_id: &str) -> Option<&mut Lesson> {
        self.lessons.get_mut(lesson_id)
    }

    pub fn remove(&mut self, lesson_id: &str) -> Option<Lesson> {
        self.lessons.remove(lesson_id)
    }

    pub fn len(&self) -> usize {
        self.lessons.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lessons.is_empty()
    }

    pub fn all(&self) -> Vec<&Lesson> {
        self.lessons.values().collect()
    }

    pub fn active(&self, now_ms: u64) -> Vec<&Lesson> {
        self.lessons
            .values()
            .filter(|lesson| lesson.is_usable(now_ms))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn evidence(run_id: &str, kind: EvidenceKind) -> LessonEvidence {
        LessonEvidence {
            run_id: run_id.to_string(),
            kind,
            unknown: false,
            detail: String::new(),
        }
    }

    #[test]
    fn one_success_run_is_only_a_hypothesis() {
        let mut lesson = Lesson::propose(
            "l1",
            "prefer X",
            LessonScope::project("p1"),
            evidence("run_1", EvidenceKind::Success),
            0,
        );
        assert_eq!(lesson.status, LessonStatus::Proposed);
        assert!(lesson.hypothesis);
        assert!(lesson.validate(1).is_err());
    }

    #[test]
    fn two_independent_runs_can_validate_and_activate() {
        let mut lesson = Lesson::propose(
            "l1",
            "prefer X",
            LessonScope::project("p1"),
            evidence("run_1", EvidenceKind::Success),
            0,
        );
        lesson.observe(evidence("run_2", EvidenceKind::Failure));
        assert_eq!(lesson.validate(10).unwrap(), LessonStatus::Validated);
        assert_eq!(lesson.activate(11).unwrap(), LessonStatus::Active);
        assert!(lesson.is_usable(11));
        assert_eq!(lesson.source_run_ids.len(), 2);
    }

    #[test]
    fn a_contradicted_lesson_cannot_activate() {
        let mut lesson = Lesson::propose(
            "l1",
            "prefer X",
            LessonScope::project("p1"),
            evidence("run_1", EvidenceKind::Success),
            0,
        );
        lesson.observe(evidence("run_2", EvidenceKind::Success));
        lesson.contradict("run_3 shows the opposite");
        assert!(lesson.validate(1).is_err());
    }

    #[test]
    fn an_expired_lesson_is_not_usable() {
        let mut lesson = Lesson::propose(
            "l1",
            "prefer X",
            LessonScope::project("p1"),
            evidence("run_1", EvidenceKind::Success),
            0,
        );
        lesson.observe(evidence("run_2", EvidenceKind::Success));
        lesson.validate(1).unwrap();
        lesson.activate(1).unwrap();
        lesson.expires_at_ms = Some(100);
        assert!(lesson.is_expired(100));
        assert!(!lesson.is_usable(100));
    }

    #[test]
    fn deprecating_a_revoked_lesson_does_not_resurrect_it() {
        let mut lesson = Lesson::propose(
            "l1",
            "prefer X",
            LessonScope::project("p1"),
            evidence("run_1", EvidenceKind::Success),
            0,
        );
        lesson.observe(evidence("run_2", EvidenceKind::Success));
        lesson.validate(1).unwrap();
        lesson.activate(1).unwrap();
        assert_eq!(lesson.revoke("withdrawn", 2), LessonStatus::Revoked);
        let version_after_revoke = lesson.version;

        // `revoke` is terminal: a later `deprecate` must not walk it back into
        // a merely demoted state, which would erase the record that it was
        // withdrawn.
        assert_eq!(
            lesson.deprecate("resurrect", 3),
            LessonStatus::Revoked,
            "a revoked lesson must stay revoked"
        );
        assert_eq!(lesson.status, LessonStatus::Revoked);
        assert_eq!(
            lesson.version, version_after_revoke,
            "a rejected demotion is not a state change"
        );
        assert_eq!(lesson.deprecation_reason.as_deref(), Some("withdrawn"));
    }

    #[test]
    fn scope_matching_isolates_projects() {
        let lesson = LessonScope::project("A");
        assert!(lesson.matches(&LessonScope::project("A")));
        assert!(!lesson.matches(&LessonScope::project("B")));
        // An unscoped query cannot read a project-scoped lesson.
        assert!(!lesson.matches(&LessonScope::global()));
        // A global lesson matches every query.
        assert!(LessonScope::global().matches(&LessonScope::project("B")));
    }

    #[test]
    fn revocation_is_terminal_for_retrieval() {
        let mut store = LessonStore::new();
        let mut lesson = Lesson::propose(
            "l1",
            "prefer X",
            LessonScope::project("p1"),
            evidence("run_1", EvidenceKind::Success),
            0,
        );
        lesson.observe(evidence("run_2", EvidenceKind::Success));
        lesson.validate(1).unwrap();
        lesson.activate(1).unwrap();
        store.insert(lesson);
        assert_eq!(store.active(1).len(), 1);
        store.get_mut("l1").unwrap().revoke("wrong", 2);
        assert!(store.active(2).is_empty());
    }
}
