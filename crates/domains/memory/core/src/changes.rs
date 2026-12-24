//! The two things upkeep may do to entries: retire them, or merge several into
//! one of them. Never new text, never an entry the owner wrote.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use windagent_disk::write_atomic;
use windagent_memory_api::{
    MemoryDiffItem, MemoryEntry, MemoryScope, MemorySource, MemoryUpkeepDiffKind,
};
use windagent_types::ErrorCode;

use crate::store::{
    BATCHES_DIR, BatchEntrySnapshot, EntriesDocument, MemoryBatch, ensure_scope_writable,
    load_entries_doc_unlocked, read_memory_md_unlocked, save_entries_doc_unlocked, scope_file_lock,
    write_memory_md_unlocked,
};
use crate::text::render_memory_markdown;

/// One upkeep operation parsed from the model reply. `retire` removes
/// entries; `merge` keeps one existing entry verbatim and removes the others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryUpkeepOp {
    pub kind: MemoryUpkeepOpKind,
    pub refs: Vec<String>,
    pub keep: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryUpkeepOpKind {
    Retire,
    Merge,
}

#[derive(Debug, Clone)]
pub struct MemoryUpkeepApplied {
    pub batch_id: String,
    pub diff: Vec<MemoryDiffItem>,
    pub skipped: Vec<String>,
}

fn upkeep_text_hash(text: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(text.trim().as_bytes());
    let mut out = String::with_capacity(4);
    for byte in digest.iter().take(2) {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Stable model-facing refs `M<n>#<hash4>` over the full entry list (1-based).
#[must_use]
pub fn upkeep_entry_refs(entries: &[MemoryEntry]) -> Vec<String> {
    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| format!("M{}#{}", index + 1, upkeep_text_hash(&entry.text)))
        .collect()
}

/// Applies validated upkeep ops as one undoable batch. Only entries with
/// `source != User` may be retired/merged; `merge` keeps the selected entry
/// verbatim (never writes new text); removals are capped at `max_loss_percent`
/// of the current entries (at least one). Returns the diff and skipped reasons.
pub fn apply_memory_upkeep(
    dir: &Path,
    scope: MemoryScope,
    batch_id: &str,
    ops: &[MemoryUpkeepOp],
    max_loss_percent: u64,
    now_ms: u64,
) -> Result<MemoryUpkeepApplied, ErrorCode> {
    if batch_id.trim().is_empty()
        || batch_id.contains('/')
        || batch_id.contains('\\')
        || batch_id.contains("..")
    {
        return Err(ErrorCode::InvalidParams);
    }
    let lock = scope_file_lock(dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let doc = load_entries_doc_unlocked(dir).map_err(|_| ErrorCode::Internal)?;
    let entries = doc.entries;
    let refs = upkeep_entry_refs(&entries);
    let by_ref: HashMap<String, usize> = refs.iter().cloned().zip(0..entries.len()).collect();
    let candidate_count = entries
        .iter()
        .filter(|entry| entry.source != MemorySource::User)
        .count();
    let max_loss = if candidate_count == 0 {
        0
    } else {
        ((candidate_count as u64) * max_loss_percent / 100).max(1) as usize
    };
    let mut used = std::collections::HashSet::new();
    let mut removed: std::collections::HashSet<usize> = std::collections::HashSet::new();
    let mut diff: Vec<MemoryDiffItem> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    for (op_index, op) in ops.iter().enumerate() {
        let mut resolved = Vec::with_capacity(op.refs.len());
        let mut invalid: Option<String> = None;
        for reference in &op.refs {
            let Some(&index) = by_ref.get(reference.trim()) else {
                invalid = Some(format!(
                    "op {}: ref {} không tồn tại",
                    op_index + 1,
                    reference
                ));
                break;
            };
            if entries[index].source == MemorySource::User {
                invalid = Some(format!(
                    "op {}: ref {} là mục của chủ sở hữu",
                    op_index + 1,
                    reference
                ));
                break;
            }
            if used.contains(&index) {
                invalid = Some(format!("op {}: ref {} đã dùng", op_index + 1, reference));
                break;
            }
            resolved.push(index);
        }
        if let Some(reason) = invalid {
            skipped.push(reason);
            continue;
        }
        let to_remove: Vec<usize> = match op.kind {
            MemoryUpkeepOpKind::Retire => resolved.clone(),
            MemoryUpkeepOpKind::Merge => {
                let Some(keep_ref) = op.keep.as_deref() else {
                    skipped.push(format!("op {}: merge thiếu keep", op_index + 1));
                    continue;
                };
                let Some(&keep_index) = by_ref.get(keep_ref.trim()) else {
                    skipped.push(format!(
                        "op {}: keep {} không tồn tại",
                        op_index + 1,
                        keep_ref
                    ));
                    continue;
                };
                if !resolved.contains(&keep_index) || resolved.len() < 2 {
                    skipped.push(format!(
                        "op {}: merge cần ít nhất hai ref và keep nằm trong refs",
                        op_index + 1
                    ));
                    continue;
                }
                resolved
                    .iter()
                    .copied()
                    .filter(|index| *index != keep_index)
                    .collect()
            }
        };
        if to_remove.is_empty() {
            skipped.push(format!("op {}: không có gì để bỏ", op_index + 1));
            continue;
        }
        if removed.len() + to_remove.len() > max_loss {
            skipped.push(format!(
                "op {}: vượt giới hạn mất {} mục",
                op_index + 1,
                max_loss
            ));
            continue;
        }
        match op.kind {
            MemoryUpkeepOpKind::Retire => {
                for index in &to_remove {
                    removed.insert(*index);
                    used.insert(*index);
                    diff.push(MemoryDiffItem {
                        memory_id: entries[*index].id.clone(),
                        kind: MemoryUpkeepDiffKind::Retired,
                        before: entries[*index].text.clone(),
                        after: None,
                        reason: op.reason.clone(),
                    });
                }
            }
            MemoryUpkeepOpKind::Merge => {
                let keep_ref = op
                    .keep
                    .as_deref()
                    .and_then(|r| by_ref.get(r.trim()))
                    .copied()
                    .unwrap_or(resolved[0]);
                for index in &to_remove {
                    removed.insert(*index);
                    used.insert(*index);
                    diff.push(MemoryDiffItem {
                        memory_id: entries[*index].id.clone(),
                        kind: MemoryUpkeepDiffKind::Merged,
                        before: entries[*index].text.clone(),
                        after: Some(entries[keep_ref].text.clone()),
                        reason: op
                            .reason
                            .clone()
                            .or_else(|| Some(format!("gộp vào {}", entries[keep_ref].id))),
                    });
                }
                // The kept entry stays verbatim but cannot be named by a later op.
                used.insert(keep_ref);
            }
        }
    }
    if removed.is_empty() {
        return Ok(MemoryUpkeepApplied {
            batch_id: batch_id.to_string(),
            diff,
            skipped,
        });
    }
    let new_doc = EntriesDocument {
        entries: entries
            .iter()
            .enumerate()
            .filter(|(index, _)| !removed.contains(index))
            .map(|(_, entry)| entry.clone())
            .collect(),
        session_cursors: doc.session_cursors,
    };
    let previous_md = read_memory_md_unlocked(dir);
    let batch = MemoryBatch {
        batch_id: batch_id.to_string(),
        scope,
        created_ms: now_ms,
        undone: false,
        previous_memory_md: previous_md,
        touched: removed
            .iter()
            .map(|index| BatchEntrySnapshot {
                memory_id: entries[*index].id.clone(),
                previous: Some(entries[*index].clone()),
                applied_updated_ms: 0,
                applied_text: None,
                applied_source: None,
                applied_deleted: true,
                applied_index: Some(*index),
            })
            .collect(),
    };
    ensure_scope_writable(dir, scope).map_err(|_| ErrorCode::Internal)?;
    let batches_dir = dir.join(BATCHES_DIR);
    fs::create_dir_all(&batches_dir).map_err(|_| ErrorCode::Internal)?;
    let batch_bytes = serde_json::to_vec_pretty(&batch).map_err(|_| ErrorCode::Internal)?;
    write_atomic(&batches_dir.join(format!("{batch_id}.json")), &batch_bytes)
        .map_err(|_| ErrorCode::Internal)?;
    save_entries_doc_unlocked(dir, &new_doc).map_err(|_| ErrorCode::Internal)?;
    let rendered = render_memory_markdown(&new_doc.entries);
    write_memory_md_unlocked(dir, &rendered).map_err(|_| ErrorCode::Internal)?;
    Ok(MemoryUpkeepApplied {
        batch_id: batch_id.to_string(),
        diff,
        skipped,
    })
}
