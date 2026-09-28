/// The reason an in-flight attempt is closed as `INTERRUPTED -> FAILED`.
///
/// It is a constant and a log field, not a column: `task_attempt_history`
/// (0011:228) has `from_state`/`to_state` and no `reason`. The pair the brief
/// asks for is written verbatim; the distinct reason has no place to live and
/// needs a migration to get one. Recorded here so the next reader does not
/// grep for it.
pub const INTERRUPTED_BY_RESTART: &str = "interrupted_by_restart";

/// The two states a restart-closed attempt moves between.
pub const INTERRUPTED_FROM_STATE: &str = "INTERRUPTED";
/// `AttemptState::Failed`, spelled for the history table.
pub const INTERRUPTED_TO_STATE: &str = "FAILED";

/// Why a fenced write did not land.
///
/// A lost race is a normal outcome, so it is not an error (house CAS idiom, see
/// `control.rs:129-175`) and never a panic. The reason travels with it because
/// the three cases need three different reactions: re-read and retry, drop a
/// zombie, or treat the write as a replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FenceLoss {
    /// Another writer won; the row moved on.
    LostRace,
    /// A newer attempt of the same task was dispatched at `current`.
    StaleGeneration { presented: u64, current: u64 },
    /// The assignment still exists but its lease is no longer `ACTIVE` —
    /// expired, released or fenced. Nothing may complete under it any more.
    FencedAssignment { generation: u64 },
    /// The task is terminal. No transition leaves a terminal state.
    Terminal,
    /// No assignment exists for that id.
    UnknownAssignment,
}

impl FenceLoss {
    /// Stable machine-readable tag for logs and receipts.
    pub const fn as_str(self) -> &'static str {
        match self {
            FenceLoss::LostRace => "lost_race",
            FenceLoss::StaleGeneration { .. } => "stale_generation",
            FenceLoss::FencedAssignment { .. } => "fenced_assignment",
            FenceLoss::Terminal => "terminal",
            FenceLoss::UnknownAssignment => "unknown_assignment",
        }
    }
}

/// The outcome of a compare-and-set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fence {
    Applied,
    Refused(FenceLoss),
}

impl Fence {
    pub const fn is_applied(self) -> bool {
        matches!(self, Fence::Applied)
    }

    pub const fn loss(self) -> Option<FenceLoss> {
        match self {
            Fence::Applied => None,
            Fence::Refused(loss) => Some(loss),
        }
    }
}
