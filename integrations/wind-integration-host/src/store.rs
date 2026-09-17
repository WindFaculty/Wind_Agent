//! Durable-operation port for the execution gate.
//!
//! The gate persists an operation before dispatch and a receipt after the
//! effect. This crate ships an in-memory implementation; the SQLite binding is
//! a composition-root concern (same split WA04 used for its repositories).

use std::collections::BTreeMap;

use thiserror::Error;

use wind_integration_sdk::Receipt;

use crate::gate::GatePhase;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum StoreError {
    #[error("operation {0} was not found")]
    UnknownOperation(String),
}

/// One persisted gate operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationRecord {
    pub operation_id: String,
    pub attempt_id: String,
    pub tool: String,
    pub tool_version: u32,
    pub integration_id: String,
    pub holder: String,
    pub phase: GatePhase,
    pub resources: Vec<String>,
    pub lease_ids: Vec<String>,
}

/// Persistence port used by [`crate::gate::ExecutionGate`].
pub trait GateStore {
    fn put_operation(&mut self, record: OperationRecord);
    fn update_phase(&mut self, operation_id: &str, phase: GatePhase) -> Result<(), StoreError>;
    fn operation(&self, operation_id: &str) -> Option<&OperationRecord>;
    fn put_receipt(&mut self, receipt: Receipt);
    fn receipt(&self, operation_id: &str) -> Option<&Receipt>;
    fn receipts(&self) -> Vec<Receipt>;
    fn operations(&self) -> Vec<OperationRecord>;
}

/// Deterministic in-memory store used by the conformance tests.
#[derive(Debug, Default, Clone)]
pub struct MemoryGateStore {
    operations: BTreeMap<String, OperationRecord>,
    receipts: BTreeMap<String, Receipt>,
}

impl MemoryGateStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl GateStore for MemoryGateStore {
    fn put_operation(&mut self, record: OperationRecord) {
        self.operations.insert(record.operation_id.clone(), record);
    }

    fn update_phase(&mut self, operation_id: &str, phase: GatePhase) -> Result<(), StoreError> {
        match self.operations.get_mut(operation_id) {
            Some(record) => {
                record.phase = phase;
                Ok(())
            }
            None => Err(StoreError::UnknownOperation(operation_id.to_string())),
        }
    }

    fn operation(&self, operation_id: &str) -> Option<&OperationRecord> {
        self.operations.get(operation_id)
    }

    fn put_receipt(&mut self, receipt: Receipt) {
        self.receipts.insert(receipt.operation_id.clone(), receipt);
    }

    fn receipt(&self, operation_id: &str) -> Option<&Receipt> {
        self.receipts.get(operation_id)
    }

    fn receipts(&self) -> Vec<Receipt> {
        self.receipts.values().cloned().collect()
    }

    fn operations(&self) -> Vec<OperationRecord> {
        self.operations.values().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wind_integration_sdk::fixtures;

    #[test]
    fn operations_and_receipts_roundtrip() {
        let mut store = MemoryGateStore::new();
        store.put_operation(OperationRecord {
            operation_id: "op_1".to_string(),
            attempt_id: "att_1".to_string(),
            tool: "browser.observe".to_string(),
            tool_version: 1,
            integration_id: "browser".to_string(),
            holder: "w1".to_string(),
            phase: GatePhase::Validated,
            resources: vec!["browser_tab:fixture".to_string()],
            lease_ids: vec![],
        });
        store.update_phase("op_1", GatePhase::Dispatching).unwrap();
        assert_eq!(
            store.operation("op_1").unwrap().phase,
            GatePhase::Dispatching
        );
        assert!(store.update_phase("missing", GatePhase::Failed).is_err());
        store.put_receipt(fixtures::succeeded_receipt("op_1"));
        assert_eq!(store.receipt("op_1").unwrap().status, wind_integration_sdk::ReceiptStatus::Succeeded);
        assert_eq!(store.receipts().len(), 1);
        assert_eq!(store.operations().len(), 1);
    }
}
