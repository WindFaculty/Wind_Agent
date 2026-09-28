//! Failure/repair/feedback to sourced lesson (WP12).
//!
//! A [`MemoryLearningLoop`] turns a terminal run into a lesson: a failed
//! mission, a successful repair, a freshly observed tool-usage pattern or a
//! reviewer note. Every field is redacted first, the lesson keeps its scope and
//! source runs, and consolidation later dedupes identical statements, expires
//! stale lessons and deprecates contradicted ones so a single observation never
//! becomes a universal rule.
//!
//! ## Not wired to the turn path
//!
//! This is the rule, not a running behaviour. Outside this module's own
//! `#[cfg(test)]` block, the only callers of [`MemoryLearningLoop`] are
//! [`super::EvolutionLoop`] and `tests/system/wp12_evolution_memory.rs:250`;
//! `EvolutionLoop` itself has no production caller either. So no turn has ever
//! produced a lesson through this code — read it as the policy a future caller
//! must invoke.

use wind_memory::lessons::{
    EvidenceKind, Lesson, LessonEvidence, LessonScope, LessonStatus, LessonStore,
};

use crate::evolution::redaction::{Redaction, SecretRedactor};

/// What produced the evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LearningTrigger {
    MissionFailure,
    RepairSucceeded,
    ToolUsagePattern,
    ReviewerFeedback,
}

impl LearningTrigger {
    pub const fn as_str(self) -> &'static str {
        match self {
            LearningTrigger::MissionFailure => "mission-failure",
            LearningTrigger::RepairSucceeded => "repair-succeeded",
            LearningTrigger::ToolUsagePattern => "tool-usage-pattern",
            LearningTrigger::ReviewerFeedback => "reviewer-feedback",
        }
    }

    /// The evidence polarity a lesson starts from.
    pub const fn evidence_kind(self) -> EvidenceKind {
        match self {
            LearningTrigger::MissionFailure => EvidenceKind::Failure,
            LearningTrigger::RepairSucceeded
            | LearningTrigger::ToolUsagePattern
            | LearningTrigger::ReviewerFeedback => EvidenceKind::Success,
        }
    }

    pub const fn is_failure(self) -> bool {
        matches!(self, LearningTrigger::MissionFailure)
    }
}

/// A raw observation handed to the loop. `raw_output` may contain secrets and
/// is never stored verbatim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutcomeEvidence {
    pub run_id: String,
    pub trigger: LearningTrigger,
    pub scope: LessonScope,
    pub summary: String,
    pub raw_output: String,
    pub reviewer: Option<String>,
}

impl OutcomeEvidence {
    pub fn new(
        run_id: impl Into<String>,
        trigger: LearningTrigger,
        scope: LessonScope,
        summary: impl Into<String>,
    ) -> Self {
        Self {
            run_id: run_id.into(),
            trigger,
            scope,
            summary: summary.into(),
            raw_output: String::new(),
            reviewer: None,
        }
    }

    pub fn with_raw_output(mut self, raw_output: impl Into<String>) -> Self {
        self.raw_output = raw_output.into();
        self
    }

    pub fn with_reviewer(mut self, reviewer: impl Into<String>) -> Self {
        self.reviewer = Some(reviewer.into());
        self
    }
}

/// The outcome of one `observe` call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LessonExtraction {
    pub lesson_id: String,
    pub lesson: Lesson,
    pub redaction: Redaction,
    /// `true` when an identical lesson already existed and was strengthened.
    pub duplicate: bool,
}

/// What consolidation changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConsolidationReport {
    /// Lesson ids whose evidence was merged into an equal lesson.
    pub merged: Vec<String>,
    /// Lesson ids deprecated because their TTL elapsed.
    pub expired: Vec<String>,
    /// Lesson ids deprecated because a recording contained a contradiction.
    pub contradicted: Vec<String>,
    /// Lessons remaining after consolidation.
    pub total: usize,
}

impl ConsolidationReport {
    pub fn is_empty(&self) -> bool {
        self.merged.is_empty() && self.expired.is_empty() && self.contradicted.is_empty()
    }
}

/// The default time-to-live for a lesson before it decays (30 days).
pub const DEFAULT_TTL_MS: u64 = 30 * 24 * 60 * 60 * 1_000;

/// Failed/repair/pattern/feedback to lesson, with redaction and consolidation.
#[derive(Debug, Clone)]
pub struct MemoryLearningLoop {
    redactor: SecretRedactor,
    store: LessonStore,
    sequence: u64,
    ttl_ms: u64,
}

impl Default for MemoryLearningLoop {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryLearningLoop {
    pub fn new() -> Self {
        Self {
            redactor: SecretRedactor::new(),
            store: LessonStore::new(),
            sequence: 0,
            ttl_ms: DEFAULT_TTL_MS,
        }
    }

    pub fn with_ttl(ttl_ms: u64) -> Self {
        Self {
            ttl_ms,
            ..Self::new()
        }
    }

    pub fn with_redactor(mut self, redactor: SecretRedactor) -> Self {
        self.redactor = redactor;
        self
    }

    pub fn redactor(&self) -> &SecretRedactor {
        &self.redactor
    }

    pub fn store(&self) -> &LessonStore {
        &self.store
    }

    pub fn lesson(&self, lesson_id: &str) -> Option<&Lesson> {
        self.store.get(lesson_id)
    }

    pub fn len(&self) -> usize {
        self.store.len()
    }

    pub fn is_empty(&self) -> bool {
        self.store.is_empty()
    }

    /// Extract, redact and store a lesson from one observation.
    pub fn observe(&mut self, evidence: OutcomeEvidence, now_ms: u64) -> LessonExtraction {
        let redacted_summary = self.redactor.redact(&evidence.summary);
        let redacted_output = self.redactor.redact(&evidence.raw_output);
        let mut redaction = redacted_summary.clone();
        redaction.text = format!("{}\n{}", redacted_summary.text, redacted_output.text)
            .trim()
            .to_string();
        redaction.redacted = redacted_summary.redacted + redacted_output.redacted;
        redaction.categories.extend(redacted_output.categories);
        redaction.categories.sort();
        redaction.categories.dedup();

        let statement = lesson_statement(evidence.trigger, &redacted_summary.text);
        let detail = if redacted_output.text.is_empty() {
            redacted_summary.text.clone()
        } else {
            redacted_output.text.clone()
        };
        let lesson_evidence = LessonEvidence {
            run_id: evidence.run_id.clone(),
            kind: evidence.trigger.evidence_kind(),
            unknown: false,
            detail,
        };

        if let Some(existing_id) = self.find_duplicate(&statement, &evidence.scope) {
            if let Some(lesson) = self.store.get_mut(&existing_id) {
                lesson.observe(lesson_evidence);
            }
            let lesson = self
                .store
                .get(&existing_id)
                .expect("just observed a lesson");
            return LessonExtraction {
                lesson_id: existing_id,
                lesson: lesson.clone(),
                redaction,
                duplicate: true,
            };
        }

        self.sequence += 1;
        let lesson_id = format!("lesson-{}-{}", evidence.run_id, self.sequence);
        let mut lesson = Lesson::propose(
            lesson_id.clone(),
            statement,
            evidence.scope,
            lesson_evidence,
            now_ms,
        );
        lesson.expires_at_ms = Some(now_ms.saturating_add(self.ttl_ms));
        if let Some(reviewer) = &evidence.reviewer {
            lesson.applicability.push(format!("reviewer:{reviewer}"));
        }
        self.store.insert(lesson.clone());

        LessonExtraction {
            lesson_id,
            lesson,
            redaction,
            duplicate: false,
        }
    }

    /// Dedupe identical lessons, expire stale ones and deprecate contradicted
    /// ones. Returns what changed.
    pub fn consolidate(&mut self, now_ms: u64) -> ConsolidationReport {
        let mut report = ConsolidationReport::default();

        // 1. Dedupe by (statement, scope); the oldest lesson absorbs the rest.
        let mut seen: Vec<(String, String, String)> = Vec::new();
        let mut merge_plan: Vec<(String, String)> = Vec::new();
        for lesson in self.store.all() {
            let key = (
                lesson.statement.clone(),
                lesson.scope.key(),
                lesson.lesson_id.clone(),
            );
            if let Some((_, _, keep)) = seen
                .iter()
                .find(|(statement, scope, _)| statement == &key.0 && scope == &key.1)
            {
                merge_plan.push((lesson.lesson_id.clone(), keep.clone()));
            } else {
                seen.push(key);
            }
        }
        for (source, keep) in merge_plan {
            let Some(source_lesson) = self.store.remove(&source) else {
                continue;
            };
            if let Some(target) = self.store.get_mut(&keep) {
                for evidence in source_lesson.evidence {
                    target.observe(evidence);
                }
                for run_id in source_lesson.source_run_ids {
                    if !target.source_run_ids.contains(&run_id) {
                        target.source_run_ids.push(run_id);
                    }
                }
            }
            report.merged.push(source);
        }

        // 2. Expire stale and deprecate contradicted lessons.
        let ids: Vec<String> = self
            .store
            .all()
            .iter()
            .map(|lesson| lesson.lesson_id.clone())
            .collect();
        for lesson_id in ids {
            let (expired, contradicted, deprecate) = {
                let lesson = self.store.get(&lesson_id).expect("lesson listed");
                (
                    lesson.is_expired(now_ms),
                    !lesson.contradictions.is_empty(),
                    matches!(
                        lesson.status,
                        LessonStatus::Active | LessonStatus::Validated | LessonStatus::Proposed
                    ),
                )
            };
            if expired && deprecate {
                if let Some(lesson) = self.store.get_mut(&lesson_id) {
                    lesson.deprecate("ttl elapsed", now_ms);
                }
                report.expired.push(lesson_id.clone());
            } else if contradicted && deprecate {
                if let Some(lesson) = self.store.get_mut(&lesson_id) {
                    lesson.deprecate("contradicted by newer evidence", now_ms);
                }
                report.contradicted.push(lesson_id);
            }
        }

        report.total = self.store.len();
        report
    }

    fn find_duplicate(&self, statement: &str, scope: &LessonScope) -> Option<String> {
        self.store
            .all()
            .iter()
            .find(|lesson| lesson.statement == statement && lesson.scope.key() == scope.key())
            .map(|lesson| lesson.lesson_id.clone())
    }
}

fn lesson_statement(trigger: LearningTrigger, summary: &str) -> String {
    let summary = if summary.trim().is_empty() {
        "observed during the run".to_string()
    } else {
        summary.to_string()
    };
    match trigger {
        LearningTrigger::MissionFailure => format!("avoid repeating what failed: {summary}"),
        LearningTrigger::RepairSucceeded => format!("repair that worked: {summary}"),
        LearningTrigger::ToolUsagePattern => format!("tool usage that worked: {summary}"),
        LearningTrigger::ReviewerFeedback => format!("reviewer guidance: {summary}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evolution::redaction::REDACTED;

    #[test]
    fn a_failed_run_becomes_a_redacted_lesson() {
        let mut loop_ = MemoryLearningLoop::new();
        let evidence = OutcomeEvidence::new(
            "run_1",
            LearningTrigger::MissionFailure,
            LessonScope::project("demo"),
            "the export step rejected the format",
        )
        .with_raw_output("provider error: api_key=sk-live-12345 rejected");
        let extraction = loop_.observe(evidence, 0);

        assert!(!extraction.duplicate);
        assert_eq!(extraction.redaction.redacted, 1);
        assert!(extraction
            .lesson
            .evidence
            .iter()
            .all(|entry| !entry.detail.contains("sk-live-12345")));
        assert!(extraction
            .lesson
            .evidence
            .iter()
            .any(|entry| entry.detail.contains(REDACTED)));
        assert_eq!(loop_.len(), 1);
    }

    #[test]
    fn identical_lessons_are_deduped_into_one() {
        let mut loop_ = MemoryLearningLoop::new();
        for run in ["run_1", "run_2"] {
            loop_.observe(
                OutcomeEvidence::new(
                    run,
                    LearningTrigger::RepairSucceeded,
                    LessonScope::project("demo"),
                    "retrying after a schema reload fixed it",
                ),
                0,
            );
        }
        assert_eq!(loop_.len(), 1, "the same statement is one lesson");
        let report = loop_.consolidate(10);
        assert!(report.merged.is_empty());
        assert_eq!(report.total, 1);
        assert_eq!(
            loop_.store().all()[0].source_run_ids.len(),
            2,
            "both runs are evidence for the single lesson"
        );
    }

    #[test]
    fn a_stale_lesson_expires_and_a_contradicted_one_is_deprecated() {
        let mut loop_ = MemoryLearningLoop::with_ttl(100);
        loop_.observe(
            OutcomeEvidence::new(
                "run_old",
                LearningTrigger::ToolUsagePattern,
                LessonScope::project("demo"),
                "prefer batching",
            ),
            0,
        );
        let report = loop_.consolidate(200);
        assert_eq!(report.expired.len(), 1);
        assert_eq!(loop_.store().all()[0].status, LessonStatus::Deprecated);

        let mut loop_ = MemoryLearningLoop::new();
        let extraction = loop_.observe(
            OutcomeEvidence::new(
                "run_c",
                LearningTrigger::ReviewerFeedback,
                LessonScope::project("demo"),
                "keep the old endpoint",
            ),
            0,
        );
        loop_
            .store
            .get_mut(&extraction.lesson_id)
            .unwrap()
            .contradict("a newer report shows the opposite");
        let report = loop_.consolidate(10);
        assert_eq!(report.contradicted.len(), 1);
    }
}
