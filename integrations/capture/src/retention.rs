//! Retention classification and references (WA06.P4.T4).
//!
//! Recording artifacts are governed like every other artifact: a reference
//! from a task, lesson or candidate pins the evidence (never garbage
//! collected), and an unreferenced artifact expires only after its class TTL.
//! The class also decides the redaction policy applied before the artifact
//! enters any context.

use serde::{Deserialize, Serialize};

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
}
