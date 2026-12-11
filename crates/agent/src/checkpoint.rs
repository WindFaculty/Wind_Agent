//! Host-backed turn checkpoint capture service (DES-G5-210).

use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;
use windagent_protocol::v3::{SessionId, TurnId};

/// Result of capturing a `turn_start` or `turn_end` checkpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedCheckpoint {
    pub checkpoint_id: String,
    pub files_changed: u64,
}

/// Host service that captures workspace snapshots at turn boundaries.
pub trait CheckpointService: Send + Sync {
    fn capture_turn_start<'a>(
        &'a self,
        session_id: &'a SessionId,
        turn_id: &'a TurnId,
        seq: u64,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<CapturedCheckpoint>, String>>;

    fn capture_turn_end<'a>(
        &'a self,
        session_id: &'a SessionId,
        turn_id: &'a TurnId,
        seq: u64,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<CapturedCheckpoint>, String>>;
}
