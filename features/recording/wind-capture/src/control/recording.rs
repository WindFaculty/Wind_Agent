//! Recording state machine and control vocabulary (WA06.P1.T3).
//!
//! Control is idempotent: replaying `start`, `marker` or `stop` never creates a
//! second recording or a duplicate marker. The state machine only moves along
//! declared edges.

use serde::{Deserialize, Serialize};

use crate::audio::AudioRoute;
use crate::error::CaptureError;
use crate::profile::QualityProfile;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RecordingState {
    Idle,
    Recording,
    Paused,
    Stopped,
}

impl RecordingState {
    pub fn as_str(self) -> &'static str {
        match self {
            RecordingState::Idle => "idle",
            RecordingState::Recording => "recording",
            RecordingState::Paused => "paused",
            RecordingState::Stopped => "stopped",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, RecordingState::Stopped)
    }
}

/// Why a recording stopped. Every stop carries a finite, explicit reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StopReason {
    Requested,
    LowDisk,
    TargetChanged,
    DeviceLost,
    GpuReset,
    EmergencyStop,
    GrantRevoked,
}

impl StopReason {
    pub fn as_str(self) -> &'static str {
        match self {
            StopReason::Requested => "requested",
            StopReason::LowDisk => "low_disk",
            StopReason::TargetChanged => "target_changed",
            StopReason::DeviceLost => "device_lost",
            StopReason::GpuReset => "gpu_reset",
            StopReason::EmergencyStop => "emergency_stop",
            StopReason::GrantRevoked => "grant_revoked",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TargetKind {
    Monitor,
    Window,
    Region,
}

impl TargetKind {
    /// The grant scheme token for this kind. Lowercase and identical to the
    /// `target_kind` argument the adapter accepts (`monitor` / `window` /
    /// `region`), so a grant and the request that spends it are spelled the
    /// same way.
    pub fn as_str(self) -> &'static str {
        match self {
            TargetKind::Monitor => "monitor",
            TargetKind::Window => "window",
            TargetKind::Region => "region",
        }
    }
}

/// The capture target identity. It is pinned at start and never changed
/// implicitly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureTarget {
    pub target_id: String,
    pub kind: TargetKind,
    pub title: String,
}

impl CaptureTarget {
    pub fn new(target_id: impl Into<String>, kind: TargetKind, title: impl Into<String>) -> Self {
        Self {
            target_id: target_id.into(),
            kind,
            title: title.into(),
        }
    }

    /// The grant resource this target requires: `screen:<target_id>`, the same
    /// shape as [`AudioRoute::resource`].
    ///
    /// The kind is deliberately **not** in the resource, and the reason is the
    /// gate's shape, not laziness. The integration gate mints one grant and one
    /// lease identity per tool, from the tool's static `ResourceRequirement` —
    /// there is no per-call template that could vary by target kind
    /// (`resolve_resource_name` supports a single whole-string `{{field}}`).
    /// So a kind-qualified resource here would leave the gate minting
    /// `screen:<id>` while the worker demanded `monitor:<id>`: the granted
    /// identity would no longer equal the leased one, and every host-gated start
    /// would fail closed.
    ///
    /// What that leaves open, and how it is closed instead: a grant covers a
    /// *display id*, not a surface type, so one id could in principle be spent
    /// on a different kind. In practice the id namespace already separates them
    /// (`monitor-1` is a monitor, `win-9` is a window), and an unknown
    /// `target_kind` no longer falls back to a monitor — `adapter.rs` refuses it
    /// with `InvalidRequest` before a spec is ever built. So the typo that
    /// mattered is closed at the parse boundary, which is the only place a
    /// caller-controlled kind is actually read.
    pub fn resource(&self) -> String {
        format!("screen:{}", self.target_id)
    }
}

/// Everything needed to start one recording.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordingSpec {
    pub recording_id: String,
    pub target: CaptureTarget,
    pub audio_routes: Vec<AudioRoute>,
    pub profile: QualityProfile,
    pub output_dir: String,
    pub segment_max_ms: u64,
    pub segment_max_bytes: u64,
}

impl RecordingSpec {
    pub fn new(
        recording_id: impl Into<String>,
        target: CaptureTarget,
        profile: QualityProfile,
    ) -> Self {
        Self {
            recording_id: recording_id.into(),
            target,
            audio_routes: Vec::new(),
            profile,
            output_dir: String::new(),
            segment_max_ms: 10_000,
            segment_max_bytes: 256 * 1024 * 1024,
        }
    }

    pub fn with_audio_routes(mut self, routes: Vec<AudioRoute>) -> Self {
        self.audio_routes = routes;
        self
    }

    pub fn with_output_dir(mut self, dir: impl Into<String>) -> Self {
        self.output_dir = dir.into();
        self
    }

    pub fn with_segment_limits(mut self, max_ms: u64, max_bytes: u64) -> Self {
        self.segment_max_ms = max_ms;
        self.segment_max_bytes = max_bytes;
        self
    }

    pub fn validate(&self) -> Result<(), CaptureError> {
        if self.recording_id.trim().is_empty() {
            return Err(CaptureError::InvalidRequest(
                "recording_id must not be empty".to_string(),
            ));
        }
        self.profile.validate()?;
        if self.segment_max_ms == 0 || self.segment_max_bytes == 0 {
            return Err(CaptureError::InvalidRequest(
                "segment limits must be non-zero".to_string(),
            ));
        }
        Ok(())
    }
}

/// An idempotent marker placed on the recording timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Marker {
    pub marker_id: String,
    pub label: String,
    pub at_ms: u64,
}

/// What the caller gets back from every control call.
///
/// Three outcomes are distinguishable, and callers need all three:
/// `applied && !replayed` is a new effect; `replayed` is an idempotent replay
/// returning the first receipt; `!applied && !replayed` is a no-op because the
/// state was already correct. `applied` alone cannot tell the last two apart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlReceipt {
    pub recording_id: String,
    pub operation: String,
    pub state: RecordingState,
    pub applied: bool,
    /// True only when this receipt came from the idempotency ledger. Set by
    /// `replay()` and nowhere else.
    #[serde(default)]
    pub replayed: bool,
    pub detail: Option<String>,
}

impl ControlReceipt {
    pub fn new(
        recording_id: impl Into<String>,
        operation: impl Into<String>,
        state: RecordingState,
        applied: bool,
    ) -> Self {
        Self {
            recording_id: recording_id.into(),
            operation: operation.into(),
            state,
            applied,
            replayed: false,
            detail: None,
        }
    }

    pub fn replay(mut self) -> Self {
        self.applied = false;
        self.replayed = true;
        self.detail = Some("idempotent replay; no new effect".to_string());
        self
    }

    /// True when the command did nothing because the state already matched.
    pub fn is_noop(&self) -> bool {
        !self.applied && !self.replayed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wind_security::grants::{check, GrantDecision, GrantRequirement, GrantScope, GrantSet};

    /// The grant set the worker is handed, holding exactly one resource.
    fn grants_for(resource: &str) -> GrantSet {
        GrantSet {
            grants: vec![wind_security::grants::ResourceGrant {
                grant_id: "g1".to_string(),
                resource: resource.to_string(),
                scope: GrantScope::Shared,
                lease_id: None,
                fencing_token: None,
                expires_at_ms: None,
            }],
        }
    }

    /// The check the worker runs before it captures anything
    /// (`worker::require_grant`).
    fn allowed(grants: &GrantSet, target: &CaptureTarget) -> bool {
        check(
            grants,
            &GrantRequirement {
                resource: target.resource(),
                scope: GrantScope::Shared,
            },
            0,
        )
        .is_allowed()
    }

    #[test]
    fn a_spec_validates_its_identity_and_profile() {
        let target = CaptureTarget::new("monitor-1", TargetKind::Monitor, "Primary");
        let spec = RecordingSpec::new("ses_1", target, QualityProfile::efficient());
        assert!(spec.validate().is_ok());

        let mut empty = spec.clone();
        empty.recording_id = "  ".to_string();
        assert!(empty.validate().is_err());
    }

    #[test]
    fn a_replay_receipt_is_marked_not_applied() {
        let receipt =
            ControlReceipt::new("ses_1", "start", RecordingState::Recording, true).replay();
        assert!(!receipt.applied);
        assert!(receipt.detail.is_some());
    }

    /// The grant names a *display*, and the resource is what the gate can mint.
    ///
    /// The kind is spelled by the adapter's `target_kind` argument and refused
    /// when it is not one of the three, so it is decided at the parse boundary
    /// rather than smuggled through the grant.
    #[test]
    fn a_grant_names_the_display_it_covers_and_the_kind_is_spelled_separately() {
        let monitor = CaptureTarget::new("disp-7", TargetKind::Monitor, "Primary");
        assert_eq!(monitor.resource(), "screen:disp-7");
        assert_eq!(TargetKind::Window.as_str(), "window");
        assert_eq!(TargetKind::Region.as_str(), "region");
        // The resource must be the one the integration gate derives from the
        // tool's `ResourceRequirement::new("screen", "{{target_id}}", …)`.
        // `wind-integration-host` is not a dependency of this crate, so the
        // coupling is pinned by the literal the gate is given instead.
        assert_eq!(monitor.resource(), "screen:disp-7");
        assert!(
            !monitor.resource().contains(monitor.kind.as_str()),
            "the kind must not leak into a resource the gate cannot mint"
        );
    }

    /// A grant covers one display id. A different id is a different permission,
    /// which is the property that actually stops one caller from recording
    /// another's target.
    #[test]
    fn a_grant_for_one_display_does_not_authorise_another() {
        let held = CaptureTarget::new("monitor-1", TargetKind::Monitor, "t");
        let asked = CaptureTarget::new("monitor-2", TargetKind::Monitor, "t");
        assert_ne!(held.resource(), asked.resource());
        assert!(
            !allowed(&grants_for(&held.resource()), &asked),
            "a grant for one display must not authorise another"
        );
        assert!(allowed(&grants_for(&held.resource()), &held));
    }

    /// The kind is a real part of the pinned target — it is stored, compared and
    /// carried into the session, so a target cannot be swapped to a different
    /// kind while keeping the same grant and id.
    #[test]
    fn a_target_pins_its_kind_not_only_its_id() {
        let monitor = CaptureTarget::new("id-9", TargetKind::Monitor, "t");
        let window = CaptureTarget::new("id-9", TargetKind::Window, "t");
        assert_ne!(monitor, window, "same id, different kind, different target");
        // The worker pins the whole `CaptureTarget` and compares it with
        // `PartialEq`, so this is what `on_target_changed` keys on.
        assert_eq!(window, window.clone());
    }

    /// A blank `target_id` still yields a resource, never a bare or ambiguous
    /// one, and it authorises nothing that was not granted for that exact
    /// string. Failing that way is correct: the grant is what names the target.
    #[test]
    fn a_blank_target_id_still_produces_a_qualified_resource() {
        let blank = CaptureTarget::new("  ", TargetKind::Monitor, "t");
        assert_eq!(blank.resource(), "screen:  ");
        assert!(matches!(
            check(
                &grants_for("screen:x"),
                &GrantRequirement {
                    resource: blank.resource(),
                    scope: GrantScope::Shared,
                },
                0,
            ),
            GrantDecision::Denied { .. }
        ));
    }
}
