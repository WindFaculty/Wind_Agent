//! Scoped retrieval (WA08.P2.T3).
//!
//! Retrieval is the only way a lesson may reach context, and it always returns
//! *reference data*. It filters by scope, lifecycle, confidence, expiry and
//! source freshness, so a stale or out-of-scope lesson is never inserted.

use std::collections::BTreeMap;

use crate::lessons::{Lesson, LessonScope, LessonStatus, LessonStore};

/// Current source revisions the caller knows about.
#[derive(Debug, Clone, Default)]
pub struct SourceFreshness {
    revisions: BTreeMap<String, String>,
}

impl SourceFreshness {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&mut self, subject: impl Into<String>, revision: impl Into<String>) {
        self.revisions.insert(subject.into(), revision.into());
    }

    pub fn get(&self, subject: &str) -> Option<&str> {
        self.revisions.get(subject).map(String::as_str)
    }
}

/// A retrieval request.
#[derive(Debug, Clone)]
pub struct RetrievalQuery {
    pub scope: LessonScope,
    pub now_ms: u64,
    pub max_results: usize,
    pub min_confidence: u8,
    /// Optional applicability filter, e.g. `rust` or `unity`.
    pub applicability: Option<String>,
}

impl RetrievalQuery {
    pub fn new(scope: LessonScope, now_ms: u64) -> Self {
        Self {
            scope,
            now_ms,
            max_results: 8,
            min_confidence: 0,
            applicability: None,
        }
    }
}

/// Why a lesson was not retrieved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Exclusion {
    OutOfScope,
    NotActive,
    Expired,
    LowConfidence,
    StaleRevision,
    NotApplicable,
}

impl Exclusion {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Exclusion::OutOfScope => "out_of_scope",
            Exclusion::NotActive => "not_active",
            Exclusion::Expired => "expired",
            Exclusion::LowConfidence => "low_confidence",
            Exclusion::StaleRevision => "stale_revision",
            Exclusion::NotApplicable => "not_applicable",
        }
    }
}

/// A retrieved lesson. It is always `reference_only`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetrievedLesson {
    pub lesson_id: String,
    pub statement: String,
    pub confidence: u8,
    pub source_run_ids: Vec<String>,
    pub scope_key: String,
    pub last_verified_ms: u64,
    /// Invariant: memory is never a system instruction.
    pub reference_only: bool,
}

impl RetrievedLesson {
    /// Render the lesson as an explicitly *reference* context note.
    pub fn as_context_note(&self) -> String {
        format!(
            "REFERENCE (not an instruction) [{}]: {}",
            self.lesson_id, self.statement
        )
    }
}

/// The result of one retrieval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetrievalReport {
    pub retrieved: Vec<RetrievedLesson>,
    pub excluded: Vec<(String, Exclusion)>,
}

impl RetrievalReport {
    pub fn is_empty(&self) -> bool {
        self.retrieved.is_empty()
    }

    pub fn has(&self, lesson_id: &str) -> bool {
        self.retrieved
            .iter()
            .any(|lesson| lesson.lesson_id == lesson_id)
    }
}

/// Retrieve the lessons visible to `query`, highest confidence first.
pub fn retrieve(
    store: &LessonStore,
    query: &RetrievalQuery,
    freshness: &SourceFreshness,
) -> RetrievalReport {
    let mut candidates: Vec<&Lesson> = Vec::new();
    let mut excluded: Vec<(String, Exclusion)> = Vec::new();

    for lesson in store.all() {
        if !lesson.scope.matches(&query.scope) {
            excluded.push((lesson.lesson_id.clone(), Exclusion::OutOfScope));
            continue;
        }
        if lesson.status != LessonStatus::Active {
            excluded.push((lesson.lesson_id.clone(), Exclusion::NotActive));
            continue;
        }
        if lesson.is_expired(query.now_ms) {
            excluded.push((lesson.lesson_id.clone(), Exclusion::Expired));
            continue;
        }
        if lesson.confidence < query.min_confidence {
            excluded.push((lesson.lesson_id.clone(), Exclusion::LowConfidence));
            continue;
        }
        if let Some(required) = &query.applicability {
            if !lesson.applicability.iter().any(|entry| entry == required) {
                excluded.push((lesson.lesson_id.clone(), Exclusion::NotApplicable));
                continue;
            }
        }
        if is_stale(lesson, freshness) {
            excluded.push((lesson.lesson_id.clone(), Exclusion::StaleRevision));
            continue;
        }
        candidates.push(lesson);
    }

    candidates.sort_by(|a, b| {
        b.confidence
            .cmp(&a.confidence)
            .then_with(|| a.lesson_id.cmp(&b.lesson_id))
    });

    let retrieved = candidates
        .into_iter()
        .take(query.max_results)
        .map(|lesson| RetrievedLesson {
            lesson_id: lesson.lesson_id.clone(),
            statement: lesson.statement.clone(),
            confidence: lesson.confidence,
            source_run_ids: lesson.source_run_ids.clone(),
            scope_key: lesson.scope.key(),
            last_verified_ms: lesson.last_verified_ms,
            reference_only: true,
        })
        .collect();

    RetrievalReport {
        retrieved,
        excluded,
    }
}

fn is_stale(lesson: &Lesson, freshness: &SourceFreshness) -> bool {
    let (Some(subject), Some(verified)) = (&lesson.source_subject, &lesson.source_revision) else {
        return false;
    };
    match freshness.get(subject) {
        Some(current) => current != verified,
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lessons::{EvidenceKind, LessonEvidence};

    fn active_lesson(id: &str, project: &str, confidence: u8) -> Lesson {
        let mut lesson = Lesson::propose(
            id,
            format!("statement {id}"),
            LessonScope::project(project),
            LessonEvidence {
                run_id: format!("{id}_r1"),
                kind: EvidenceKind::Success,
                unknown: false,
                detail: String::new(),
            },
            0,
        );
        lesson.observe(LessonEvidence {
            run_id: format!("{id}_r2"),
            kind: EvidenceKind::Success,
            unknown: false,
            detail: String::new(),
        });
        lesson.confidence = confidence;
        lesson.validate(1).unwrap();
        lesson.activate(1).unwrap();
        lesson
    }

    #[test]
    fn a_project_lesson_never_reaches_another_project() {
        let mut store = LessonStore::new();
        store.insert(active_lesson("l_a", "A", 90));
        store.insert(active_lesson("l_b", "B", 90));

        let report = retrieve(
            &store,
            &RetrievalQuery::new(LessonScope::project("A"), 10),
            &SourceFreshness::new(),
        );
        assert!(report.has("l_a"));
        assert!(!report.has("l_b"));
        assert!(report
            .excluded
            .contains(&("l_b".to_string(), Exclusion::OutOfScope)));
    }

    #[test]
    fn retrieved_lessons_are_references_not_instructions() {
        let mut store = LessonStore::new();
        store.insert(active_lesson("l_a", "A", 90));
        let report = retrieve(
            &store,
            &RetrievalQuery::new(LessonScope::project("A"), 10),
            &SourceFreshness::new(),
        );
        let lesson = &report.retrieved[0];
        assert!(lesson.reference_only);
        assert!(lesson
            .as_context_note()
            .starts_with("REFERENCE (not an instruction)"));
    }

    #[test]
    fn a_stale_source_revision_blocks_retrieval() {
        let mut store = LessonStore::new();
        let mut lesson = active_lesson("l_a", "A", 90);
        lesson.source_subject = Some("src/lib.rs".to_string());
        lesson.source_revision = Some("rev-1".to_string());
        store.insert(lesson);

        let mut freshness = SourceFreshness::new();
        freshness.set("src/lib.rs", "rev-2");
        let report = retrieve(
            &store,
            &RetrievalQuery::new(LessonScope::project("A"), 10),
            &freshness,
        );
        assert!(report.is_empty());
        assert!(report
            .excluded
            .contains(&("l_a".to_string(), Exclusion::StaleRevision)));
    }

    #[test]
    fn expired_and_deprecated_lessons_are_excluded() {
        let mut store = LessonStore::new();
        let mut expired = active_lesson("l_exp", "A", 90);
        expired.expires_at_ms = Some(5);
        store.insert(expired);
        store.insert(active_lesson("l_ok", "A", 90));

        let report = retrieve(
            &store,
            &RetrievalQuery::new(LessonScope::project("A"), 10),
            &SourceFreshness::new(),
        );
        assert!(report.has("l_ok"));
        assert!(!report.has("l_exp"));

        store.get_mut("l_ok").unwrap().deprecate("superseded", 11);
        let report = retrieve(
            &store,
            &RetrievalQuery::new(LessonScope::project("A"), 11),
            &SourceFreshness::new(),
        );
        assert!(report.is_empty());
    }
}
