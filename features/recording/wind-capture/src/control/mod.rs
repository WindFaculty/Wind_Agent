//! Capture control surface (WA06.P1.T3, WA06.P4.T1).
//!
//! `control` owns the recording command vocabulary and the idempotency ledger.
//! The worker executes commands; this module guarantees that a replayed
//! command returns the first receipt instead of applying a second effect.

pub mod recording;

pub use recording::{
    CaptureTarget, ControlReceipt, Marker, RecordingSpec, RecordingState, StopReason, TargetKind,
};

use std::collections::BTreeMap;

use crate::error::CaptureError;

/// The recording control commands exposed to the integration gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordingCommand {
    Start,
    Pause,
    Resume,
    Stop,
    Status,
    Marker,
}

impl RecordingCommand {
    pub fn as_str(self) -> &'static str {
        match self {
            RecordingCommand::Start => "start",
            RecordingCommand::Pause => "pause",
            RecordingCommand::Resume => "resume",
            RecordingCommand::Stop => "stop",
            RecordingCommand::Status => "status",
            RecordingCommand::Marker => "marker",
        }
    }

    /// Commands that change state must carry an idempotency key.
    pub fn requires_request_id(self) -> bool {
        !matches!(self, RecordingCommand::Status)
    }
}

/// Records the first receipt for each command. The key is the operation
/// together with the request id, so a replay of the *same* command returns its
/// first receipt while a different command that reuses the id is a different
/// command and is never swallowed.
///
/// In-process only: the ledger is not `Serialize`, so a restarted capture
/// process forgets every key. It grows without bound for the life of the
/// worker; neither is addressed here.
#[derive(Debug, Clone, Default)]
pub struct IdempotencyLedger {
    receipts: BTreeMap<(String, String), ControlReceipt>,
}

impl IdempotencyLedger {
    pub fn new() -> Self {
        Self::default()
    }

    /// The first receipt `operation` produced under `request_id`, if it ran.
    pub fn lookup(&self, operation: &str, request_id: &str) -> Option<ControlReceipt> {
        self.receipts
            .get(&(operation.to_string(), request_id.to_string()))
            .cloned()
    }

    /// Remember a receipt under `operation` + `request_id`. A second receipt for
    /// the same pair is dropped so the first one stays authoritative, and a
    /// reused `request_id` under another operation gets its own entry.
    pub fn record(
        &mut self,
        operation: &str,
        request_id: &str,
        receipt: ControlReceipt,
    ) -> Result<(), CaptureError> {
        if request_id.trim().is_empty() {
            return Err(CaptureError::InvalidRequest(
                "request_id must not be empty for a mutating command".to_string(),
            ));
        }
        self.receipts
            .entry((operation.to_string(), request_id.to_string()))
            .or_insert(receipt);
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.receipts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.receipts.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replayed_request_returns_the_first_receipt() {
        let mut ledger = IdempotencyLedger::new();
        let receipt = ControlReceipt::new("ses_1", "start", RecordingState::Recording, true);
        ledger.record("start", "req_1", receipt.clone()).unwrap();
        // A second record keeps the first receipt.
        ledger
            .record(
                "start",
                "req_1",
                ControlReceipt::new("ses_1", "start", RecordingState::Recording, true),
            )
            .unwrap();
        assert_eq!(ledger.lookup("start", "req_1"), Some(receipt));
        assert_eq!(ledger.len(), 1);
    }

    #[test]
    fn an_empty_request_id_is_rejected_for_mutating_commands() {
        let mut ledger = IdempotencyLedger::new();
        assert!(RecordingCommand::Start.requires_request_id());
        assert!(!RecordingCommand::Status.requires_request_id());
        assert!(ledger
            .record(
                "start",
                "",
                ControlReceipt::new("ses_1", "start", RecordingState::Recording, true)
            )
            .is_err());
    }

    /// A request id reused by a different command is a different command: the
    /// earlier receipt must not swallow it.
    #[test]
    fn a_reused_request_id_under_another_operation_is_not_swallowed() {
        let mut ledger = IdempotencyLedger::new();
        ledger
            .record(
                "pause",
                "req_1",
                ControlReceipt::new("ses_1", "pause", RecordingState::Paused, true),
            )
            .unwrap();
        assert!(ledger.lookup("pause", "req_1").is_some());
        assert_eq!(ledger.lookup("stop", "req_1"), None);

        let stopped = ControlReceipt::new("ses_1", "stop", RecordingState::Stopped, true);
        ledger.record("stop", "req_1", stopped.clone()).unwrap();
        assert_eq!(ledger.lookup("stop", "req_1"), Some(stopped));
        // The pause receipt is still its own command's first receipt.
        assert_eq!(
            ledger.lookup("pause", "req_1").map(|receipt| receipt.state),
            Some(RecordingState::Paused)
        );
        assert_eq!(ledger.len(), 2);
    }
}
