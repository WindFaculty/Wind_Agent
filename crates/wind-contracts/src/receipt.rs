//! `CommandReceipt` v1 (protocol-v1 §4). A receipt distinguishes *accepted
//! command* (state/receipt committed) from *operation completed* (side effect
//! status lives in `ToolResult.effect_status`).

use crate::error::ContractError;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use wind_domain::{CommandId, RuntimeError, SessionId, Timestamp};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptDisposition {
    Accepted,
    Rejected,
    Conflict,
    Duplicate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventCursor {
    pub session_id: SessionId,
    pub sequence: u64,
}

impl EventCursor {
    pub fn validate(&self) -> Result<(), ContractError> {
        if self.sequence < 1 {
            return Err(ContractError::field("sequence", "must be >= 1"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandReceipt {
    pub command_id: CommandId,
    pub disposition: ReceiptDisposition,
    pub committed_version: u64,
    pub event_cursor: Option<EventCursor>,
    #[serde(default)]
    pub result: Option<Value>,
    #[serde(default)]
    pub error: Option<RuntimeError>,
    pub received_at: Timestamp,
}

impl CommandReceipt {
    pub fn from_json_str(raw: &str) -> Result<Self, ContractError> {
        let receipt: CommandReceipt = serde_json::from_str(raw)?;
        receipt.validate()?;
        Ok(receipt)
    }

    pub fn to_json_string(&self) -> Result<String, ContractError> {
        Ok(serde_json::to_string(self)?)
    }

    pub fn validate(&self) -> Result<(), ContractError> {
        if let Some(cursor) = &self.event_cursor {
            cursor.validate()?;
        }
        if self.disposition == ReceiptDisposition::Accepted && self.error.is_some() {
            return Err(ContractError::field(
                "error",
                "accepted receipt must not carry an error",
            ));
        }
        Ok(())
    }
}
