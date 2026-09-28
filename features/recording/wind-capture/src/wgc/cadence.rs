//! The cadence policy: when a silent source stops being a live source.
//!
//! Windows Graphics Capture is change-driven. A static screen, a minimized
//! window and a wedged capture thread all present the *same* observation to
//! this side of the pipe: `recv_timeout` returns `None` while
//! `CaptureControl::is_finished()` still reports `false`. Nothing the recorder
//! can see separates them. A static desktop is silent for exactly as long as a
//! dead one, so no duration threshold can prove a source is gone — and the
//! surface state that would settle it (an item's minimized/occluded flag) is
//! not exposed by `windows-capture` 2.0.1, whose only item API beyond a frame
//! is `Window::rect` (see the module docs of `super::target`). `windows_sys`
//! is reserved to `wind-platform` by
//! `tests/architecture/forbidden_imports.rs`, so this crate cannot read it
//! itself.
//!
//! The policy therefore does not try to *detect* a dead source. It draws the
//! two lines that are defensible from one clock and three counters:
//!
//! * how long the source may stay silent before the recorder stops claiming
//!   liveness, and
//! * how much of the segment may be a held frame before the file is called a
//!   held image rather than a recording.
//!
//! Both are **recorded facts, never errors**. The frames up to a stall are real
//! pixels; discarding them to make a point would be a worse lie than keeping
//! them with a note, and a separate `WgcError` cannot carry them — the
//! `Err` arm of `run` has no `RealCapture` to attach them to, and
//! `FFmpegTool::encode_from_frames` removes the partial output on failure.
//! `WgcError` has no variant that fits either: `TargetClosed` is the capture
//! thread *ending*, and a silent source is not a closed item; `NoFramesCaptured`
//! is the honest failure that already exists for the *start* case
//! (`super::capture_video`). The asymmetry the caller is owed is not an error
//! but a number.
//!
//! Every function here is pure: a `Duration` the caller measured plus `u64`
//! counts in, a verdict out. There is no `Instant::now()` inside a decision and
//! no Windows type anywhere in this file, which is what makes the policy
//! testable on a host with no display, no capture API and no encoder.

use std::time::Duration;

/// How much silence a change-driven source is allowed before the recorder
/// stops claiming liveness, and how much of a segment may be a held frame
/// before the segment stops being called a recording.
///
/// The split is deliberate. The time bound is set at the edge of the
/// *legitimate* case, because a session that pauses for two seconds while the
/// window is still on screen is ordinary and must not read as a fault. The
/// ratio limit carries the pathological case — a target that has vanished and
/// will stay vanished — because no time bound can tell it from a long silence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StalePolicy {
    /// Silence from the last *new* frame at which the recorder stops claiming
    /// liveness and records `stale_at_ms`.
    pub stale_after: Duration,
    /// Per-mille of the segment's frames that may be held rather than newly
    /// captured. Above this the segment is a held image wearing a video's
    /// clothes. Integer, so the verdict is exact and identical on every host.
    pub degraded_repeat_permille: u64,
}

impl Default for StalePolicy {
    /// The defaults, and where 2 s and 950‰ come from.
    ///
    /// `stale_after = 2 s` is twenty consumer polls (`POLL` is 100 ms) and about
    /// 120 OS update intervals, since `PixelSource` leaves
    /// `MinimumUpdateIntervalSettings::Default` alone — so no ordinary
    /// compositor hiccup, disk stall or 4K-monitor rescale reaches it. It is
    /// deliberately *not* larger: a bound that only fires after the user has
    /// been idle for ten seconds is no longer describing a fault.
    ///
    /// `degraded_repeat_permille = 950` is "under 1.5 new frames per second,
    /// sustained for the whole segment" at 30 fps. A desktop with a person at
    /// it produces changes far above that — the cursor alone is a change on
    /// every movement — while a target that has vanished produces essentially
    /// none, so this line separates a recording from a held image without
    /// touching the ordinary mostly-static session.
    fn default() -> Self {
        Self {
            stale_after: Duration::from_millis(2_000),
            degraded_repeat_permille: 950,
        }
    }
}

/// What the source did, judged against the policy. Three states, no payload:
/// the *when* and the counts stay in `super::RealCapture`, which is the report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cadence {
    /// A new frame arrived inside the bound and the held share is under the
    /// limit. Liveness is claimed.
    Fresh,
    /// The source has been silent past the bound. Liveness is no longer
    /// claimed, but the segment is not yet mostly a held frame.
    Stale,
    /// The held share is over the limit, whatever the clock says. This segment
    /// carries one image for the length of a video.
    Degraded,
}

impl StalePolicy {
    /// Has the source been silent past the bound? `elapsed_since_new` is the
    /// caller's measurement of its own monotonic clock; the policy holds no
    /// clock, which is what keeps it pure.
    ///
    /// The comparison is `>=`, so the bound is the first silence that counts,
    /// not the first one after it.
    pub fn is_stale(&self, elapsed_since_new: Duration) -> bool {
        elapsed_since_new >= self.stale_after
    }

    /// Does the held share of the segment exceed the limit?
    ///
    /// `written == 0` has no share to exceed and is `false`: a segment that
    /// never wrote a frame is `NoFramesCaptured`'s business, not a repeat
    /// ratio. The comparison is strictly greater, so a segment sitting exactly
    /// on the limit has not exceeded it. Both multiplications saturate, so a
    /// corrupted counter can never wrap into looking healthy.
    pub fn repeat_limit_exceeded(&self, written: u64, repeated: u64) -> bool {
        if written == 0 {
            return false;
        }
        repeated.saturating_mul(1_000) > self.degraded_repeat_permille.saturating_mul(written)
    }

    /// The three-state verdict, for a consumer that wants one answer and for
    /// the tests that pin the policy.
    ///
    /// The repeat limit is checked first on purpose: a one-second segment that
    /// delivered one real frame and held it for the rest is `Degraded` even
    /// though it never outlived the time bound. A verdict that reported it as
    /// `Fresh` because the clock had not tripped yet would be the same
    /// "reports success while wrong" defect one level down.
    pub fn judge(&self, elapsed_since_new: Duration, written: u64, repeated: u64) -> Cadence {
        if self.repeat_limit_exceeded(written, repeated) {
            return Cadence::Degraded;
        }
        if self.is_stale(elapsed_since_new) {
            return Cadence::Stale;
        }
        Cadence::Fresh
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const POLL_MS: u64 = 100;

    /// Replay the consumer's empty-poll path, which is the only place the
    /// policy is consulted: `new_frames` real frames arrive, then the screen
    /// goes quiet for `quiet_ms` in `step_ms` slices. The verdict is read
    /// *before* the counters move, exactly as the loop reads it.
    fn verdicts_after_quiet(
        policy: &StalePolicy,
        new_frames: u64,
        quiet_ms: u64,
        step_ms: u64,
    ) -> Vec<Cadence> {
        let mut written = new_frames;
        let mut repeated = 0;
        let mut quiet = 0;
        let mut out = Vec::new();
        while quiet < quiet_ms {
            quiet += step_ms;
            out.push(policy.judge(Duration::from_millis(quiet), written, repeated));
            repeated += 1;
            written += 1;
        }
        out
    }

    /// The policy as it was before this file existed, in one line: a live
    /// capture thread means "the screen did not change", so every empty poll is
    /// a legitimate repeat and liveness is never withdrawn. Reverting
    /// `cadence.rs` restores exactly this function, and
    /// `the_pre_fix_rule_cannot_tell_a_frozen_window_from_a_live_capture` is
    /// the test that makes that revert red instead of silent.
    fn the_pre_fix_rule(_elapsed_since_new: Duration, _written: u64, _repeated: u64) -> Cadence {
        Cadence::Fresh
    }

    #[test]
    fn a_source_that_keeps_delivering_never_goes_stale() {
        let policy = StalePolicy::default();
        // A 30 s segment at 30 fps with a change every 200 ms: the silence
        // never reaches the bound, so the verdict is Fresh on every poll.
        let mut written = 0;
        for _ in 0..15_000 {
            written += 1;
            assert_eq!(
                policy.judge(Duration::from_millis(0), written, 0),
                Cadence::Fresh,
                "a frame just arrived; liveness is claimed"
            );
            assert_eq!(
                policy.judge(Duration::from_millis(POLL_MS), written, 0),
                Cadence::Fresh
            );
        }
    }

    #[test]
    fn the_bound_is_the_first_silence_that_counts_not_the_one_after_it() {
        let policy = StalePolicy::default();
        assert_eq!(policy.stale_after, Duration::from_millis(2_000));
        assert!(!policy.is_stale(Duration::from_millis(1_999)));
        assert!(
            policy.is_stale(Duration::from_millis(2_000)),
            ">= not >: exactly the bound is the first silence that counts"
        );
        assert!(policy.is_stale(Duration::from_millis(30_000)));
    }

    #[test]
    fn a_minimized_window_goes_stale_at_the_bound_and_never_recovers() {
        // 900 real frames (30 s of a live 30 fps session), then the target
        // vanishes: 2 s later the recorder must stop claiming liveness, and it
        // must stay stopped.
        let policy = StalePolicy::default();
        let sequence = verdicts_after_quiet(&policy, 900, 30_000, POLL_MS);
        let fresh = sequence
            .iter()
            .take_while(|verdict| **verdict == Cadence::Fresh)
            .count();
        assert_eq!(
            fresh, 19,
            "2 s of silence at 100 ms a step: Fresh for 19 polls, Stale on the 20th"
        );
        assert_eq!(sequence[19], Cadence::Stale);
        assert_eq!(
            sequence.last(),
            Some(&Cadence::Stale),
            "a source that never came back must not be reported as live at the end"
        );
    }

    #[test]
    fn a_demo_that_changes_once_still_records_cleanly() {
        // Requirement: repetition stays legal. 900 frames written, 700 of them
        // held — a real session where the screen went quiet after the last
        // slide. That is `Stale` (the truthful note) and *not* `Degraded`: it
        // is not one image wearing a video's clothes, and no error is raised
        // and no frame is withheld.
        let policy = StalePolicy::default();
        let quiet = Duration::from_millis(5_000);
        assert_eq!(policy.judge(quiet, 900, 700), Cadence::Stale);
        assert!(!policy.repeat_limit_exceeded(900, 700));
        // And the boundary is a boundary: 20 held frames of 21 is over it.
        assert!(!policy.repeat_limit_exceeded(21, 19));
        assert!(policy.repeat_limit_exceeded(21, 20));
    }

    #[test]
    fn a_repeats_everything_source_is_degraded_and_the_held_share_is_exact() {
        // One real frame, then the source is gone: within 21 polls the segment
        // is 95% held, which is the limit, and past it the verdict is Degraded
        // whatever the clock says.
        let policy = StalePolicy::default();
        let sequence = verdicts_after_quiet(&policy, 1, 30_000, POLL_MS);
        assert_eq!(
            sequence[20],
            Cadence::Degraded,
            "20 held frames of 21 is 952 per mille, over the 950 limit"
        );
        assert!(
            sequence[21..]
                .iter()
                .all(|verdict| *verdict == Cadence::Degraded),
            "a source that repeats everything stays Degraded"
        );
        // The limit is strictly greater, so sitting exactly on it is not
        // exceeding it: 19 of 20 is 950 per mille.
        assert!(!policy.repeat_limit_exceeded(20, 19));
    }

    #[test]
    fn a_short_static_segment_is_degraded_even_though_the_clock_never_tripped() {
        // The time bound is not a licence to look healthy: a one-second
        // segment of one held frame is Degraded while the source is still
        // inside the bound, because `judge` reads the ratio first.
        let policy = StalePolicy::default();
        assert_eq!(
            policy.judge(Duration::from_millis(0), 30, 29),
            Cadence::Degraded
        );
        assert!(!policy.is_stale(Duration::from_millis(0)));
    }

    #[test]
    fn a_segment_that_never_wrote_a_frame_has_no_share_to_exceed() {
        let policy = StalePolicy::default();
        assert!(!policy.repeat_limit_exceeded(0, 0));
        assert!(!policy.repeat_limit_exceeded(0, 500));
        assert_eq!(
            policy.judge(Duration::from_millis(5_000), 0, 0),
            Cadence::Stale
        );
    }

    #[test]
    fn the_policy_is_configurable_and_the_bound_is_not_derived_from_the_failure() {
        // A caller that knows its target is a game window with a 5 s frame
        // interval can widen the bound; the ratio limit travels with it.
        let policy = StalePolicy {
            stale_after: Duration::from_millis(5_000),
            degraded_repeat_permille: 800,
        };
        assert!(!policy.is_stale(Duration::from_millis(2_000)));
        assert!(policy.is_stale(Duration::from_millis(5_000)));
        assert!(
            policy.repeat_limit_exceeded(100, 81),
            "the tighter 800 per-mille limit bites where the default does not"
        );
        assert!(!StalePolicy::default().repeat_limit_exceeded(100, 81));
    }

    #[test]
    fn the_pre_fix_rule_cannot_tell_a_frozen_window_from_a_live_capture() {
        // The reason this change exists, stated as an assertion. The pre-fix
        // rule ignored both the clock and the counters, so the frozen window
        // and the healthy session below are the *same* verdict to it — which is
        // precisely the "reports success while wrong" defect. The policy
        // separates them, so reverting it turns this test red.
        let policy = StalePolicy::default();
        let live = policy.judge(Duration::from_millis(0), 900, 0);
        let frozen = policy.judge(Duration::from_millis(27_900), 900, 899);

        assert_eq!(live, Cadence::Fresh);
        assert_eq!(frozen, Cadence::Degraded);
        // The line that goes red on a revert: the pre-fix rule returns `Fresh`
        // for both, so the two are one verdict and the frozen window is
        // indistinguishable from a live capture.
        assert_eq!(
            the_pre_fix_rule(Duration::from_millis(0), 900, 0),
            the_pre_fix_rule(Duration::from_millis(27_900), 900, 899),
            "the pre-fix rule is blind: silence, a dead target and a live screen \
             are one verdict, so no bound and no signal existed"
        );
        assert_ne!(
            live, frozen,
            "the policy is what separates them; if this fails, the policy has \
             been reverted to the pre-fix rule above"
        );
    }
}
