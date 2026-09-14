//! Persistence wiring: open the single-writer SQLite authority under the
//! resolved runtime root. DB mechanics live in `wind-platform::database`;
//! repositories live in `wind-adapters::persistence`; the runtime only chooses
//! paths, durability and ownership.

use crate::bootstrap::error::AppError;
use std::sync::Arc;
use wind_config::EffectiveConfig;
use wind_storage::{Durability, OwnerInfo, Storage, StorageOptions, StoragePaths};

/// Open the authoritative storage for a bootstrap-validated configuration.
pub(crate) fn open_storage(config: &EffectiveConfig) -> Result<Arc<Storage>, AppError> {
    let paths = StoragePaths::resolve(config.runtime_root.clone())?;
    let storage_options = StorageOptions {
        durability: match config.storage.durability {
            wind_config::Durability::Normal => Durability::Normal,
            wind_config::Durability::Full => Durability::Full,
        },
        busy_timeout_ms: config.storage.busy_timeout_ms,
        writer_queue_size: config.writer_queue_size,
        enqueue_timeout_ms: config.enqueue_timeout_ms,
    };
    let owner = OwnerInfo::new(format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
    ));
    Ok(Arc::new(Storage::open(paths, storage_options, owner)?))
}
