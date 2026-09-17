//! Turn inputs and the durable handles a turn creation/cancellation returns.

use crate::events::EventPointer;
use serde::{Deserialize, Serialize};
use wind_kernel::TurnId;

/// User input for one turn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TurnInput {
    pub text: String,
}

/// Turn + user message created inside the caller's transaction.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnCreation {
    pub turn_id: TurnId,
    pub message_id: String,
    pub ordinal: u64,
    pub event: EventPointer,
}

/// Turn cancellation performed inside a transaction.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnCancellation {
    pub turn_id: TurnId,
    pub cancelled_requests: Vec<String>,
    pub events: Vec<EventPointer>,
}

/// Recovery reconciliation counters.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InterruptReport {
    pub interrupted_requests: u64,
}

impl InterruptReport {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "interrupted_requests": self.interrupted_requests,
        })
    }
}
