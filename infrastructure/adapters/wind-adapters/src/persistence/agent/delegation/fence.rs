/// The reason an in-flight attempt is closed as `INTERRUPTED -> FAILED`.
///
/// It is the one closure that is not a transition anybody made: the attempt row
/// was still open when the process stopped, so there is no `from` and no `to`
/// that says why. The synthetic pair keeps the row the same shape as every
/// other, and the reason itself lives in `task_attempt_history.reason`
/// (migration 0013) — a column, written in the same transaction as the row, so
/// it survives rotation and can be queried. It used to be a `tracing` field
/// only, which is an audit trail nobody can ask a question of.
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
