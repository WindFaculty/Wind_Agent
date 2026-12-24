//! Entries on disk: `entries.json` is the record, `MEMORY.md` what the prompt
//! reads, `batches/` what one extraction or upkeep changed, so it can be undone.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use windagent_clock::{new_ulid, now_ms};
use windagent_disk::{ensure_workspace_gitignore, normalize_path, write_atomic};
use windagent_memory_api::{MemoryAction, MemoryEntry, MemoryScope, MemorySource};
use windagent_redaction::redact_secrets;
use windagent_types::{ErrorCode, SafeU64, SessionId};

use crate::text::{
    filter_memory_evidence, filter_memory_markdown, filter_memory_text, normalize_memory_text,
    render_memory_markdown,
};

pub(crate) const ENTRIES_FILE: &str = "entries.json";
pub(crate) const MEMORY_MD_FILE: &str = "MEMORY.md";
pub(crate) const BATCHES_DIR: &str = "batches";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EntriesDocument {
    #[serde(default)]
    pub(crate) entries: Vec<MemoryEntry>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) session_cursors: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BatchEntrySnapshot {
    pub(crate) memory_id: String,
    pub(crate) previous: Option<MemoryEntry>,
    pub(crate) applied_updated_ms: u64,
    #[serde(default)]
    pub(crate) applied_text: Option<String>,
    #[serde(default)]
    pub(crate) applied_source: Option<MemorySource>,
    /// PH21 upkeep: the entry was deleted by this batch (undo re-inserts `previous`).
    #[serde(default)]
    pub(crate) applied_deleted: bool,
    /// PH21 upkeep: original index of the deleted entry, so undo restores the
    /// exact entries.json order.
    #[serde(default)]
    pub(crate) applied_index: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MemoryBatch {
    pub(crate) batch_id: String,
    pub(crate) scope: MemoryScope,
    pub(crate) created_ms: u64,
    #[serde(default)]
    pub(crate) undone: bool,
    pub(crate) previous_memory_md: Option<String>,
    pub(crate) touched: Vec<BatchEntrySnapshot>,
}

fn scope_locks() -> &'static Mutex<HashMap<String, Arc<Mutex<()>>>> {
    static LOCKS: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
    LOCKS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn scope_file_lock(dir: &Path) -> Arc<Mutex<()>> {
    let key = normalize_path(&dir.to_string_lossy());
    let mut map = scope_locks()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Arc::clone(map.entry(key).or_insert_with(|| Arc::new(Mutex::new(()))))
}

pub(crate) fn ensure_scope_writable(dir: &Path, scope: MemoryScope) -> Result<(), String> {
    if scope == MemoryScope::Workspace
        && let Some(state_dir) = dir.parent()
        && let Some(workspace_root) = state_dir.parent()
    {
        ensure_workspace_gitignore(workspace_root)
            .map_err(|error| format!("Không tạo được .windagent/.gitignore: {error}"))?;
    }
    fs::create_dir_all(dir).map_err(|error| format!("Không tạo được thư mục memory: {error}"))?;
    Ok(())
}

pub(crate) fn load_entries_doc_unlocked(dir: &Path) -> Result<EntriesDocument, String> {
    let path = dir.join(ENTRIES_FILE);
    if !path.exists() {
        return Ok(EntriesDocument::default());
    }
    let raw = fs::read_to_string(&path)
        .map_err(|error| format!("Không đọc được {}: {error}", path.display()))?;
    if raw.trim().is_empty() {
        return Ok(EntriesDocument::default());
    }
    if let Ok(doc) = serde_json::from_str::<EntriesDocument>(&raw) {
        return Ok(doc);
    }
    if let Ok(entries) = serde_json::from_str::<Vec<MemoryEntry>>(&raw) {
        return Ok(EntriesDocument {
            entries,
            session_cursors: BTreeMap::new(),
        });
    }
    Err(format!("Tệp {} không đúng định dạng JSON.", path.display()))
}

pub(crate) fn save_entries_doc_unlocked(dir: &Path, doc: &EntriesDocument) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(doc)
        .map_err(|error| format!("Không mã hóa được entries.json: {error}"))?;
    write_atomic(&dir.join(ENTRIES_FILE), &bytes)
}

pub(crate) fn read_memory_md_unlocked(dir: &Path) -> Option<String> {
    let path = dir.join(MEMORY_MD_FILE);
    fs::read_to_string(path).ok()
}

pub(crate) fn write_memory_md_unlocked(dir: &Path, content: &str) -> Result<(), String> {
    let filtered = filter_memory_markdown(content);
    let path = dir.join(MEMORY_MD_FILE);
    if filtered.trim().is_empty() {
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
        return Ok(());
    }
    write_atomic(&path, filtered.as_bytes())
}

pub(crate) fn read_sanitized_memory_md(dir: &Path) -> Option<String> {
    let lock = scope_file_lock(dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let raw = read_memory_md_unlocked(dir)?;
    let (clean, _) = redact_secrets(&raw);
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Lists entries across a single scope directory.
pub fn list_scope_entries(dir: &Path) -> Result<Vec<MemoryEntry>, String> {
    let lock = scope_file_lock(dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Ok(load_entries_doc_unlocked(dir)?.entries)
}

/// Lists entries across user and optional workspace directories. If `mark_seen`
/// is `true`, returns entries with their current `is_new` values and clears
/// `is_new` on disk afterwards (DES-G5-011).
pub fn list_memories(
    user_dir: &Path,
    workspace_dir: Option<&Path>,
    mark_seen: bool,
) -> Result<Vec<MemoryEntry>, String> {
    let mut combined = Vec::new();
    if let Some(ws_dir) = workspace_dir {
        combined.extend(list_and_optionally_mark_seen(
            ws_dir,
            MemoryScope::Workspace,
            mark_seen,
        )?);
    }
    combined.extend(list_and_optionally_mark_seen(
        user_dir,
        MemoryScope::User,
        mark_seen,
    )?);
    combined.sort_by(|a, b| {
        b.updated_ms
            .get()
            .cmp(&a.updated_ms.get())
            .then_with(|| b.id.cmp(&a.id))
    });
    Ok(combined)
}

fn list_and_optionally_mark_seen(
    dir: &Path,
    scope: MemoryScope,
    mark_seen: bool,
) -> Result<Vec<MemoryEntry>, String> {
    let lock = scope_file_lock(dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut doc = load_entries_doc_unlocked(dir)?;
    let snapshot = doc.entries.clone();
    if mark_seen && doc.entries.iter().any(|entry| entry.is_new) {
        ensure_scope_writable(dir, scope)?;
        for entry in &mut doc.entries {
            entry.is_new = false;
        }
        save_entries_doc_unlocked(dir, &doc)?;
    }
    Ok(snapshot)
}

/// Finds which scope holds `memory_id` (checking `workspace_dir` first, then `user_dir`).
#[must_use]
pub fn find_entry_scope(
    workspace_dir: &Path,
    user_dir: &Path,
    memory_id: &str,
) -> Option<MemoryScope> {
    if list_scope_entries(workspace_dir)
        .ok()
        .is_some_and(|entries| entries.iter().any(|e| e.id == memory_id))
    {
        return Some(MemoryScope::Workspace);
    }
    if list_scope_entries(user_dir)
        .ok()
        .is_some_and(|entries| entries.iter().any(|e| e.id == memory_id))
    {
        return Some(MemoryScope::User);
    }
    None
}

/// Adds a memory entry, applies secret filtering, regenerates `MEMORY.md`, and
/// returns the persisted entry plus whether it was added or merged.
pub fn add_entry(
    dir: &Path,
    scope: MemoryScope,
    raw_text: &str,
    raw_evidence: Option<&str>,
    source: MemorySource,
    is_new: bool,
) -> Result<(MemoryEntry, MemoryAction), ErrorCode> {
    let Some(clean_text) = filter_memory_text(raw_text) else {
        return Err(ErrorCode::InvalidParams);
    };
    let evidence = raw_evidence.and_then(filter_memory_evidence);
    let now = SafeU64::saturating(u64::try_from(now_ms()).unwrap_or(0));
    let norm = normalize_memory_text(&clean_text);

    let lock = scope_file_lock(dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    ensure_scope_writable(dir, scope).map_err(|_| ErrorCode::Internal)?;
    let mut doc = load_entries_doc_unlocked(dir).map_err(|_| ErrorCode::Internal)?;

    let (result_entry, action) = if let Some(existing) = doc
        .entries
        .iter_mut()
        .find(|entry| normalize_memory_text(&entry.text) == norm)
    {
        existing.text = clean_text;
        if evidence.is_some() {
            existing.evidence = evidence;
        }
        existing.source = source;
        existing.is_new = is_new;
        existing.updated_ms = now;
        (existing.clone(), MemoryAction::Merged)
    } else {
        let entry = MemoryEntry {
            id: new_ulid(),
            scope,
            text: clean_text,
            evidence,
            source,
            is_new,
            created_ms: now,
            updated_ms: now,
        };
        doc.entries.push(entry.clone());
        (entry, MemoryAction::Added)
    };

    let rendered_md = render_memory_markdown(&doc.entries);
    save_entries_doc_unlocked(dir, &doc).map_err(|_| ErrorCode::Internal)?;
    write_memory_md_unlocked(dir, &rendered_md).map_err(|_| ErrorCode::Internal)?;
    Ok((result_entry, action))
}

/// Updates an existing memory entry by `memory_id`.
pub fn update_entry(
    dir: &Path,
    scope: MemoryScope,
    memory_id: &str,
    raw_text: &str,
    source: MemorySource,
    is_new: bool,
) -> Result<MemoryEntry, ErrorCode> {
    let Some(clean_text) = filter_memory_text(raw_text) else {
        return Err(ErrorCode::InvalidParams);
    };
    let now = SafeU64::saturating(u64::try_from(now_ms()).unwrap_or(0));

    let lock = scope_file_lock(dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut doc = load_entries_doc_unlocked(dir).map_err(|_| ErrorCode::Internal)?;
    let Some(existing) = doc.entries.iter_mut().find(|entry| entry.id == memory_id) else {
        return Err(ErrorCode::NotFound);
    };
    existing.text = clean_text;
    existing.source = source;
    existing.is_new = is_new;
    existing.updated_ms = now;
    let updated = existing.clone();

    ensure_scope_writable(dir, scope).map_err(|_| ErrorCode::Internal)?;
    let rendered_md = render_memory_markdown(&doc.entries);
    save_entries_doc_unlocked(dir, &doc).map_err(|_| ErrorCode::Internal)?;
    write_memory_md_unlocked(dir, &rendered_md).map_err(|_| ErrorCode::Internal)?;
    Ok(updated)
}

/// Deletes a memory entry by `memory_id`.
pub fn delete_entry(dir: &Path, scope: MemoryScope, memory_id: &str) -> Result<(), ErrorCode> {
    let lock = scope_file_lock(dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut doc = load_entries_doc_unlocked(dir).map_err(|_| ErrorCode::Internal)?;
    let before = doc.entries.len();
    doc.entries.retain(|entry| entry.id != memory_id);
    if doc.entries.len() == before {
        return Err(ErrorCode::NotFound);
    }

    ensure_scope_writable(dir, scope).map_err(|_| ErrorCode::Internal)?;
    let rendered_md = render_memory_markdown(&doc.entries);
    save_entries_doc_unlocked(dir, &doc).map_err(|_| ErrorCode::Internal)?;
    write_memory_md_unlocked(dir, &rendered_md).map_err(|_| ErrorCode::Internal)?;
    Ok(())
}

/// What taking back one batch did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoOutcome {
    /// False when it was taken back before, or every entry changed since.
    pub undone: bool,
    /// Entries changed after the batch, left as they are.
    pub conflicts: Vec<String>,
}

/// Undoes one background extraction batch (`memory/undo`), restoring touched
/// entries and `MEMORY.md` when no post-batch conflicts exist (DES-G5-011).
pub fn undo_batch(
    dir: &Path,
    scope: MemoryScope,
    batch_id: &str,
) -> Result<UndoOutcome, ErrorCode> {
    if batch_id.trim().is_empty()
        || batch_id.contains('/')
        || batch_id.contains('\\')
        || batch_id.contains("..")
    {
        return Err(ErrorCode::NotFound);
    }
    let lock = scope_file_lock(dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let batch_path = dir.join(BATCHES_DIR).join(format!("{batch_id}.json"));
    if !batch_path.exists() {
        return Err(ErrorCode::NotFound);
    }
    let batch_raw = fs::read_to_string(&batch_path).map_err(|_| ErrorCode::Internal)?;
    let mut batch: MemoryBatch =
        serde_json::from_str(&batch_raw).map_err(|_| ErrorCode::Internal)?;
    if batch.scope != scope {
        return Err(ErrorCode::NotFound);
    }
    if batch.undone {
        return Ok(UndoOutcome {
            undone: false,
            conflicts: Vec::new(),
        });
    }

    let mut doc = load_entries_doc_unlocked(dir).map_err(|_| ErrorCode::Internal)?;
    let mut conflicts = Vec::new();
    let mut reverted_any = false;
    let mut restore_deleted: Vec<(usize, MemoryEntry)> = Vec::new();

    for snap in &batch.touched {
        let current_pos = doc.entries.iter().position(|e| e.id == snap.memory_id);
        let conflicted = if snap.applied_deleted {
            current_pos.is_some()
        } else {
            match current_pos {
                Some(idx) => {
                    let current = &doc.entries[idx];
                    current.updated_ms.get() != snap.applied_updated_ms
                        || snap
                            .applied_text
                            .as_deref()
                            .is_some_and(|text| current.text != text)
                        || snap
                            .applied_source
                            .is_some_and(|source| current.source != source)
                }
                None => true,
            }
        };
        if conflicted {
            conflicts.push(snap.memory_id.clone());
            continue;
        }
        reverted_any = true;
        if let Some(idx) = current_pos {
            match &snap.previous {
                Some(prev) => doc.entries[idx] = prev.clone(),
                None => {
                    doc.entries.remove(idx);
                }
            }
        } else if let Some(prev) = &snap.previous {
            // PH21 upkeep deleted this entry: restore it verbatim at its
            // original index (sorted insertion below).
            restore_deleted.push((snap.applied_index.unwrap_or(usize::MAX), prev.clone()));
        }
    }
    restore_deleted.sort_by_key(|(index, _)| *index);
    for (index, entry) in restore_deleted {
        let position = index.min(doc.entries.len());
        doc.entries.insert(position, entry);
    }

    if !reverted_any && !conflicts.is_empty() {
        return Ok(UndoOutcome {
            undone: false,
            conflicts,
        });
    }

    ensure_scope_writable(dir, scope).map_err(|_| ErrorCode::Internal)?;
    let touched_ids: std::collections::HashSet<&str> =
        batch.touched.iter().map(|s| s.memory_id.as_str()).collect();
    let unrelated_newer = doc
        .entries
        .iter()
        .filter(|e| !touched_ids.contains(e.id.as_str()))
        .any(|e| e.updated_ms.get() > batch.created_ms);

    save_entries_doc_unlocked(dir, &doc).map_err(|_| ErrorCode::Internal)?;
    if conflicts.is_empty() && !unrelated_newer {
        match &batch.previous_memory_md {
            Some(prev_md) => {
                write_memory_md_unlocked(dir, prev_md).map_err(|_| ErrorCode::Internal)?
            }
            None => {
                let md_path = dir.join(MEMORY_MD_FILE);
                if md_path.exists() {
                    let _ = fs::remove_file(md_path);
                }
            }
        }
    } else {
        let rendered_md = render_memory_markdown(&doc.entries);
        write_memory_md_unlocked(dir, &rendered_md).map_err(|_| ErrorCode::Internal)?;
    }

    batch.undone = true;
    let encoded_batch = serde_json::to_vec_pretty(&batch).map_err(|_| ErrorCode::Internal)?;
    write_atomic(&batch_path, &encoded_batch).map_err(|_| ErrorCode::Internal)?;

    Ok(UndoOutcome {
        undone: true,
        conflicts,
    })
}

pub(crate) fn session_extraction_cursor(
    workspace_dir: &Path,
    session_id: &SessionId,
) -> Option<u64> {
    let lock = scope_file_lock(workspace_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let doc = load_entries_doc_unlocked(workspace_dir).ok()?;
    doc.session_cursors.get(session_id.as_str()).copied()
}

pub(crate) fn update_session_cursor(
    workspace_dir: &Path,
    session_id: &SessionId,
    cursor: u64,
) -> Result<(), String> {
    let lock = scope_file_lock(workspace_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    ensure_scope_writable(workspace_dir, MemoryScope::Workspace)?;
    let mut doc = load_entries_doc_unlocked(workspace_dir)?;
    let entry = doc
        .session_cursors
        .entry(session_id.as_str().to_string())
        .or_insert(0);
    if cursor > *entry {
        *entry = cursor;
        save_entries_doc_unlocked(workspace_dir, &doc)?;
    }
    Ok(())
}
