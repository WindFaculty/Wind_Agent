//! The records beside the snapshots: one file and one ref each, and the counter.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use windagent_session_api::CheckpointKind;
use windagent_types::{ErrorCode, SessionId, TurnId, WorkspaceId};

use crate::{
    CHECKPOINT_REFS_SUBDIR, COUNTER_FILE_NAME, CheckpointError, CheckpointMeta, ITEMS_DIR_NAME,
    META_DIR_NAME,
};

pub(crate) fn meta_file_path(store: &Path, checkpoint_id: &str) -> PathBuf {
    store
        .join(META_DIR_NAME)
        .join(ITEMS_DIR_NAME)
        .join(format!("{checkpoint_id}.json"))
}

pub(crate) fn ref_file_path(store: &Path, checkpoint_id: &str) -> PathBuf {
    store
        .join("refs")
        .join(CHECKPOINT_REFS_SUBDIR)
        .join(checkpoint_id)
}

pub(crate) fn valid_checkpoint_id(id: &str) -> bool {
    !id.is_empty()
        && !id.contains('/')
        && !id.contains('\\')
        && !id.contains("..")
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub(crate) fn load_meta(
    store: &Path,
    workspace_id: &WorkspaceId,
    checkpoint_id: &str,
) -> Result<CheckpointMeta, CheckpointError> {
    if !valid_checkpoint_id(checkpoint_id) {
        return Err(CheckpointError::Code(ErrorCode::NotFound));
    }
    let path = meta_file_path(store, checkpoint_id);
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(CheckpointError::Code(ErrorCode::NotFound));
        }
        Err(error) => return Err(CheckpointError::Failed(error.to_string())),
    };
    let meta: CheckpointMeta =
        serde_json::from_str(&raw).map_err(|error| CheckpointError::Failed(error.to_string()))?;
    if meta.workspace_id != *workspace_id {
        return Err(CheckpointError::Code(ErrorCode::NotFound));
    }
    Ok(meta)
}

pub(crate) fn load_all_metadata(
    store: &Path,
    workspace_id: &WorkspaceId,
) -> Result<Vec<CheckpointMeta>, CheckpointError> {
    let dir = store.join(META_DIR_NAME).join(ITEMS_DIR_NAME);
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(CheckpointError::Failed(error.to_string())),
    };
    let mut result = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else {
            continue;
        };
        let path = entry.path();
        if path.extension() != Some(OsStr::new("json")) {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        if let Ok(meta) = serde_json::from_str::<CheckpointMeta>(&raw)
            && meta.workspace_id == *workspace_id
        {
            result.push(meta);
        }
    }
    Ok(result)
}

pub(crate) fn find_paired_turn_start(
    store: &Path,
    workspace_id: &WorkspaceId,
    session_id: &SessionId,
    turn_id: &TurnId,
) -> Result<Option<CheckpointMeta>, CheckpointError> {
    let items = load_all_metadata(store, workspace_id)?;
    Ok(items
        .into_iter()
        .filter(|meta| {
            meta.kind == CheckpointKind::TurnStart
                && meta.session_id == *session_id
                && meta.turn_id == *turn_id
        })
        .max_by(|a, b| a.checkpoint_id.cmp(&b.checkpoint_id)))
}

pub(crate) fn increment_counter(store: &Path) -> Result<u64, CheckpointError> {
    let meta_dir = store.join(META_DIR_NAME);
    fs::create_dir_all(&meta_dir).map_err(|error| CheckpointError::Failed(error.to_string()))?;
    let counter_path = meta_dir.join(COUNTER_FILE_NAME);
    let current = match fs::read_to_string(&counter_path) {
        Ok(raw) => raw.trim().parse::<u64>().unwrap_or(0),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
        Err(error) => return Err(CheckpointError::Failed(error.to_string())),
    };
    let next = current.saturating_add(1);
    let tmp = meta_dir.join(format!("counter.tmp.{}", uuid::Uuid::new_v4()));
    fs::write(&tmp, next.to_string())
        .map_err(|error| CheckpointError::Failed(error.to_string()))?;
    replace_file(&tmp, &counter_path)
        .map_err(|error| CheckpointError::Failed(error.to_string()))?;
    Ok(next)
}

pub(crate) fn write_meta(store: &Path, meta: &CheckpointMeta) -> Result<(), CheckpointError> {
    let items_dir = store.join(META_DIR_NAME).join(ITEMS_DIR_NAME);
    fs::create_dir_all(&items_dir).map_err(|error| CheckpointError::Failed(error.to_string()))?;
    let meta_path = meta_file_path(store, &meta.checkpoint_id);
    let tmp_meta = items_dir.join(format!("{}.json.tmp", meta.checkpoint_id));
    let encoded = serde_json::to_string_pretty(meta)
        .map_err(|error| CheckpointError::Failed(error.to_string()))?;
    fs::write(&tmp_meta, encoded).map_err(|error| CheckpointError::Failed(error.to_string()))?;
    replace_file(&tmp_meta, &meta_path).map_err(|error| CheckpointError::Failed(error.to_string()))
}

pub(crate) fn write_meta_and_ref(
    store: &Path,
    meta: &CheckpointMeta,
) -> Result<(), CheckpointError> {
    write_meta(store, meta)?;
    let refs_dir = store.join("refs").join(CHECKPOINT_REFS_SUBDIR);
    fs::create_dir_all(&refs_dir).map_err(|error| CheckpointError::Failed(error.to_string()))?;
    let ref_path = ref_file_path(store, &meta.checkpoint_id);
    fs::write(&ref_path, format!("{}\n", meta.tree))
        .map_err(|error| CheckpointError::Failed(error.to_string()))?;
    Ok(())
}

pub(crate) fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut last_err = None;
    for attempt in 0..5 {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(error) if attempt < 4 && is_lock_io_error(&error) => {
                last_err = Some(error);
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(error) => {
                let _ = fs::remove_file(from);
                return Err(error);
            }
        }
    }
    let _ = fs::remove_file(from);
    Err(last_err.unwrap_or_else(|| std::io::Error::other("rename failed")))
}

pub(crate) fn cleanup_stale_temp_indexes(store: &Path) {
    let Ok(entries) = fs::read_dir(store) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("index.tmp.") {
            let _ = fs::remove_file(entry.path());
        }
    }
}

pub(crate) fn cmp_checkpoint_ids_desc(a: &str, b: &str) -> std::cmp::Ordering {
    let seq_a = a.rsplit('-').next().and_then(|s| s.parse::<u64>().ok());
    let seq_b = b.rsplit('-').next().and_then(|s| s.parse::<u64>().ok());
    match (seq_a, seq_b) {
        (Some(sa), Some(sb)) => sb.cmp(&sa),
        _ => b.cmp(a),
    }
}

pub(crate) fn is_lock_io_error(error: &std::io::Error) -> bool {
    matches!(error.raw_os_error(), Some(32) | Some(33))
        || error.kind() == std::io::ErrorKind::PermissionDenied
}
