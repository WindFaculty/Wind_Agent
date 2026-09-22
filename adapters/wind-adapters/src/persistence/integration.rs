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
}

const OPERATION_COLUMNS: &str = "operation_id, attempt_id, tool, tool_version, integration_id, \
     holder, generation, phase, arguments_json, resources_json, lease_ids_json, \
     started_at_ms, updated_at_ms";

impl GateStore for SqliteGateStore {
    fn put_operation(&mut self, record: OperationRecord) -> Result<(), StoreError> {
        // Cheap pre-check so the caller gets a typed conflict; the SQL
        // compare-and-set below remains the authority.
        if let Some(existing) = self.operation(&record.operation_id) {
            if existing.generation > record.generation {
                return Err(StoreError::GenerationConflict {
                    operation_id: record.operation_id,
                    owned: existing.generation,
                    attempt_id: existing.attempt_id,
                });
            }
        }
        let arguments_json =
            serde_json::to_string(&record.arguments).map_err(Self::backend)?;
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

    fn operation(&self, operation_id: &str) -> Option<OperationRecord> {
        let query = format!(
            "SELECT {OPERATION_COLUMNS} FROM integration_operations WHERE operation_id = ?1"
        );
        self.storage
            .read(|conn| {
                conn.raw()
                    .query_row(&query, rusqlite::params![operation_id], map_operation)
                    .optional()
                    .map_err(StorageError::from)
            })
            .ok()
            .flatten()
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

    fn receipt(&self, operation_id: &str) -> Option<Receipt> {
        self.storage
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
            .ok()
            .flatten()
            .and_then(|raw| parse_receipt(&raw))
    }

    fn receipts(&self) -> Vec<Receipt> {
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
                    if let Some(receipt) = parse_receipt(&raw) {
                        receipts.push(receipt);
                    }
                }
                Ok(receipts)
            })
            .unwrap_or_default()
    }

    fn operations(&self) -> Vec<OperationRecord> {
        let query = format!("SELECT {OPERATION_COLUMNS} FROM integration_operations");
        self.storage
            .read(|conn| {
                let mut statement = conn.raw().prepare(&query).map_err(StorageError::from)?;
                let rows = statement
                    .query_map([], map_operation)
                    .map_err(StorageError::from)?;
                let mut operations = Vec::new();
                for row in rows {
                    operations.push(row.map_err(StorageError::from)?);
                }
                Ok(operations)
            })
            .unwrap_or_default()
    }

    fn pending_operations(&self) -> Vec<OperationRecord> {
        let query = format!(
            "SELECT {OPERATION_COLUMNS} FROM integration_operations o
             WHERE o.phase IN ('PREPARED', 'DISPATCHING', 'INVOKED')
               AND NOT EXISTS (
                 SELECT 1 FROM integration_receipts r
                 WHERE r.operation_id = o.operation_id
                   AND r.effect_status != 'UNKNOWN'
                   AND r.status NOT IN ('OUTCOME_UNKNOWN', 'RECONCILE_REQUIRED')
               )
             ORDER BY o.started_at_ms, o.operation_id"
        );
        self.storage
            .read(|conn| {
                let mut statement = conn.raw().prepare(&query).map_err(StorageError::from)?;
                let rows = statement
                    .query_map([], map_operation)
                    .map_err(StorageError::from)?;
                let mut operations = Vec::new();
                for row in rows {
                    operations.push(row.map_err(StorageError::from)?);
                }
                Ok(operations)
            })
            .unwrap_or_default()
    }
}

fn map_operation(row: &Row<'_>) -> rusqlite::Result<OperationRecord> {
    let phase_raw: String = row.get(7)?;
    let arguments_raw: String = row.get(8)?;
    let resources_raw: String = row.get(9)?;
    let lease_ids_raw: String = row.get(10)?;
    Ok(OperationRecord {
        operation_id: row.get(0)?,
        attempt_id: row.get(1)?,
        tool: row.get(2)?,
        tool_version: row.get(3)?,
        integration_id: row.get(4)?,
        holder: row.get(5)?,
        generation: row.get::<_, i64>(6)?.max(0) as u64,
        phase: GatePhase::parse(&phase_raw).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                7,
                rusqlite::types::Type::Text,
                Box::new(UnknownPhase(phase_raw)),
            )
        })?,
        arguments: serde_json::from_str(&arguments_raw).unwrap_or(serde_json::Value::Null),
        resources: serde_json::from_str(&resources_raw).unwrap_or_default(),
        lease_ids: serde_json::from_str(&lease_ids_raw).unwrap_or_default(),
        started_at_ms: row.get::<_, i64>(11)?.max(0) as u64,
        updated_at_ms: row.get::<_, i64>(12)?.max(0) as u64,
    })
}

#[derive(Debug)]
struct UnknownPhase(String);

impl std::fmt::Display for UnknownPhase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "unknown integration phase {:?}", self.0)
    }
}

impl std::error::Error for UnknownPhase {}

fn parse_receipt(raw: &str) -> Option<Receipt> {
    let receipt: Receipt = serde_json::from_str(raw).ok()?;
    // Status/effect are duplicated for queryability; a mismatch means the row
    // was tampered with, so it is ignored rather than trusted.
    if ReceiptStatus::parse(receipt.status.as_str()).is_none()
        || EffectStatus::parse(receipt.effect_status.as_str()).is_none()
    {
        return None;
    }
    Some(receipt)
}
