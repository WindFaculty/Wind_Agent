//! Memory invalidation (WA08.P2.T4).
//!
//! When a source changes revision or is contradicted, every lesson that
//! depended on it becomes stale and is deprecated, and any cached context
//! reference is invalidated. A pinned task is *not* silently rewritten: it is
//! marked for revalidation, because the current attempt still holds its pins.
//!
//! ## No production caller
//!
//! The "cached context reference" above is [`ContextRefs`], a `BTreeMap` that
//! lives and dies inside a caller. There is no context cache to invalidate:
//! `grep -rn "wind_memory" agent/wind-agent/src agent/context/wind-context/src`
//! returns 0 hits, and the only importer outside this crate is
//! `tests/system/memory_skills/gates.rs:21`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::lessons::{LessonStatus, LessonStore};

/// A cache/context reference to a lesson.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextRef {
    pub ref_id: String,
    pub lesson_id: String,
    #[serde(default)]
    pub task_id: Option<String>,
    /// The task pinned this reference and must revalidate before mutating.
    #[serde(default)]
    pub pinned: bool,
}

/// The set of live context references.
#[derive(Debug, Clone, Default)]
pub struct ContextRefs {
    refs: BTreeMap<String, ContextRef>,
}

impl ContextRefs {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, reference: ContextRef) {
        self.refs.insert(reference.ref_id.clone(), reference);
    }

    pub fn get(&self, ref_id: &str) -> Option<&ContextRef> {
        self.refs.get(ref_id)
    }

    pub fn remove(&mut self, ref_id: &str) -> Option<ContextRef> {
        self.refs.remove(ref_id)
    }

    pub fn for_lesson(&self, lesson_id: &str) -> Vec<ContextRef> {
        self.refs
            .values()
            .filter(|reference| reference.lesson_id == lesson_id)
            .cloned()
            .collect()
    }

    pub fn len(&self) -> usize {
        self.refs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.refs.is_empty()
    }
}

/// A source change that may invalidate lessons.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceChange {
    /// The source subject, e.g. a file path or `report#section`.
    pub subject: String,
    /// The new revision; empty when the source is contradicted without one.
    pub new_revision: String,
    pub reason: String,
    /// Run ids whose evidence is contradicted by the new source.
    pub contradicted_run_ids: Vec<String>,
}

impl SourceChange {
    pub fn revision_changed(subject: impl Into<String>, new_revision: impl Into<String>) -> Self {
        Self {
            subject: subject.into(),
            new_revision: new_revision.into(),
            reason: "source revision changed".to_string(),
            contradicted_run_ids: Vec::new(),
        }
    }

    pub fn contradicted(subject: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            subject: subject.into(),
            new_revision: String::new(),
            reason: reason.into(),
            contradicted_run_ids: Vec::new(),
        }
    }
}

/// What invalidation changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InvalidationResult {
    pub deprecated: Vec<String>,
    pub revoked: Vec<String>,
    pub invalidated_refs: Vec<String>,
    /// Pinned task references that must be revalidated before mutating.
    pub pinned_needing_revalidation: Vec<String>,
}

impl InvalidationResult {
    pub fn is_empty(&self) -> bool {
        self.deprecated.is_empty()
            && self.revoked.is_empty()
            && self.invalidated_refs.is_empty()
            && self.pinned_needing_revalidation.is_empty()
    }
}

/// Apply a source change to the store and the cached references.
pub fn invalidate(
    store: &mut LessonStore,
    refs: &mut ContextRefs,
    change: &SourceChange,
    now_ms: u64,
) -> InvalidationResult {
    let mut result = InvalidationResult::default();

    let contradicted: Vec<&String> = store
        .all()
        .iter()
        .filter(|lesson| {
            let by_subject = lesson.source_subject.as_deref() == Some(change.subject.as_str())
                && change.new_revision.is_empty();
            let by_run = lesson
                .source_run_ids
                .iter()
                .any(|run| change.contradicted_run_ids.contains(run));
            by_subject || by_run
        })
        .map(|lesson| &lesson.lesson_id)
        .collect();
    let contradicted: Vec<String> = contradicted.into_iter().cloned().collect();

    let affected: Vec<String> = store
        .all()
        .iter()
        .filter(|lesson| {
            lesson.source_subject.as_deref() == Some(change.subject.as_str())
                || lesson
                    .source_run_ids
                    .iter()
                    .any(|run| change.contradicted_run_ids.contains(run))
        })
        .map(|lesson| lesson.lesson_id.clone())
        .collect();

    for lesson_id in affected {
        let Some(lesson) = store.get_mut(&lesson_id) else {
            continue;
        };
        if contradicted.contains(&lesson_id) {
            // A direct contradiction revokes: it must never be reused.
            lesson.contradict(change.reason.clone());
            lesson.revoke(format!("contradicted: {}", change.reason), now_ms);
            result.revoked.push(lesson_id);
        } else if matches!(
            lesson.status,
            LessonStatus::Active | LessonStatus::Validated
        ) {
            lesson.deprecate(format!("source changed: {}", change.reason), now_ms);
            result.deprecated.push(lesson_id);
        }
        // A revision rebase is only legitimate for a lesson that actually holds
        // a verification claim. `hypothesis` is cleared by `validate()` and never
        // set back, so it is exactly "was validated at least once". Rebasing a
        // lesson that was never validated would relabel evidence gathered at the
        // old revision as verified against the new one, and the freshness gate in
        // `retrieve` would then wave it straight into context. A revoked lesson
        // is terminal and is never rebased either.
        if !change.new_revision.is_empty()
            && !lesson.hypothesis
            && !matches!(lesson.status, LessonStatus::Revoked)
        {
            lesson.refresh(change.new_revision.clone(), now_ms);
        }
    }

    let mut to_remove = Vec::new();
    for reference in refs.refs.values() {
        let invalidated_lesson = result.revoked.contains(&reference.lesson_id)
            || result.deprecated.contains(&reference.lesson_id);
        if !invalidated_lesson {
            continue;
        }
        if reference.pinned {
            result
                .pinned_needing_revalidation
                .push(reference.ref_id.clone());
        } else {
            to_remove.push(reference.ref_id.clone());
        }
    }
    for ref_id in to_remove {
        refs.remove(&ref_id);
        result.invalidated_refs.push(ref_id);
    }

    result
}

/// Revoke one lesson and invalidate its references.
pub fn revoke_lesson(
    store: &mut LessonStore,
    refs: &mut ContextRefs,
    lesson_id: &str,
    reason: impl Into<String>,
    now_ms: u64,
) -> InvalidationResult {
    let mut result = InvalidationResult::default();
    let reason = reason.into();
    if let Some(lesson) = store.get_mut(lesson_id) {
        lesson.revoke(reason, now_ms);
        result.revoked.push(lesson_id.to_string());
    }
    let mut to_remove = Vec::new();
    for reference in refs.refs.values() {
        if reference.lesson_id != lesson_id {
            continue;
        }
        if reference.pinned {
            result
                .pinned_needing_revalidation
                .push(reference.ref_id.clone());
        } else {
            to_remove.push(reference.ref_id.clone());
        }
    }
    for ref_id in to_remove {
        refs.remove(&ref_id);
        result.invalidated_refs.push(ref_id);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lessons::{EvidenceKind, LessonEvidence, LessonScope};
    use crate::retrieval::{retrieve, RetrievalQuery, SourceFreshness};

    fn active_lesson(id: &str, subject: &str, revision: &str) -> crate::lessons::Lesson {
        let mut lesson = crate::lessons::Lesson::propose(
            id,
            "prefer the new API",
            LessonScope::project("p1"),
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
        lesson.source_subject = Some(subject.to_string());
        lesson.source_revision = Some(revision.to_string());
        lesson.validate(1).unwrap();
        lesson.activate(1).unwrap();
        lesson
    }

    #[test]
    fn a_new_revision_deprecates_the_lesson_and_blocks_reuse() {
        let mut store = LessonStore::new();
        store.insert(active_lesson("l1", "src/lib.rs", "rev-1"));
        let mut refs = ContextRefs::new();
        refs.insert(ContextRef {
            ref_id: "ctx_1".to_string(),
            lesson_id: "l1".to_string(),
            task_id: Some("task_1".to_string()),
            pinned: false,
        });

        let change = SourceChange::revision_changed("src/lib.rs", "rev-2");
        let result = invalidate(&mut store, &mut refs, &change, 10);
        assert_eq!(result.deprecated, vec!["l1".to_string()]);
        assert_eq!(result.invalidated_refs, vec!["ctx_1".to_string()]);
        assert!(refs.is_empty());

        let report = retrieve(
            &store,
            &RetrievalQuery::new(LessonScope::project("p1"), 10),
            &SourceFreshness::new(),
        );
        assert!(!report.has("l1"), "a stale lesson is not reused");
    }

    #[test]
    fn a_contradiction_revokes_and_prefers_the_new_source() {
        let mut store = LessonStore::new();
        store.insert(active_lesson("l1", "report#section", "rev-1"));
        let mut refs = ContextRefs::new();
        refs.insert(ContextRef {
            ref_id: "ctx_task".to_string(),
            lesson_id: "l1".to_string(),
            task_id: Some("task_7".to_string()),
            pinned: true,
        });

        let change =
            SourceChange::contradicted("report#section", "the new report shows the opposite");
        let result = invalidate(&mut store, &mut refs, &change, 10);
        assert_eq!(result.revoked, vec!["l1".to_string()]);
        assert_eq!(
            result.pinned_needing_revalidation,
            vec!["ctx_task".to_string()]
        );
        assert!(!store.get("l1").unwrap().contradictions.is_empty());
        assert_eq!(store.get("l1").unwrap().status, LessonStatus::Revoked);
        // The pinned reference is not dropped silently.
        assert_eq!(refs.len(), 1);
    }

    #[test]
    fn revoking_releases_lesson_references() {
        let mut store = LessonStore::new();
        store.insert(active_lesson("l1", "src/lib.rs", "rev-1"));
        let mut refs = ContextRefs::new();
        refs.insert(ContextRef {
            ref_id: "ctx_1".to_string(),
            lesson_id: "l1".to_string(),
            task_id: None,
            pinned: false,
        });
        let result = revoke_lesson(&mut store, &mut refs, "l1", "user revoke", 5);
        assert_eq!(result.revoked, vec!["l1".to_string()]);
        assert_eq!(result.invalidated_refs, vec!["ctx_1".to_string()]);
    }

    #[test]
    fn a_never_validated_lesson_is_not_rebased_onto_the_new_revision() {
        let mut store = LessonStore::new();
        // Still `Proposed`: one observation, never verified against rev-1.
        let mut lesson = crate::lessons::Lesson::propose(
            "l_proposed",
            "prefer the new API",
            LessonScope::project("p1"),
            LessonEvidence {
                run_id: "run_1".to_string(),
                kind: EvidenceKind::Success,
                unknown: false,
                detail: String::new(),
            },
            0,
        );
        // The lesson does depend on the subject, so it *is* in `affected`.
        lesson.source_subject = Some("src/lib.rs".to_string());
        store.insert(lesson);
        let mut refs = ContextRefs::new();

        let change = SourceChange::revision_changed("src/lib.rs", "rev-2");
        let result = invalidate(&mut store, &mut refs, &change, 10);
        assert!(
            result.is_empty(),
            "a proposal is neither deprecated nor revoked"
        );

        let lesson = store.get("l_proposed").unwrap();
        assert_eq!(lesson.status, LessonStatus::Proposed);
        // The evidence came from rev-1 and nothing re-verified it, so the
        // lesson must not claim to have been checked against rev-2.
        assert_eq!(
            lesson.source_revision, None,
            "old evidence must not be relabelled as verified against the new revision"
        );
        assert_eq!(
            lesson.last_verified_ms, 0,
            "an unverified lesson must not be stamped as verified"
        );
        assert!(lesson.hypothesis);
    }

    #[test]
    fn an_unrelated_source_change_touches_nothing() {
        let mut store = LessonStore::new();
        store.insert(active_lesson("l1", "src/lib.rs", "rev-1"));
        let mut refs = ContextRefs::new();
        let result = invalidate(
            &mut store,
            &mut refs,
            &SourceChange::revision_changed("src/other.rs", "rev-9"),
            10,
        );
        assert!(result.is_empty());
        assert_eq!(store.get("l1").unwrap().status, LessonStatus::Active);
    }
}
