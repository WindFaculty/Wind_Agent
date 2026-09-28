//! Retention classification and references (WA06.P4.T4).
//!
//! Recording artifacts are governed like every other artifact: a reference
//! from a task, lesson or candidate pins the evidence (never garbage
//! collected), and an unreferenced artifact expires only after its class TTL.
//! The class also decides the redaction policy applied before the artifact
//! enters any context.
//!
//! The decision is separate from the effect on purpose.
//! [`evaluate`] answers "may this expire?" and [`reclaim_published`] is the one
//! function that answers it *and* frees the bytes, so the answer cannot drift
//! from what a caller does with it. There is no scheduler and no persistence
//! layer for retention state here: a caller under disk pressure
//! (invariant 7, `ARCHITECTURE.md:26`) calls [`reclaim_published`] per segment
//! and gets a named outcome either way.

use serde::{Deserialize, Serialize};

use crate::error::CaptureError;
use crate::segments::{reclaimable, SegmentId, SegmentLedger, SegmentStore};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ArtifactClass {
    Screenshot,
    Audio,
    Video,
}

impl ArtifactClass {
    pub fn as_str(self) -> &'static str {
        match self {
            ArtifactClass::Screenshot => "screenshot",
            ArtifactClass::Audio => "audio",
            ArtifactClass::Video => "video",
        }
    }

    /// Screen/audio capture is sensitive: these classes are redacted before
    /// entering a model context.
    pub fn requires_redaction(self) -> bool {
        true
    }
}

/// A reference that pins an artifact on behalf of an owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetentionReference {
    pub owner: String,
    pub owner_id: String,
    pub artifact_id: String,
}

impl RetentionReference {
    pub fn new(owner: &str, owner_id: &str, artifact_id: &str) -> Self {
        Self {
            owner: owner.to_string(),
            owner_id: owner_id.to_string(),
            artifact_id: artifact_id.to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetentionPolicy {
    pub screenshot_ttl_ms: u64,
    pub audio_ttl_ms: u64,
    pub video_ttl_ms: u64,
}

impl Default for RetentionPolicy {
    fn default() -> Self {
        Self {
            screenshot_ttl_ms: 24 * 60 * 60 * 1_000,
            audio_ttl_ms: 7 * 24 * 60 * 60 * 1_000,
            video_ttl_ms: 30 * 24 * 60 * 60 * 1_000,
        }
    }
}

impl RetentionPolicy {
    pub fn ttl_for(&self, class: ArtifactClass) -> u64 {
        match class {
            ArtifactClass::Screenshot => self.screenshot_ttl_ms,
            ArtifactClass::Audio => self.audio_ttl_ms,
            ArtifactClass::Video => self.video_ttl_ms,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetentionDecision {
    Keep { reason: String },
    Expire { reason: String },
}

impl RetentionDecision {
    pub fn keeps(&self) -> bool {
        matches!(self, RetentionDecision::Keep { .. })
    }
}

/// What one reclamation attempt did. A refusal is a normal outcome, not an
/// error: most segments are legitimately kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReclaimOutcome {
    pub segment_id: SegmentId,
    /// True only when the manifest no longer claims the segment *and* its bytes
    /// are gone. The two are removed in that order, so this never reports a
    /// half-done reclaim as done.
    pub removed: bool,
    /// Why. Carries the protecting owner's id when a reference pinned it.
    pub reason: String,
}

fn kept(id: &SegmentId, reason: String) -> ReclaimOutcome {
    ReclaimOutcome {
        segment_id: id.clone(),
        removed: false,
        reason,
    }
}

/// Reclaim one published segment, or refuse it by name.
///
/// Three guards, each a hard stop:
///
/// 1. **No manifest record** — nothing claims the bytes, so nothing may decide
///    they are collectable.
/// 2. **Recovery could not confirm it** ([`reclaimable`]) — a segment recovery
///    would report as a lost tail or a preserved orphan is the evidence a crash
///    left behind. Deleting it is precisely what recovery exists to prevent
///    (invariant 12), so the check *is* a call to recovery rather than a second
///    classification that could drift from it.
/// 3. **Retention** ([`evaluate`]) — a live reference pins the artifact whatever
///    its age, and an unexpired TTL keeps it.
///
/// An in-flight export needs no check here: `export::export_finalized` and this
/// function both take `&mut dyn SegmentStore`, so two of them cannot overlap at
/// all — the borrow is the guarantee.
///
/// Staged, not immediate, and the manifest goes **first**:
/// [`SegmentLedger::forget`] drops the record, then the bytes are unlinked. A
/// crash in between leaves bytes with no record, which recovery reports as an
/// orphan it preserves — safe. The reverse order would leave a record claiming
/// media that no longer exists, which recovery reports as data loss: a reclaim
/// that looked like a crash. Recovery itself never deletes; this is a separate,
/// explicitly-invoked operation and the only caller of
/// [`SegmentStore::remove_published`].
pub fn reclaim_published(
    ledger: &mut SegmentLedger,
    store: &mut dyn SegmentStore,
    id: &SegmentId,
    class: ArtifactClass,
    now_ms: u64,
    policy: &RetentionPolicy,
    references: &[RetentionReference],
) -> Result<ReclaimOutcome, CaptureError> {
    let Some(record) = ledger.get(id) else {
        let reason = "no manifest record names this segment";
        return Ok(kept(id, reason.to_string()));
    };
    let started_at_ms = record.started_at_ms;
    if !reclaimable(store, id) {
        let reason = "recovery would report this segment as a lost tail or an orphan";
        return Ok(kept(id, reason.to_string()));
    }
    match evaluate(class, &id.0, started_at_ms, now_ms, policy, references) {
        RetentionDecision::Keep { reason } => return Ok(kept(id, reason)),
        RetentionDecision::Expire { .. } => {}
    }
    ledger.forget(store, id)?;
    store.remove_published(id)?;
    let reason = format!(
        "{} exceeded {}ms ttl, is unreferenced and recovery confirmed it; reclaimed",
        class.as_str(),
        policy.ttl_for(class),
    );
    Ok(ReclaimOutcome {
        segment_id: id.clone(),
        removed: true,
        reason,
    })
}

/// Decide retention for one artifact. A live reference always wins over age.
pub fn evaluate(
    class: ArtifactClass,
    artifact_id: &str,
    created_at_ms: u64,
    now_ms: u64,
    policy: &RetentionPolicy,
    references: &[RetentionReference],
) -> RetentionDecision {
    if let Some(reference) = references
        .iter()
        .find(|reference| reference.artifact_id == artifact_id)
    {
        return RetentionDecision::Keep {
            reason: format!("referenced by {}:{}", reference.owner, reference.owner_id),
        };
    }
    let age = now_ms.saturating_sub(created_at_ms);
    let ttl = policy.ttl_for(class);
    if age < ttl {
        RetentionDecision::Keep {
            reason: format!("{} within {}ms ttl", class.as_str(), ttl),
        }
    } else {
        RetentionDecision::Expire {
            reason: format!(
                "{} exceeded {}ms ttl and is unreferenced",
                class.as_str(),
                ttl
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding::Codec;
    use crate::segments::recovery::recover;
    use crate::segments::InMemorySegmentStore;

    #[test]
    fn a_reference_pins_an_expired_artifact() {
        let policy = RetentionPolicy::default();
        let references = vec![RetentionReference::new("task", "tsk_1", "art_video")];
        let decision = evaluate(
            ArtifactClass::Video,
            "art_video",
            0,
            policy.video_ttl_ms + 1,
            &policy,
            &references,
        );
        assert!(decision.keeps());

        let unreferenced = evaluate(
            ArtifactClass::Video,
            "art_video",
            0,
            policy.video_ttl_ms + 1,
            &policy,
            &[],
        );
        assert!(!unreferenced.keeps());
    }

    #[test]
    fn a_fresh_artifact_is_kept_and_classes_have_distinct_ttls() {
        let policy = RetentionPolicy::default();
        assert!(evaluate(ArtifactClass::Audio, "art_a", 0, 10, &policy, &[]).keeps());
        assert!(policy.ttl_for(ArtifactClass::Video) > policy.ttl_for(ArtifactClass::Screenshot));
        assert!(ArtifactClass::Screenshot.requires_redaction());
    }

    /// Finalize one synthetic segment, so the store and the ledger both hold it.
    fn one_segment(store: &mut InMemorySegmentStore) -> (SegmentLedger, SegmentId) {
        let mut ledger = SegmentLedger::new();
        let record = ledger.begin(store, Codec::H264, "fmp4", false, 0).unwrap();
        ledger
            .append(store, &record.segment_id, b"frames", 10, 0)
            .unwrap();
        let id = ledger
            .finalize(store, &record.segment_id, 1_000, None)
            .unwrap()
            .segment_id;
        (ledger, id)
    }

    /// The decision and the effect, together: a pinned segment stays on disk even
    /// long past its TTL, and the reason names the owner that pinned it.
    #[test]
    fn a_referenced_segment_is_not_reclaimed_and_an_unreferenced_one_is() {
        let policy = RetentionPolicy::default();
        let now = policy.video_ttl_ms + 1;

        let mut store = InMemorySegmentStore::new();
        let (mut ledger, id) = one_segment(&mut store);
        let references = vec![RetentionReference::new("task", "tsk_1", &id.0)];

        let pinned = reclaim_published(
            &mut ledger,
            &mut store,
            &id,
            ArtifactClass::Video,
            now,
            &policy,
            &references,
        )
        .unwrap();
        assert!(!pinned.removed);
        assert!(pinned.reason.contains("tsk_1"));
        // Pinned evidence is never deleted, and the record stays put.
        assert!(store.is_published(&id));
        assert!(ledger.get(&id).is_some());

        // The same segment, same age, nothing referencing it.
        let freed = reclaim_published(
            &mut ledger,
            &mut store,
            &id,
            ArtifactClass::Video,
            now,
            &policy,
            &[],
        )
        .unwrap();
        assert!(freed.removed);
        assert!(!store.is_published(&id));
        assert!(store.published(&id).is_none());
        // The manifest no longer claims it either.
        assert!(ledger.get(&id).is_none());
        // Nothing is left for recovery to puzzle over: no record, no bytes.
        let report = recover(&store);
        assert_eq!(report.lost_count(), 0);
        assert!(report.orphans.is_empty());
    }

    /// The second guard: a segment recovery cannot confirm is the evidence a
    /// crash left, so an expired, unreferenced one is still not reclaimed.
    #[test]
    fn a_segment_recovery_would_report_as_a_tail_is_never_reclaimed() {
        let policy = RetentionPolicy::default();
        let now = policy.video_ttl_ms + 1;
        let mut store = InMemorySegmentStore::new();
        let (mut ledger, id) = one_segment(&mut store);
        ledger.verify(&mut store, &id).unwrap();

        // The bytes go missing under a verified record: a durability violation,
        // and an expired one at that.
        store.remove_published(&id).unwrap();
        let outcome = reclaim_published(
            &mut ledger,
            &mut store,
            &id,
            ArtifactClass::Video,
            now,
            &policy,
            &[],
        )
        .unwrap();
        assert!(!outcome.removed);
        assert!(outcome.reason.contains("recovery"));
        // Not even the record is dropped: recovery still has to report it.
        assert!(ledger.get(&id).is_some());
    }

    /// The crash story, pinned. Reclamation drops the manifest entry *before*
    /// unlinking the bytes, so dying in between leaves bytes with no record —
    /// an orphan, which recovery surfaces and preserves. The reverse order would
    /// leave a record claiming media that no longer exists, which recovery
    /// reports as data loss: a reclaim that looked like a crash.
    #[test]
    fn a_crash_between_dropping_the_record_and_deleting_the_bytes_leaves_an_orphan() {
        let policy = RetentionPolicy::default();
        let now = policy.video_ttl_ms + 1;
        let mut store = InMemorySegmentStore::new();
        let (mut ledger, id) = one_segment(&mut store);

        // The first half of `reclaim_published`, then the process dies.
        ledger.forget(&mut store, &id).unwrap();
        assert!(store.is_published(&id), "the bytes are still there");

        let report = recover(&store);
        assert_eq!(report.orphans, vec![id.clone()]);
        // An orphan is not data loss.
        assert_eq!(report.lost_count(), 0);
        assert!(!report.recovery_required());
        // And the bytes survive the next pass, because recovery never deletes.
        assert!(store.is_published(&id));

        // A restarted ledger re-reads the manifest, sees no record, and refuses
        // to invent a claim over the orphaned file.
        let mut restarted = SegmentLedger::adopt(store.load_manifest());
        assert!(restarted.get(&id).is_none());
        let outcome = reclaim_published(
            &mut restarted,
            &mut store,
            &id,
            ArtifactClass::Video,
            now,
            &policy,
            &[],
        )
        .unwrap();
        assert!(!outcome.removed);
        assert!(
            outcome.reason.contains("no manifest record"),
            "{}",
            outcome.reason
        );
    }

    /// A segment with no manifest record is nobody's to reclaim: `forget` would
    /// have nothing to drop and `remove_published` nothing to remove.
    #[test]
    fn reclaiming_an_unknown_segment_is_refused_not_guessed() {
        let policy = RetentionPolicy::default();
        let mut store = InMemorySegmentStore::new();
        let mut ledger = SegmentLedger::new();
        let missing = SegmentId::new(99);
        let outcome = reclaim_published(
            &mut ledger,
            &mut store,
            &missing,
            ArtifactClass::Video,
            policy.video_ttl_ms + 1,
            &policy,
            &[],
        )
        .unwrap();
        assert!(!outcome.removed);
        assert!(outcome.reason.contains("no manifest record"));
    }

    /// Deleting bytes that are not there is a named error, not a silent success:
    /// "reclaimed" has to mean the space is gone.
    #[test]
    fn removing_a_segment_that_is_not_published_is_a_named_error() {
        let mut store = InMemorySegmentStore::new();
        assert!(matches!(
            store.remove_published(&SegmentId::new(7)),
            Err(CaptureError::SegmentMissing { .. })
        ));
    }
}
