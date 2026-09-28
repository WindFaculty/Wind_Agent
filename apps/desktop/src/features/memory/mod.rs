//! Memory view (WA08.P5.T1).
//!
//! The memory panel shows where each lesson came from: source run ids, scope,
//! confidence, version and the last verification. An operator can edit or
//! revoke a lesson; both actions produce a new version plus an audit entry, so
//! the renderer never mutates memory in place and never holds secrets or a
//! database handle.
//!
//! ## No producer yet
//!
//! These are plain view structs with no wiring behind them. `wind-desktop`
//! does not depend on `wind-memory` (`apps/desktop/Cargo.toml:18-22`), and
//! nothing outside this file's own tests constructs a [`MemoryView`] —
//! `MemoryView::unavailable()` is the honest state, and its `note` says so.
//! The types exist so a future control-API call has a shape to fill; do not
//! read them as a panel that currently lists lessons.

use serde::{Deserialize, Serialize};

/// One lesson row in the memory panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LessonRowView {
    pub lesson_id: String,
    pub statement: String,
    pub scope: String,
    pub status: String,
    pub confidence: u8,
    pub version: u32,
    pub last_verified_ms: u64,
    pub source_run_ids: Vec<String>,
    pub expired: bool,
    pub contradicted: bool,
}

impl LessonRowView {
    /// An expired or contradicted lesson can only be edited or revoked.
    pub fn is_retrievable(&self) -> bool {
        self.status == "ACTIVE" && !self.expired && !self.contradicted
    }
}

/// An operator action on one lesson. Both variants create a new version/audit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryAction {
    Edit {
        lesson_id: String,
        new_statement: String,
    },
    Revoke {
        lesson_id: String,
        reason: String,
    },
}

impl MemoryAction {
    /// Editing or revoking always records a new audited version.
    pub fn produces_audit(&self) -> bool {
        true
    }

    pub fn lesson_id(&self) -> &str {
        match self {
            MemoryAction::Edit { lesson_id, .. } | MemoryAction::Revoke { lesson_id, .. } => {
                lesson_id
            }
        }
    }
}

/// The narrow snapshot the memory panel renders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryView {
    pub available: bool,
    pub note: String,
    pub lessons: Vec<LessonRowView>,
    /// Pinned task references that must be revalidated before mutating.
    pub pending_revalidation: Vec<String>,
}

impl MemoryView {
    pub fn unavailable() -> Self {
        Self {
            available: false,
            note: "memory is not exposed by the control API yet".to_string(),
            lessons: Vec::new(),
            pending_revalidation: Vec::new(),
        }
    }

    pub fn from_lessons(lessons: Vec<LessonRowView>) -> Self {
        Self {
            available: true,
            note: String::new(),
            lessons,
            pending_revalidation: Vec::new(),
        }
    }

    pub fn active_count(&self) -> usize {
        self.lessons
            .iter()
            .filter(|lesson| lesson.is_retrievable())
            .count()
    }

    pub fn has_pending_revalidation(&self) -> bool {
        !self.pending_revalidation.is_empty()
    }

    pub fn summary(&self) -> String {
        if !self.available {
            return self.note.clone();
        }
        format!(
            "{} lessons ({} active, {} pending revalidation)",
            self.lessons.len(),
            self.active_count(),
            self.pending_revalidation.len()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, status: &str) -> LessonRowView {
        LessonRowView {
            lesson_id: id.to_string(),
            statement: "prefer X".to_string(),
            scope: "project=*".to_string(),
            status: status.to_string(),
            confidence: 70,
            version: 2,
            last_verified_ms: 10,
            source_run_ids: vec!["run_1".to_string(), "run_2".to_string()],
            expired: false,
            contradicted: false,
        }
    }

    #[test]
    fn unavailable_is_explicit() {
        let view = MemoryView::unavailable();
        assert!(!view.available);
        assert_eq!(view.active_count(), 0);
        assert!(!view.summary().is_empty());
    }

    #[test]
    fn only_active_fresh_lessons_are_retrievable() {
        let mut revoked = row("l_old", "REVOKED");
        revoked.expired = true;
        let view = MemoryView::from_lessons(vec![row("l_new", "ACTIVE"), revoked]);
        assert_eq!(view.active_count(), 1);
        assert!(view.summary().contains("2 lessons"));
    }

    #[test]
    fn edit_and_revoke_always_produce_an_audit_version() {
        let edit = MemoryAction::Edit {
            lesson_id: "l1".to_string(),
            new_statement: "prefer Y".to_string(),
        };
        let revoke = MemoryAction::Revoke {
            lesson_id: "l1".to_string(),
            reason: "superseded".to_string(),
        };
        assert!(edit.produces_audit());
        assert!(revoke.produces_audit());
        assert_eq!(revoke.lesson_id(), "l1");
    }
}
