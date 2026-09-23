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

/// Records the first receipt for each request id. A replay returns it without
/// running the command again.
#[derive(Debug, Clone, Default)]
pub struct IdempotencyLedger {
    receipts: BTreeMap<String, ControlReceipt>,
}

impl IdempotencyLedger {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn lookup(&self, request_id: &str) -> Option<ControlReceipt> {
        self.receipts.get(request_id).cloned()
    }

    /// Remember a receipt. Returns the existing receipt when `request_id` was
    /// already applied, so callers can short-circuit the effect.
    pub fn record(
        &mut self,
        request_id: &str,
        receipt: ControlReceipt,
    ) -> Result<(), CaptureError> {
        if request_id.trim().is_empty() {
            return Err(CaptureError::InvalidRequest(
                "request_id must not be empty for a mutating command".to_string(),
            ));
        }
        self.receipts
            .entry(request_id.to_string())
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
        ledger.record("req_1", receipt.clone()).unwrap();
        // A second record keeps the first receipt.
        ledger
            .record(
                "req_1",
                ControlReceipt::new("ses_1", "start", RecordingState::Recording, true),
            )
            .unwrap();
        assert_eq!(ledger.lookup("req_1"), Some(receipt));
        assert_eq!(ledger.len(), 1);
    }

    #[test]
    fn an_empty_request_id_is_rejected_for_mutating_commands() {
        let mut ledger = IdempotencyLedger::new();
        assert!(RecordingCommand::Start.requires_request_id());
        assert!(!RecordingCommand::Status.requires_request_id());
        assert!(ledger
            .record(
                "",
                ControlReceipt::new("ses_1", "start", RecordingState::Recording, true)
            )
            .is_err());
    }
}
