//! SQLite binding for the execution gate's durable operation/receipt port (P03).
//!
//! The gate persists the intent before an external effect and the receipt
//! after it. This store is the production binding of
//! `wind_integration_host::GateStore` over the shared runtime database
//! (migration `0009_integration_dispatch`). A stale claim generation can never
//! overwrite a newer one: the upsert is a single compare-and-set statement.

use std::sync::Arc;

use rusqlite::{OptionalExtension, Row};

use wind_integration_host::gate::GatePhase;
use wind_integration_host::store::{GateStore, OperationRecord, StoreError};
use wind_integration_sdk::{EffectStatus, Receipt, ReceiptStatus};
use wind_platform::database::{Storage, StorageError};

/// Durable gate store over one [`Storage`] root.
#[derive(Debug, Clone)]
pub struct SqliteGateStore {
    storage: Arc<Storage>,
}

impl SqliteGateStore {
    pub fn new(storage: Arc<Storage>) -> Self {
        Self { storage }
    }

    fn backend(error: impl std::fmt::Display) -> StoreError {
        StoreError::Backend(error.to_string())
    }

    fn storage_error(error: StorageError) -> StoreError {
        match error {
            StorageError::Corrupt(message) => StoreError::Corrupt(message),
            other => Self::backend(other),
        }
    }
}

const OPERATION_COLUMNS: &str = "operation_id, attempt_id, tool, tool_version, integration_id, \
     holder, generation, phase, arguments_json, resources_json, lease_ids_json, \
     started_at_ms, updated_at_ms";

impl GateStore for SqliteGateStore {
    fn put_operation(&mut self, record: OperationRecord) -> Result<(), StoreError> {
        // Cheap pre-check so the caller gets a typed conflict; the SQL
        // compare-and-set below remains the authority.
        if let Some(existing) = self.operation(&record.operation_id)? {
            if existing.generation > record.generation {
                return Err(StoreError::GenerationConflict {
                    operation_id: record.operation_id,
                    owned: existing.generation,
                    attempt_id: existing.attempt_id,
                });
            }
        }
        let arguments_json = serde_json::to_string(&record.arguments).map_err(Self::backend)?;
        let resources_json = serde_json::to_string(&record.resources).map_err(Self::backend)?;
        let lease_ids_json = serde_json::to_string(&record.lease_ids).map_err(Self::backend)?;
        let operation_id = record.operation_id.clone();
        self.storage
            .commit(move |tx| {
                // Compare-and-set: a lower (stale) generation can never clobber
                // the newer claim. The WHERE clause on DO UPDATE makes the whole
                // statement a no-op instead of a partial overwrite.
                let affected = tx
                    .raw()
                    .execute(
                        "INSERT INTO integration_operations(
                            operation_id, attempt_id, tool, tool_version, integration_id,
                            holder, generation, phase, arguments_json, resources_json,
                            lease_ids_json, started_at_ms, updated_at_ms)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
                         ON CONFLICT(operation_id) DO UPDATE SET
                            attempt_id = excluded.attempt_id,
                            tool = excluded.tool,
                            tool_version = excluded.tool_version,
                            integration_id = excluded.integration_id,
                            holder = excluded.holder,
                            generation = excluded.generation,
                            phase = excluded.phase,
                            arguments_json = excluded.arguments_json,
                            resources_json = excluded.resources_json,
                            lease_ids_json = excluded.lease_ids_json,
                            started_at_ms = excluded.started_at_ms,
                            updated_at_ms = excluded.updated_at_ms
                         WHERE excluded.generation >= integration_operations.generation",
                        rusqlite::params![
                            record.operation_id,
                            record.attempt_id,
                            record.tool,
                            record.tool_version,
                            record.integration_id,
                            record.holder,
                            record.generation as i64,
                            record.phase.as_str(),
                            arguments_json,
                            resources_json,
                            lease_ids_json,
                            record.started_at_ms as i64,
                            record.updated_at_ms as i64,
                        ],
                    )
                    .map_err(StorageError::from)?;
                if affected == 0 {
                    // Report the owning generation instead of guessing.
                    let owned: Option<i64> = tx
                        .raw()
                        .query_row(
                            "SELECT generation FROM integration_operations WHERE operation_id = ?1",
                            rusqlite::params![operation_id],
                            |row| row.get(0),
                        )
                        .optional()
                        .map_err(StorageError::from)?;
                    return Err(StorageError::Invariant(format!(
                        "integration operation claim conflict (owned generation {})",
                        owned.unwrap_or(0)
                    )));
                }
                Ok(())
            })
            .map_err(|error| Self::backend(error))
    }

    fn update_phase(&mut self, operation_id: &str, phase: GatePhase) -> Result<(), StoreError> {
        let operation_id = operation_id.to_string();
        self.storage
            .commit(move |tx| {
                let affected = tx
                    .raw()
                    .execute(
                        "UPDATE integration_operations SET phase = ?2 WHERE operation_id = ?1",
                        rusqlite::params![operation_id, phase.as_str()],
                    )
                    .map_err(StorageError::from)?;
                if affected == 0 {
                    return Err(StorageError::Invariant(format!(
                        "operation {operation_id} was not found"
                    )));
                }
                Ok(())
            })
            .map_err(|error| Self::backend(error))
    }

    fn operation(&self, operation_id: &str) -> Result<Option<OperationRecord>, StoreError> {
        let query = format!(
            "SELECT {OPERATION_COLUMNS} FROM integration_operations WHERE operation_id = ?1"
        );
        self.storage
            .read(|conn| {
                let operation = conn
                    .raw()
                    .query_row(&query, rusqlite::params![operation_id], map_operation)
                    .optional()
                    .map_err(StorageError::from)?
                    .transpose()
                    .map_err(|error| StorageError::Corrupt(error.to_string()))?;
                Ok(operation)
            })
            .map_err(Self::storage_error)
    }

    fn put_receipt(&mut self, receipt: Receipt) -> Result<(), StoreError> {
        let operation_id = receipt.operation_id.clone();
        let status = receipt.status.as_str().to_string();
        let effect_status = receipt.effect_status.as_str().to_string();
        let encoded = serde_json::to_string(&receipt).map_err(Self::backend)?;
        self.storage
            .commit(move |tx| {
                tx.raw()
                    .execute(
                        "INSERT INTO integration_receipts(operation_id, status, effect_status, receipt_json)
                         VALUES (?1, ?2, ?3, ?4)
                         ON CONFLICT(operation_id) DO UPDATE SET
                            status = excluded.status,
                            effect_status = excluded.effect_status,
                            receipt_json = excluded.receipt_json",
                        rusqlite::params![operation_id, status, effect_status, encoded],
                    )
                    .map_err(StorageError::from)?;
                Ok(())
            })
            .map_err(|error| Self::backend(error))
    }

    fn receipt(&self, operation_id: &str) -> Result<Option<Receipt>, StoreError> {
        let raw = self
            .storage
            .read(|conn| {
                conn.raw()
                    .query_row(
                        "SELECT receipt_json FROM integration_receipts WHERE operation_id = ?1",
                        rusqlite::params![operation_id],
                        |row| row.get::<_, String>(0),
                    )
                    .optional()
                    .map_err(StorageError::from)
            })
            .map_err(Self::storage_error)?;
        raw.map(|raw| parse_receipt(&raw)).transpose()
    }

    fn receipts(&self) -> Result<Vec<Receipt>, StoreError> {
        self.storage
            .read(|conn| {
                let mut statement = conn
                    .raw()
                    .prepare("SELECT receipt_json FROM integration_receipts ORDER BY operation_id")
                    .map_err(StorageError::from)?;
                let rows = statement
                    .query_map([], |row| row.get::<_, String>(0))
                    .map_err(StorageError::from)?;
                let mut receipts = Vec::new();
                for row in rows {
                    let raw = row.map_err(StorageError::from)?;
                    let receipt = parse_receipt(&raw)
                        .map_err(|error| StorageError::Corrupt(error.to_string()))?;
                    receipts.push(receipt);
                }
                Ok(receipts)
            })
            .map_err(Self::storage_error)
    }

    fn operations(&self) -> Result<Vec<OperationRecord>, StoreError> {
        let query = format!("SELECT {OPERATION_COLUMNS} FROM integration_operations");
        self.storage
            .read(|conn| {
                let mut statement = conn.raw().prepare(&query).map_err(StorageError::from)?;
                let rows = statement
                    .query_map([], map_operation)
                    .map_err(StorageError::from)?;
                let mut operations = Vec::new();
                for row in rows {
                    let operation = row
                        .map_err(StorageError::from)?
                        .map_err(|error| StorageError::Corrupt(error.to_string()))?;
                    operations.push(operation);
                }
                Ok(operations)
            })
            .map_err(Self::storage_error)
    }
}

fn map_operation(row: &Row<'_>) -> rusqlite::Result<Result<OperationRecord, StoreError>> {
    let operation_id: String = row.get(0)?;
    let attempt_id: String = row.get(1)?;
    let tool: String = row.get(2)?;
    let tool_version: u32 = row.get(3)?;
    let integration_id: String = row.get(4)?;
    let holder: String = row.get(5)?;
    let generation_raw: i64 = row.get(6)?;
    let phase_raw: String = row.get(7)?;
    let arguments_raw: String = row.get(8)?;
    let resources_raw: String = row.get(9)?;
    let lease_ids_raw: String = row.get(10)?;
    let started_at_ms_raw: i64 = row.get(11)?;
    let updated_at_ms_raw: i64 = row.get(12)?;

    let operation = (|| {
        let phase = GatePhase::parse(&phase_raw).ok_or_else(|| {
            StoreError::Corrupt(format!("unknown integration phase {phase_raw:?}"))
        })?;
        let arguments: serde_json::Value = serde_json::from_str(&arguments_raw)
            .map_err(|error| StoreError::Corrupt(format!("invalid arguments_json: {error}")))?;
        let resources: Vec<String> = serde_json::from_str(&resources_raw)
            .map_err(|error| StoreError::Corrupt(format!("invalid resources_json: {error}")))?;
        let lease_ids: Vec<String> = serde_json::from_str(&lease_ids_raw)
            .map_err(|error| StoreError::Corrupt(format!("invalid lease_ids_json: {error}")))?;
        let generation = u64::try_from(generation_raw)
            .map_err(|error| StoreError::Corrupt(format!("invalid generation value: {error}")))?;
        let started_at_ms = u64::try_from(started_at_ms_raw).map_err(|error| {
            StoreError::Corrupt(format!("invalid started_at_ms value: {error}"))
        })?;
        let updated_at_ms = u64::try_from(updated_at_ms_raw).map_err(|error| {
            StoreError::Corrupt(format!("invalid updated_at_ms value: {error}"))
        })?;
        Ok(OperationRecord {
            operation_id,
            attempt_id,
            tool,
            tool_version,
            integration_id,
            holder,
            generation,
            phase,
            arguments,
            resources,
            lease_ids,
            started_at_ms,
            updated_at_ms,
        })
    })();
    Ok(operation)
}

fn parse_receipt(raw: &str) -> Result<Receipt, StoreError> {
    let receipt: Receipt = serde_json::from_str(raw)
        .map_err(|error| StoreError::Corrupt(format!("invalid receipt_json: {error}")))?;
    if ReceiptStatus::parse(receipt.status.as_str()).is_none()
        || EffectStatus::parse(receipt.effect_status.as_str()).is_none()
    {
        return Err(StoreError::Corrupt(
            "invalid receipt status or effect status".to_string(),
        ));
    }
    Ok(receipt)
}
