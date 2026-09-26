//! Durable-operation port for the execution gate.
//!
//! The gate persists an operation before dispatch and a receipt after the
//! effect. This crate ships an in-memory implementation; the SQLite binding is
//! a composition-root concern (same split WA04 used for its repositories).
//!
//! An `OperationRecord` carries the *intent* (tool, version, arguments, holder,
//! generation). That is what startup reconciliation reads to prove what an
//! interrupted dispatch was trying to do — without it, a crash window can only
//! be reported as UNKNOWN.

use std::collections::BTreeMap;

use thiserror::Error;

use wind_integration_sdk::Receipt;

use crate::gate::GatePhase;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum StoreError {
    #[error("operation {0} was not found")]
    UnknownOperation(String),
    #[error(
        "operation {operation_id} is already owned by generation {owned} (attempt {attempt_id})"
    )]
    GenerationConflict {
        operation_id: String,
        owned: u64,
        attempt_id: String,
    },
    #[error("corrupt store data: {0}")]
    Corrupt(String),
    #[error("store failure: {0}")]
    Backend(String),
}

/// One persisted gate operation.
#[derive(Debug, Clone, PartialEq)]
pub struct OperationRecord {
    pub operation_id: String,
    pub attempt_id: String,
    pub tool: String,
    pub tool_version: u32,
    pub integration_id: String,
    /// Worker/assignment identity that owns the leases.
    pub holder: String,
    /// Monotonic claim generation. A stale owner (lower generation) can never
    /// overwrite a newer claim on the same operation.
    pub generation: u64,
    /// The validated arguments the effect was dispatched with.
    pub arguments: serde_json::Value,
    pub phase: GatePhase,
    pub resources: Vec<String>,
    pub lease_ids: Vec<String>,
    pub started_at_ms: u64,
    pub updated_at_ms: u64,
}

impl OperationRecord {
    /// Whether the operation reached a phase where an external effect may have
    /// happened but no receipt was recorded.
    pub fn is_reconcile_candidate(&self) -> bool {
        matches!(
            self.phase,
            GatePhase::Prepared | GatePhase::Dispatching | GatePhase::Invoked
        )
    }
}

/// Persistence port used by [`crate::gate::ExecutionGate`]. Reads return owned
/// values so a SQL binding never has to leak a borrowed row.
pub trait GateStore {
    fn put_operation(&mut self, record: OperationRecord) -> Result<(), StoreError>;
    fn update_phase(&mut self, operation_id: &str, phase: GatePhase) -> Result<(), StoreError>;
    fn operation(&self, operation_id: &str) -> Result<Option<OperationRecord>, StoreError>;
    fn put_receipt(&mut self, receipt: Receipt) -> Result<(), StoreError>;
    fn receipt(&self, operation_id: &str) -> Result<Option<Receipt>, StoreError>;
    fn receipts(&self) -> Result<Vec<Receipt>, StoreError>;
    fn operations(&self) -> Result<Vec<OperationRecord>, StoreError>;

    /// Operations persisted but never receipted *or* left with an unsettled
    /// outcome, in start order: the startup reconciliation work list.
    fn pending_operations(&self) -> Result<Vec<OperationRecord>, StoreError> {
        let receipts = self.receipts()?;
        let mut pending: Vec<OperationRecord> = self
            .operations()?
            .into_iter()
            .filter(|record| {
                if !record.is_reconcile_candidate() {
                    return false;
                }
                match receipts
                    .iter()
                    .find(|receipt| receipt.operation_id == record.operation_id)
                {
                    None => true,
                    Some(receipt) => receipt.needs_reconcile(),
                }
            })
            .collect();
        pending.sort_by(|a, b| {
            a.started_at_ms
                .cmp(&b.started_at_ms)
                .then_with(|| a.operation_id.cmp(&b.operation_id))
        });
        Ok(pending)
    }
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
    fn put_operation(&mut self, record: OperationRecord) -> Result<(), StoreError> {
        if let Some(existing) = self.operations.get(&record.operation_id) {
            // A stale owner may never clobber a newer claim.
            if existing.generation > record.generation {
                return Err(StoreError::GenerationConflict {
                    operation_id: record.operation_id,
                    owned: existing.generation,
                    attempt_id: existing.attempt_id.clone(),
                });
            }
        }
        self.operations.insert(record.operation_id.clone(), record);
        Ok(())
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

    fn operation(&self, operation_id: &str) -> Result<Option<OperationRecord>, StoreError> {
        Ok(self.operations.get(operation_id).cloned())
    }

    fn put_receipt(&mut self, receipt: Receipt) -> Result<(), StoreError> {
        self.receipts.insert(receipt.operation_id.clone(), receipt);
        Ok(())
    }

    fn receipt(&self, operation_id: &str) -> Result<Option<Receipt>, StoreError> {
        Ok(self.receipts.get(operation_id).cloned())
    }

    fn receipts(&self) -> Result<Vec<Receipt>, StoreError> {
        Ok(self.receipts.values().cloned().collect())
    }

    fn operations(&self) -> Result<Vec<OperationRecord>, StoreError> {
        Ok(self.operations.values().cloned().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wind_integration_sdk::fixtures;

    fn record(operation_id: &str, generation: u64) -> OperationRecord {
        OperationRecord {
            operation_id: operation_id.to_string(),
            attempt_id: "att_1".to_string(),
            tool: "browser.observe".to_string(),
            tool_version: 1,
            integration_id: "browser".to_string(),
            holder: "w1".to_string(),
            generation,
            arguments: serde_json::json!({}),
            phase: GatePhase::Persisted,
            resources: vec!["browser_tab:fixture".to_string()],
            lease_ids: vec![],
            started_at_ms: 1_000,
            updated_at_ms: 1_000,
        }
    }

    #[test]
    fn operations_and_receipts_roundtrip() {
        let mut store = MemoryGateStore::new();
        store.put_operation(record("op_1", 1)).unwrap();
        store.update_phase("op_1", GatePhase::Dispatching).unwrap();
        assert_eq!(
            store.operation("op_1").unwrap().unwrap().phase,
            GatePhase::Dispatching
        );
        assert!(store.update_phase("missing", GatePhase::Failed).is_err());
        store
            .put_receipt(fixtures::succeeded_receipt("op_1"))
            .unwrap();
        assert_eq!(
            store.receipt("op_1").unwrap().unwrap().status,
            wind_integration_sdk::ReceiptStatus::Succeeded
        );
        assert_eq!(store.receipts().unwrap().len(), 1);
        assert_eq!(store.operations().unwrap().len(), 1);
    }

    #[test]
    fn a_stale_generation_cannot_clobber_a_newer_claim() {
        let mut store = MemoryGateStore::new();
        store.put_operation(record("op_1", 5)).unwrap();
        let error = store.put_operation(record("op_1", 3)).unwrap_err();
        assert!(matches!(error, StoreError::GenerationConflict { .. }));
        assert_eq!(store.operation("op_1").unwrap().unwrap().generation, 5);
    }

    #[test]
    fn dispatch_phases_without_a_receipt_are_pending() {
        let mut store = MemoryGateStore::new();
        store.put_operation(record("op_1", 1)).unwrap();
        assert!(
            store.pending_operations().unwrap().is_empty(),
            "PERSISTED is not dispatched"
        );
        store.update_phase("op_1", GatePhase::Dispatching).unwrap();
        assert_eq!(store.pending_operations().unwrap().len(), 1);
        store
            .put_receipt(fixtures::succeeded_receipt("op_1"))
            .unwrap();
        assert!(store.pending_operations().unwrap().is_empty());
    }
}
