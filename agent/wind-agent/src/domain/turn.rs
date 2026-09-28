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

/// The one formula for a transcript message id.
///
/// Transcript uniqueness is `UNIQUE(turn_id, ordinal)`, so every writer of a
/// `TurnMessage` must derive the same string or it will silently write a
/// second row for the same ordinal. The formula used to be written out three
/// times — `facade::create_turn` (ordinal 0), `facade::message_id` and
/// `execution/response_commit.rs` — and changing one did not change the
/// others.
pub fn message_id(turn_id: &TurnId, ordinal: u64) -> String {
    format!(
        "msg_{}_{ordinal}",
        turn_id.as_str().trim_start_matches(TurnId::PREFIX)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_id_formula_is_fixed() {
        let turn = TurnId::new("trn_01JABCDEF").expect("well-formed turn id");
        assert_eq!(message_id(&turn, 0), "msg_01JABCDEF_0");
        assert_eq!(message_id(&turn, 7), "msg_01JABCDEF_7");
    }

    /// Every ordinal of one turn must produce a distinct id, so
    /// `UNIQUE(turn_id, ordinal)` is never violated by the id itself.
    #[test]
    fn message_ids_do_not_collide_within_a_turn() {
        let turn = TurnId::new("trn_01JABCDEF").expect("well-formed turn id");
        let mut ids: Vec<String> = (0..64).map(|ordinal| message_id(&turn, ordinal)).collect();
        let before = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(before, ids.len(), "two ordinals produced the same id");
    }
}
