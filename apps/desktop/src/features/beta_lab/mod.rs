//! Beta Lab view (WA09.P4.T3).
//!
//! The Beta Lab is a contract shell: it is *shaped* to render the candidate a
//! user is about to try — change summary, baseline comparison, risk/maturity
//! and the exact digests — and to turn an explicit user action into an
//! acceptance intent. It holds no release authority: the supervisor
//! authenticates the action and verifies the digest
//! (`apps/supervisor/src/promotion.rs:147-177` checks `actor.is_user()`, the
//! acceptance identity, and both digests against the requested release), so a
//! forged UI event cannot promote anything, and an acceptance only ever refers
//! to the artifact whose digest is on screen.
//!
//! # Nothing renders this yet
//!
//! This is the fourth view struct in this crate with **no producer** — the
//! same shape as `features/skills`, `features/memory` and
//! `features/recording`. Verified 2026-09-28:
//!
//! * `ControlPlaneClient` (`apps/desktop/src/plane.rs:15-102`) declares
//!   sixteen methods and **none of them is about a candidate, a release or a
//!   baseline**. There is no wire shape to decode a `CandidateSummaryView`
//!   from.
//! * A repo-wide grep for `BetaLabView`, `CandidateSummaryView`,
//!   `AcceptanceIntent` and `BetaAction` outside this file returns exactly two
//!   hits, both re-exports: `features/mod.rs:12` and `lib.rs:34`. Nothing in
//!   production code constructs any of them; the only constructor calls are
//!   the `from_candidate` / `unavailable` calls in the tests below.
//! * The shipped renderer does not reference this crate's feature types at
//!   all. `apps/desktop-app` (Tauri/React, the binary that actually ships) has
//!   no beta panel: its command list is `RENDERER_COMMANDS` in
//!   `apps/desktop-app/src/commands.ts:18-45`, and none of the 27 names is a
//!   beta or promotion call. See `docs/architecture/desktop-renderers.md`.
//! * The supervisor side that would supply this data is real and tested
//!   (`apps/supervisor/src/promotion.rs`, gates WA09-T02 in
//!   `tests/system/promotion/gates.rs`) — it is the *desktop side* that has no
//!   producer, not the promotion authority.
//!
//! So the guarantee this file states is real (the supervisor verifies), but the
//! panel that is supposed to surface it is not reachable. Do not read
//! `BetaLabView` as a screen: it is a typed contract with a renderer-shaped API
//! and no data behind it. [`BetaLabView::unavailable`] is the honest state, and
//! it too has no caller.

use serde::{Deserialize, Serialize};

/// The candidate summary rendered in the panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateSummaryView {
    pub candidate_id: String,
    /// Identity of the bundle the evaluator graded.
    pub candidate_digest: String,
    /// Digest of the bytes that will actually run.
    pub artifact_digest: String,
    pub maturity: String,
    /// Lifecycle state name (e.g. `BETA_ACTIVE`).
    pub state: String,
    pub changes: Vec<String>,
    pub risks: Vec<String>,
}

impl CandidateSummaryView {
    /// Only a candidate that is active in beta may be accepted for stable.
    pub fn is_acceptable(&self) -> bool {
        self.state == "BETA_ACTIVE"
    }
}

/// One baseline comparison row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BaselineComparisonView {
    pub metric: String,
    pub candidate: f64,
    pub baseline: f64,
    pub improved: bool,
}

/// A user action in the Beta Lab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BetaAction {
    Accept {
        candidate_digest: String,
        artifact_digest: String,
        user_identity: String,
    },
    Reject {
        reason: String,
    },
    OpenEvidence {
        artifact_digest: String,
    },
}

impl BetaAction {
    pub fn is_accept(&self) -> bool {
        matches!(self, BetaAction::Accept { .. })
    }
}

/// The acceptance intent handed to the supervisor. The supervisor re-verifies
/// identity, digest and schema before it writes anything.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptanceIntent {
    pub candidate_id: String,
    pub candidate_digest: String,
    pub artifact_digest: String,
    pub user_identity: String,
}

/// The narrow snapshot the Beta Lab renders.
#[derive(Debug, Clone, PartialEq)]
pub struct BetaLabView {
    pub available: bool,
    pub note: String,
    pub candidate: Option<CandidateSummaryView>,
    pub comparison: Vec<BaselineComparisonView>,
}

impl BetaLabView {
    pub fn unavailable() -> Self {
        Self {
            available: false,
            note: "beta lab is not exposed by the control API yet".to_string(),
            candidate: None,
            comparison: Vec::new(),
        }
    }

    pub fn from_candidate(
        candidate: CandidateSummaryView,
        comparison: Vec<BaselineComparisonView>,
    ) -> Self {
        Self {
            available: true,
            note: String::new(),
            candidate: Some(candidate),
            comparison,
        }
    }

    pub fn can_accept(&self) -> bool {
        self.available
            && self
                .candidate
                .as_ref()
                .is_some_and(CandidateSummaryView::is_acceptable)
    }

    pub fn summary(&self) -> String {
        match &self.candidate {
            None => self.note.clone(),
            Some(candidate) => format!(
                "{} [{}] maturity {} — {} change(s), {} risk(s)",
                candidate.candidate_id,
                candidate.state,
                candidate.maturity,
                candidate.changes.len(),
                candidate.risks.len()
            ),
        }
    }

    /// Turn a UI action into an acceptance intent, refusing any action whose
    /// digest does not match what the user was shown.
    pub fn acceptance_intent(&self, action: &BetaAction) -> Result<AcceptanceIntent, String> {
        if !self.available {
            return Err("beta lab is unavailable".to_string());
        }
        let candidate = self
            .candidate
            .as_ref()
            .ok_or_else(|| "no candidate is displayed".to_string())?;
        match action {
            BetaAction::Accept {
                candidate_digest,
                artifact_digest,
                user_identity,
            } => {
                if user_identity.trim().is_empty() {
                    return Err("an acceptance needs an authenticated user identity".to_string());
                }
                if !candidate.is_acceptable() {
                    return Err(format!(
                        "candidate is {} and cannot be accepted",
                        candidate.state
                    ));
                }
                if candidate_digest != &candidate.candidate_digest
                    || artifact_digest != &candidate.artifact_digest
                {
                    return Err("accepted digest does not match the displayed artifact".to_string());
                }
                Ok(AcceptanceIntent {
                    candidate_id: candidate.candidate_id.clone(),
                    candidate_digest: candidate.candidate_digest.clone(),
                    artifact_digest: candidate.artifact_digest.clone(),
                    user_identity: user_identity.clone(),
                })
            }
            BetaAction::Reject { .. } | BetaAction::OpenEvidence { .. } => {
                Err("only an accept action produces an acceptance intent".to_string())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> BetaLabView {
        BetaLabView::from_candidate(
            CandidateSummaryView {
                candidate_id: "c1".to_string(),
                candidate_digest: "sha256:c1".to_string(),
                artifact_digest: "sha256:a1".to_string(),
                maturity: "experimental".to_string(),
                state: "BETA_ACTIVE".to_string(),
                changes: vec!["router batching".to_string()],
                risks: vec!["higher peak memory".to_string()],
            },
            vec![BaselineComparisonView {
                metric: "SUCCESS".to_string(),
                candidate: 0.9,
                baseline: 0.8,
                improved: true,
            }],
        )
    }

    #[test]
    fn accepting_a_swapped_digest_is_refused() {
        let view = view();
        let action = BetaAction::Accept {
            candidate_digest: "sha256:c1".to_string(),
            artifact_digest: "sha256:swapped".to_string(),
            user_identity: "alice".to_string(),
        };
        assert!(view.acceptance_intent(&action).is_err());
    }

    #[test]
    fn a_matching_accept_produces_the_intent() {
        let view = view();
        let action = BetaAction::Accept {
            candidate_digest: "sha256:c1".to_string(),
            artifact_digest: "sha256:a1".to_string(),
            user_identity: "alice".to_string(),
        };
        let intent = view.acceptance_intent(&action).unwrap();
        assert_eq!(intent.artifact_digest, "sha256:a1");
        assert!(view.can_accept());
    }

    #[test]
    fn an_unavailable_lab_cannot_accept() {
        let view = BetaLabView::unavailable();
        assert!(!view.can_accept());
        assert!(view.summary().contains("not exposed"));
    }
}
