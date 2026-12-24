//! Persistent two-scope memory storage, secret filtering, prompt budget
//! injection, batch undo, and two-phase background extraction
//! (DES-G5-204, DES-G5-205, DES-G5-206, SEC-G5-006, DES-G5-011).

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use windagent_gateway::{Message, ModelGateway, ModelRequest, Part, Role, ToolChoice};
use windagent_memory_api::{
    MemoryAction, MemoryEntry, MemoryScope, MemorySource, MemoryUndoResult,
};
use windagent_policy::action::normalize_path;
use windagent_redaction::redact_secrets;
use windagent_session_api::SessionUpdate;
use windagent_store::{ProfileRoot, ensure_workspace_gitignore, now_ms};
use windagent_types::{ErrorCode, ModelRef, SafeU64, SessionId};
use windagent_workspace::registry::Workspace;

use crate::context::estimate_tokens;
use crate::item::{Item, new_call_id};
use crate::plan::{new_ulid, write_atomic};

/// Per-file on-disk token cap for `MEMORY.md` (DES-G5-204).
pub const MAX_MEMORY_FILE_TOKENS: u64 = 2_500;
/// Total injected memory token cap across both scopes (DES-G5-206, NFR-M3A-005).
pub const MAX_INJECTED_MEMORY_TOKENS: u64 = 2_500;
/// Base injection budget for workspace memory (DES-G5-206).
pub const WORKSPACE_INJECT_BASE_TOKENS: u64 = 1_500;
/// Base injection budget for user memory (DES-G5-206).
pub const USER_INJECT_BASE_TOKENS: u64 = 1_000;
/// Evidence quote cap in characters (DES-G5-205).
pub const MAX_EVIDENCE_CHARS: usize = 500;
/// Tool output cap in condensed extraction transcript (DES-G5-205).
pub const MAX_EXTRACTION_TOOL_OUTPUT_CHARS: usize = 300;

const ENTRIES_FILE: &str = "entries.json";
const MEMORY_MD_FILE: &str = "MEMORY.md";
const BATCHES_DIR: &str = "batches";
const USER_BLOCK_HEADER: &str = "## Bộ nhớ người dùng (user)\n\n";
const WORKSPACE_BLOCK_HEADER: &str = "## Bộ nhớ workspace (workspace)\n\n";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EntriesDocument {
    #[serde(default)]
    entries: Vec<MemoryEntry>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    session_cursors: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchEntrySnapshot {
    memory_id: String,
    previous: Option<MemoryEntry>,
    applied_updated_ms: u64,
    #[serde(default)]
    applied_text: Option<String>,
    #[serde(default)]
    applied_source: Option<MemorySource>,
    /// PH21 upkeep: the entry was deleted by this batch (undo re-inserts `previous`).
    #[serde(default)]
    applied_deleted: bool,
    /// PH21 upkeep: original index of the deleted entry, so undo restores the
    /// exact entries.json order.
    #[serde(default)]
    applied_index: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct MemoryBatch {
    batch_id: String,
    scope: MemoryScope,
    created_ms: u64,
    #[serde(default)]
    undone: bool,
    previous_memory_md: Option<String>,
    touched: Vec<BatchEntrySnapshot>,
}

struct PendingConsolidation<'a> {
    dir: &'a Path,
    batch: MemoryBatch,
    previous_md: Option<String>,
    existing_entries: Vec<MemoryEntry>,
    simulated_entries: Vec<MemoryEntry>,
    updates: Vec<SessionUpdate>,
    consolidated_md: Option<String>,
}

fn scope_locks() -> &'static Mutex<HashMap<String, Arc<Mutex<()>>>> {
    static LOCKS: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
    LOCKS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn scope_file_lock(dir: &Path) -> Arc<Mutex<()>> {
    let key = normalize_path(&dir.to_string_lossy());
    let mut map = scope_locks()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Arc::clone(map.entry(key).or_insert_with(|| Arc::new(Mutex::new(()))))
}

/// Async lock registry ensuring at most one background extraction runs at a
/// time per memory scope directory.
#[derive(Default)]
pub struct ScopeExtractionLocks {
    locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl ScopeExtractionLocks {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn lock_for(&self, dir: &Path) -> Arc<tokio::sync::Mutex<()>> {
        let key = normalize_path(&dir.to_string_lossy());
        let mut map = self
            .locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Arc::clone(
            map.entry(key)
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }
}

/// Resolves the memory directory for a workspace/user scope.
#[must_use]
pub fn scope_memory_dir(workspace: &Workspace, scope: MemoryScope) -> PathBuf {
    match scope {
        MemoryScope::User => workspace.profile().memory_dir(),
        MemoryScope::Workspace => ProfileRoot::workspace_local(workspace.root()).memory_dir(),
    }
}

/// Resolves the memory directory from a profile root and optional workspace root.
#[must_use]
pub fn scope_dir_from_roots(
    profile: &ProfileRoot,
    workspace_root: Option<&Path>,
    scope: MemoryScope,
) -> Option<PathBuf> {
    match scope {
        MemoryScope::User => Some(profile.memory_dir()),
        MemoryScope::Workspace => {
            workspace_root.map(|root| ProfileRoot::workspace_local(root).memory_dir())
        }
    }
}

fn ensure_scope_writable(dir: &Path, scope: MemoryScope) -> Result<(), String> {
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

fn load_entries_doc_unlocked(dir: &Path) -> Result<EntriesDocument, String> {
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

fn save_entries_doc_unlocked(dir: &Path, doc: &EntriesDocument) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(doc)
        .map_err(|error| format!("Không mã hóa được entries.json: {error}"))?;
    write_atomic(&dir.join(ENTRIES_FILE), &bytes)
}

fn read_memory_md_unlocked(dir: &Path) -> Option<String> {
    let path = dir.join(MEMORY_MD_FILE);
    fs::read_to_string(path).ok()
}

fn write_memory_md_unlocked(dir: &Path, content: &str) -> Result<(), String> {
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

/// Filters memory entry text through the secret redactor (SEC-G5-006, DES-G5-011).
/// Returns `None` when empty or when nothing meaningful remains after redaction.
#[must_use]
pub fn filter_memory_text(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (clean, changed) = redact_secrets(trimmed);
    let clean_trimmed = clean.trim();
    if clean_trimmed.is_empty() {
        return None;
    }
    if changed {
        let residual = clean_trimmed.replace("[REDACTED]", "");
        if !residual.chars().any(char::is_alphanumeric) {
            return None;
        }
    }
    Some(clean_trimmed.to_string())
}

/// Filters evidence quote through the secret redactor (DES-G5-011, DES-G5-205):
/// drops evidence (`None`) when it contains any secret, otherwise caps at 500 chars.
#[must_use]
pub fn filter_memory_evidence(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (clean, changed) = redact_secrets(trimmed);
    if changed {
        return None;
    }
    Some(truncate_chars_plain(&clean, MAX_EVIDENCE_CHARS))
}

/// Redacts secrets from `MEMORY.md` content and enforces the 2,500-token per-file cap.
#[must_use]
pub fn filter_memory_markdown(raw: &str) -> String {
    let (clean, _) = redact_secrets(raw);
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    truncate_to_tokens(trimmed, MAX_MEMORY_FILE_TOKENS)
}

/// Renders a deterministic `MEMORY.md` from `entries`, prioritizing most recently
/// updated entries and capping at [`MAX_MEMORY_FILE_TOKENS`].
#[must_use]
pub fn render_memory_markdown(entries: &[MemoryEntry]) -> String {
    if entries.is_empty() {
        return String::new();
    }
    // Only order references. Evidence and the rest of each record stay in
    // the store, even when a large history contributes just a few bullets.
    let mut ordered: Vec<_> = entries.iter().collect();
    ordered.sort_unstable_by(|a, b| {
        b.updated_ms
            .get()
            .cmp(&a.updated_ms.get())
            .then_with(|| b.id.cmp(&a.id))
    });
    let mut out = String::new();
    for entry in ordered {
        if let Some(clean) = filter_memory_text(&entry.text) {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str("- ");
            out.push_str(&clean.replace('\n', " "));
            // Include the first overflowing line so truncate_to_tokens can
            // choose a line boundary and mark the omitted suffix as before.
            if estimate_tokens(out.len() as u64) > MAX_MEMORY_FILE_TOKENS {
                break;
            }
        }
    }
    filter_memory_markdown(&out)
}

/// Truncates `text` so `estimate_tokens(result.len() as u64) <= max_tokens`.
#[must_use]
pub fn truncate_to_tokens(text: &str, max_tokens: u64) -> String {
    if max_tokens == 0 || text.is_empty() {
        return String::new();
    }
    if estimate_tokens(text.len() as u64) <= max_tokens {
        return text.to_string();
    }
    let max_bytes = usize::try_from(max_tokens.saturating_mul(7) / 2).unwrap_or(usize::MAX);
    if max_bytes == 0 {
        return String::new();
    }
    const ELLIPSIS: &str = "\n…";
    if max_bytes <= ELLIPSIS.len() {
        let mut end = max_bytes;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        return text[..end].to_string();
    }
    let budget = max_bytes - ELLIPSIS.len();
    let mut end = budget.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    if let Some(newline_idx) = text[..end].rfind('\n')
        && newline_idx >= budget / 2
    {
        end = newline_idx;
    }
    let body = text[..end].trim_end();
    let mut out = if body.is_empty() {
        let mut fallback_end = budget.min(text.len());
        while fallback_end > 0 && !text.is_char_boundary(fallback_end) {
            fallback_end -= 1;
        }
        text[..fallback_end].to_string()
    } else {
        format!("{body}{ELLIPSIS}")
    };
    while estimate_tokens(out.len() as u64) > max_tokens && !out.is_empty() {
        out.pop();
    }
    out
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

/// Undoes one background extraction batch (`memory/undo`), restoring touched
/// entries and `MEMORY.md` when no post-batch conflicts exist (DES-G5-011).
pub fn undo_batch(
    dir: &Path,
    scope: MemoryScope,
    batch_id: &str,
) -> Result<MemoryUndoResult, ErrorCode> {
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
        return Ok(MemoryUndoResult {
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
        return Ok(MemoryUndoResult {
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

    Ok(MemoryUndoResult {
        undone: true,
        conflicts,
    })
}

// ---------------------------------------------------------------------------
// PH21 memory upkeep (tool-free cleanup, retire/merge only, undoable)
// ---------------------------------------------------------------------------

/// One PH21 upkeep operation parsed from the model reply. `retire` removes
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
    pub diff: Vec<windagent_memory_api::MemoryDiffItem>,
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

/// Applies validated PH21 upkeep ops as one undoable batch. Only entries with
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
    let mut diff: Vec<windagent_memory_api::MemoryDiffItem> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    let _ = now_ms;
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
                    diff.push(windagent_memory_api::MemoryDiffItem {
                        memory_id: entries[*index].id.clone(),
                        kind: windagent_memory_api::MemoryUpkeepDiffKind::Retired,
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
                    diff.push(windagent_memory_api::MemoryDiffItem {
                        memory_id: entries[*index].id.clone(),
                        kind: windagent_memory_api::MemoryUpkeepDiffKind::Merged,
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

/// Marks a persisted upkeep batch as undone in the upkeep report table (and
/// the memory batch itself is already marked by [`undo_batch`]).
#[must_use]
pub fn memory_upkeep_refs_preview(entries: &[MemoryEntry]) -> Vec<(String, MemoryEntry)> {
    upkeep_entry_refs(entries)
        .into_iter()
        .zip(entries.iter().cloned())
        .collect()
}

/// Builds the prompt memory segment injected into `SystemExtraSegments::memory`
/// (DES-G5-206, NFR-M3A-005).
///
/// Total budget ≤ 2,500 tokens: workspace up to 1,500, user up to 1,000, with
/// unused budget transferred to the other block. Order: `user` block, then
/// `workspace` block. Returns `None` when both `MEMORY.md` files are empty/absent.
#[must_use]
pub fn build_prompt_memory_segment(workspace: &Workspace) -> Option<String> {
    let user_dir = scope_memory_dir(workspace, MemoryScope::User);
    let ws_dir = scope_memory_dir(workspace, MemoryScope::Workspace);
    build_prompt_memory_segment_from_dirs(&user_dir, &ws_dir)
}

#[must_use]
pub fn build_prompt_memory_segment_from_dirs(
    user_dir: &Path,
    workspace_dir: &Path,
) -> Option<String> {
    let user_raw = read_sanitized_memory_md(user_dir);
    let ws_raw = read_sanitized_memory_md(workspace_dir);
    assemble_memory_segment(user_raw, ws_raw)
}

/// Như [`build_prompt_memory_segment`] nhưng chỉ giữ các khối `MEMORY.md`
/// (user, workspace) có ít nhất một từ truy vấn (≥ 3 ký tự) xuất hiện (CT3a
/// `memory_relevance`). Khối được xếp theo điểm giảm dần — cùng điểm giữ thứ
/// tự gốc — và ghép theo thứ hạng đó, rồi dùng chung ngân sách token hiện có.
/// Không khối nào khớp → `None` (không tiêm memory). `query` rỗng → fallback
/// [`build_prompt_memory_segment`].
#[must_use]
pub fn build_prompt_memory_segment_relevant(workspace: &Workspace, query: &str) -> Option<String> {
    let user_dir = scope_memory_dir(workspace, MemoryScope::User);
    let ws_dir = scope_memory_dir(workspace, MemoryScope::Workspace);
    build_prompt_memory_segment_relevant_from_dirs(&user_dir, &ws_dir, query)
}

#[must_use]
pub fn build_prompt_memory_segment_relevant_from_dirs(
    user_dir: &Path,
    workspace_dir: &Path,
    query: &str,
) -> Option<String> {
    if query.trim().is_empty() {
        return build_prompt_memory_segment_from_dirs(user_dir, workspace_dir);
    }
    let tokens = query_tokens(query);
    if tokens.is_empty() {
        return None;
    }
    let user_body =
        read_sanitized_memory_md(user_dir).and_then(|raw| relevant_memory_body(&raw, &tokens));
    let ws_body =
        read_sanitized_memory_md(workspace_dir).and_then(|raw| relevant_memory_body(&raw, &tokens));
    assemble_memory_segment(user_body, ws_body)
}

fn query_tokens(query: &str) -> Vec<String> {
    let mut tokens: Vec<String> = Vec::new();
    for word in query.to_lowercase().split(|c: char| !c.is_alphanumeric()) {
        if word.chars().count() >= 3 && !tokens.iter().any(|seen| seen == word) {
            tokens.push(word.to_string());
        }
    }
    tokens
}

struct MemoryBlock {
    heading: Option<String>,
    body: String,
}

impl MemoryBlock {
    fn render(&self) -> String {
        match &self.heading {
            Some(heading) => format!("{heading}\n{}", self.body),
            None => self.body.clone(),
        }
    }
}

/// Tách mỗi `MEMORY.md` thành khối theo dòng trống; heading gần nhất gắn với
/// khối, và mỗi dòng list (`- `/`* `) là một khối riêng để lọc theo từng
/// entry memory.
fn memory_blocks(text: &str) -> Vec<MemoryBlock> {
    fn flush(blocks: &mut Vec<MemoryBlock>, current: &mut Vec<String>, heading: &Option<String>) {
        if !current.is_empty() {
            let body = current.join("\n").trim().to_string();
            if !body.is_empty() {
                blocks.push(MemoryBlock {
                    heading: heading.clone(),
                    body,
                });
            }
            current.clear();
        }
    }
    let mut blocks = Vec::new();
    let mut heading: Option<String> = None;
    let mut current: Vec<String> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            flush(&mut blocks, &mut current, &heading);
            continue;
        }
        if trimmed.starts_with('#') {
            flush(&mut blocks, &mut current, &heading);
            heading = Some(trimmed.to_string());
            continue;
        }
        let is_list_item = trimmed.starts_with("- ") || trimmed.starts_with("* ");
        if is_list_item && !current.is_empty() {
            flush(&mut blocks, &mut current, &heading);
        }
        current.push(trimmed.to_string());
    }
    flush(&mut blocks, &mut current, &heading);
    blocks
}

fn relevant_memory_body(raw: &str, tokens: &[String]) -> Option<String> {
    let mut scored: Vec<(usize, usize, String)> = Vec::new();
    for (index, block) in memory_blocks(raw).into_iter().enumerate() {
        let rendered = block.render();
        let lower = rendered.to_lowercase();
        let words: Vec<&str> = lower
            .split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .collect();
        let score = tokens
            .iter()
            .filter(|token| words.contains(&token.as_str()))
            .count();
        if score > 0 {
            scored.push((score, index, rendered));
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    (!scored.is_empty()).then(|| {
        scored
            .into_iter()
            .map(|(_, _, text)| text)
            .collect::<Vec<_>>()
            .join("\n\n")
    })
}

fn assemble_memory_segment(user_raw: Option<String>, ws_raw: Option<String>) -> Option<String> {
    let user_full = user_raw.map(|body| format!("{USER_BLOCK_HEADER}{body}"));
    let ws_full = ws_raw.map(|body| format!("{WORKSPACE_BLOCK_HEADER}{body}"));

    let user_tokens = user_full
        .as_ref()
        .map_or(0, |text| estimate_tokens(text.len() as u64));
    let ws_tokens = ws_full
        .as_ref()
        .map_or(0, |text| estimate_tokens(text.len() as u64));

    let both_present = user_full.is_some() && ws_full.is_some();
    let join_reserve = if both_present { 2 } else { 0 };
    let usable_total = MAX_INJECTED_MEMORY_TOKENS.saturating_sub(join_reserve);

    let (user_budget, ws_budget) = if user_tokens <= USER_INJECT_BASE_TOKENS
        && ws_tokens <= WORKSPACE_INJECT_BASE_TOKENS
        && user_tokens.saturating_add(ws_tokens) <= usable_total
    {
        (user_tokens, ws_tokens)
    } else if ws_tokens < WORKSPACE_INJECT_BASE_TOKENS {
        (usable_total.saturating_sub(ws_tokens), ws_tokens)
    } else if user_tokens < USER_INJECT_BASE_TOKENS {
        (user_tokens, usable_total.saturating_sub(user_tokens))
    } else {
        (
            USER_INJECT_BASE_TOKENS,
            usable_total.saturating_sub(USER_INJECT_BASE_TOKENS),
        )
    };

    let mut sections = Vec::new();
    if let Some(user_text) = user_full {
        let trimmed = truncate_to_tokens(&user_text, user_budget);
        if !trimmed.trim().is_empty() {
            sections.push(trimmed);
        }
    }
    if let Some(ws_text) = ws_full {
        let trimmed = truncate_to_tokens(&ws_text, ws_budget);
        if !trimmed.trim().is_empty() {
            sections.push(trimmed);
        }
    }
    if sections.is_empty() {
        return None;
    }
    let joined = sections.join("\n\n");
    let final_text = truncate_to_tokens(&joined, MAX_INJECTED_MEMORY_TOKENS);
    if final_text.trim().is_empty() {
        None
    } else {
        Some(final_text)
    }
}

fn read_sanitized_memory_md(dir: &Path) -> Option<String> {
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

/// Summary of one completed background extraction run (never holds memory text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractionRunReport {
    pub updates: Vec<SessionUpdate>,
    pub conflicts: Vec<String>,
    pub added_count: usize,
    pub merged_count: usize,
    pub used_fallback: bool,
    pub cursor_seq: u64,
}

#[derive(Debug, Clone)]
pub enum ExtractionOutcome {
    NoNewMessages,
    Applied(ExtractionRunReport),
}

#[derive(Debug, Deserialize)]
struct ExtractedItemRaw {
    scope: String,
    text: String,
    #[serde(default)]
    evidence: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Phase1Payload {
    Array(Vec<ExtractedItemRaw>),
    Object {
        #[serde(alias = "entries", alias = "items")]
        memories: Vec<ExtractedItemRaw>,
    },
}

/// Checks whether `items` has any non-system user message newer than the stored
/// extraction cursor for `session_id` in `workspace_dir/entries.json`.
pub fn has_new_user_messages(
    workspace_dir: &Path,
    session_id: &SessionId,
    items: &[(u64, Item)],
) -> bool {
    let cursor = session_extraction_cursor(workspace_dir, session_id).unwrap_or(0);
    items
        .iter()
        .any(|(seq, item)| *seq > cursor && matches!(item, Item::UserMessage { system: false, .. }))
}

fn session_extraction_cursor(workspace_dir: &Path, session_id: &SessionId) -> Option<u64> {
    let lock = scope_file_lock(workspace_dir);
    let _guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let doc = load_entries_doc_unlocked(workspace_dir).ok()?;
    doc.session_cursors.get(session_id.as_str()).copied()
}

fn update_session_cursor(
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

/// Runs two-phase background memory extraction for `session_id` over `items`
/// with sequence numbers above the persisted cursor (DES-G5-205, POC-G5-004).
#[allow(clippy::too_many_arguments)]
pub async fn extract_session_memories<G>(
    session_id: &SessionId,
    user_dir: &Path,
    workspace_dir: &Path,
    items: &[(u64, Item)],
    gateway: &G,
    primary_model: &ModelRef,
    fallback_model: Option<&ModelRef>,
    extraction_locks: &ScopeExtractionLocks,
    background: bool,
    cancel: &CancellationToken,
) -> Result<ExtractionOutcome, String>
where
    G: ModelGateway + ?Sized,
{
    let cursor = session_extraction_cursor(workspace_dir, session_id).unwrap_or(0);
    let new_items: Vec<&(u64, Item)> = items.iter().filter(|(seq, _)| *seq > cursor).collect();

    let mut raw_user_messages = Vec::new();
    let mut max_user_seq = None;
    for (seq, item) in &new_items {
        if let Item::UserMessage {
            content,
            system: false,
            ..
        } = item
        {
            let text = content
                .iter()
                .filter_map(|block| match block {
                    windagent_session_api::ContentBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            if !text.trim().is_empty() {
                raw_user_messages.push(text);
                max_user_seq = Some(max_user_seq.map_or(*seq, |prev: u64| prev.max(*seq)));
            }
        }
    }

    let Some(max_user_seq) = max_user_seq else {
        return Ok(ExtractionOutcome::NoNewMessages);
    };

    let condensed = build_condensed_transcript(&new_items);
    let (redacted_transcript, _) = redact_secrets(&condensed);
    if redacted_transcript.trim().is_empty() {
        update_session_cursor(workspace_dir, session_id, max_user_seq)?;
        return Ok(ExtractionOutcome::NoNewMessages);
    }

    // Phase 1: per-session extraction (retrying once with fallback_model on failure/rate limit).
    let phase1 = call_model_with_fallback(
        gateway,
        phase1_request(primary_model.clone(), &redacted_transcript, background),
        fallback_model,
        cancel,
    )
    .await;
    if cancel.is_cancelled() {
        return Ok(ExtractionOutcome::NoNewMessages);
    }
    let (phase1_text, mut used_fallback) = phase1?;

    let candidates = parse_phase1_candidates(&phase1_text, &raw_user_messages);
    if candidates.is_empty() {
        update_session_cursor(workspace_dir, session_id, max_user_seq)?;
        return Ok(ExtractionOutcome::Applied(ExtractionRunReport {
            updates: Vec::new(),
            conflicts: Vec::new(),
            added_count: 0,
            merged_count: 0,
            used_fallback,
            cursor_seq: max_user_seq,
        }));
    }

    let mut by_scope: BTreeMap<u8, Vec<(MemoryScope, String, Option<String>)>> = BTreeMap::new();
    for cand in candidates {
        let key = match cand.scope {
            MemoryScope::Workspace => 0,
            MemoryScope::User => 1,
        };
        by_scope
            .entry(key)
            .or_default()
            .push((cand.scope, cand.text, cand.evidence));
    }

    let mut pending = Vec::new();
    let mut extraction_guards = Vec::new();

    // Phase 2: per-scope consolidation under per-scope extraction lock.
    for (_, group) in by_scope {
        let scope = group[0].0;
        let dir = match scope {
            MemoryScope::Workspace => workspace_dir,
            MemoryScope::User => user_dir,
        };
        let scope_mutex = extraction_locks.lock_for(dir);
        extraction_guards.push(tokio::select! {
            guard = scope_mutex.lock_owned() => guard,
            () = cancel.cancelled() => return Ok(ExtractionOutcome::NoNewMessages),
        });
        if cancel.is_cancelled() {
            return Ok(ExtractionOutcome::NoNewMessages);
        }

        let (batch_id, prev_md, existing_entries) = {
            let file_lock = scope_file_lock(dir);
            let _guard = file_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let doc = load_entries_doc_unlocked(dir)?;
            let prev_md = read_memory_md_unlocked(dir).map(|md| redact_secrets(&md).0);
            (new_ulid(), prev_md, doc.entries)
        };

        let now = SafeU64::saturating(u64::try_from(now_ms()).unwrap_or(0));
        let mut simulated_entries = existing_entries.clone();
        let mut by_text = HashMap::with_capacity(existing_entries.len());
        for (idx, entry) in existing_entries.iter().enumerate() {
            by_text
                .entry(normalize_memory_text(&entry.text))
                .or_insert(idx);
        }
        let mut touched = Vec::new();
        let mut scope_updates = Vec::new();

        for (_, text, evidence) in group {
            let norm = normalize_memory_text(&text);
            if let Some(&idx) = by_text.get(&norm) {
                let prev = simulated_entries[idx].clone();
                touched.push(BatchEntrySnapshot {
                    memory_id: prev.id.clone(),
                    previous: Some(prev),
                    applied_updated_ms: now.get(),
                    applied_text: Some(text.clone()),
                    applied_source: Some(MemorySource::Extraction),
                    applied_deleted: false,
                    applied_index: None,
                });
                simulated_entries[idx].text = text;
                if evidence.is_some() {
                    simulated_entries[idx].evidence = evidence;
                }
                simulated_entries[idx].source = MemorySource::Extraction;
                simulated_entries[idx].is_new = true;
                simulated_entries[idx].updated_ms = now;
                scope_updates.push(SessionUpdate::MemoryUpdated {
                    memory_id: simulated_entries[idx].id.clone(),
                    scope,
                    action: MemoryAction::Merged,
                    is_new: true,
                    batch_id: Some(batch_id.clone()),
                });
            } else {
                let entry = MemoryEntry {
                    id: new_ulid(),
                    scope,
                    text: text.clone(),
                    evidence,
                    source: MemorySource::Extraction,
                    is_new: true,
                    created_ms: now,
                    updated_ms: now,
                };
                touched.push(BatchEntrySnapshot {
                    memory_id: entry.id.clone(),
                    previous: None,
                    applied_updated_ms: now.get(),
                    applied_text: Some(text),
                    applied_source: Some(MemorySource::Extraction),
                    applied_deleted: false,
                    applied_index: None,
                });
                scope_updates.push(SessionUpdate::MemoryUpdated {
                    memory_id: entry.id.clone(),
                    scope,
                    action: MemoryAction::Added,
                    is_new: true,
                    batch_id: Some(batch_id.clone()),
                });
                simulated_entries.push(entry);
            }
        }

        // Phase 2 consolidation model call into MEMORY.md (falls back to
        // deterministic rendering when the model errors or returns empty).
        let phase2 = call_model_with_fallback(
            gateway,
            phase2_request(
                primary_model.clone(),
                scope,
                prev_md.as_deref(),
                &simulated_entries,
                background,
            ),
            fallback_model,
            cancel,
        )
        .await;
        if cancel.is_cancelled() {
            return Ok(ExtractionOutcome::NoNewMessages);
        }
        let consolidated_md = phase2.ok().and_then(|(md, fb_used)| {
            used_fallback |= fb_used;
            let filtered = filter_memory_markdown(&md);
            (!filtered.is_empty()).then_some(filtered)
        });
        let batch = MemoryBatch {
            batch_id,
            scope,
            created_ms: now.get(),
            undone: false,
            previous_memory_md: None,
            touched,
        };
        pending.push(PendingConsolidation {
            dir,
            batch,
            previous_md: prev_md,
            existing_entries,
            simulated_entries,
            updates: scope_updates,
            consolidated_md,
        });
    }

    // Both scopes must finish their model calls before any batch or cursor is written.
    let file_locks: Vec<_> = pending
        .iter()
        .map(|scope| scope_file_lock(scope.dir))
        .collect();
    let _file_guards: Vec<_> = file_locks
        .iter()
        .map(|lock| {
            lock.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        })
        .collect();
    if cancel.is_cancelled() {
        return Ok(ExtractionOutcome::NoNewMessages);
    }

    let mut all_updates = Vec::new();
    let mut conflicts = Vec::new();
    let mut workspace_cursor_saved = false;
    for PendingConsolidation {
        dir,
        mut batch,
        previous_md,
        existing_entries,
        simulated_entries,
        updates,
        consolidated_md,
    } in pending
    {
        let mut current_doc = load_entries_doc_unlocked(dir)?;
        batch.created_ms = u64::try_from(now_ms()).unwrap_or(0);
        batch.previous_memory_md = read_memory_md_unlocked(dir).map(|md| redact_secrets(&md).0);
        let snapshot_changed =
            current_doc.entries != existing_entries || batch.previous_memory_md != previous_md;
        batch.touched.retain_mut(|snap| {
            let current_pos = current_doc
                .entries
                .iter()
                .position(|e| e.id == snap.memory_id);
            if current_pos.map(|idx| &current_doc.entries[idx]) != snap.previous.as_ref() {
                conflicts.push(snap.memory_id.clone());
                return false;
            }
            // Extraction only adds or merges entries. Record the applied version for undo.
            let applied = simulated_entries
                .iter()
                .find(|entry| entry.id == snap.memory_id)
                .expect("touched entry in the simulation");
            if let Some(idx) = current_pos {
                current_doc.entries[idx] = applied.clone();
            } else {
                current_doc.entries.push(applied.clone());
            }
            snap.applied_text = Some(redact_secrets(&applied.text).0);
            if let Some(previous) = &mut snap.previous {
                previous.text = redact_secrets(&previous.text).0;
                if let Some(evidence) = &mut previous.evidence {
                    *evidence = redact_secrets(evidence).0;
                }
            }
            true
        });

        ensure_scope_writable(dir, batch.scope)?;
        if batch.scope == MemoryScope::Workspace {
            let cursor_slot = current_doc
                .session_cursors
                .entry(session_id.as_str().to_string())
                .or_insert(0);
            *cursor_slot = (*cursor_slot).max(max_user_seq);
            workspace_cursor_saved = true;
        }
        if batch.touched.is_empty() {
            if batch.scope == MemoryScope::Workspace {
                save_entries_doc_unlocked(dir, &current_doc)?;
            }
            continue;
        }

        let consolidated_md = consolidated_md
            .filter(|_| !snapshot_changed)
            .unwrap_or_else(|| render_memory_markdown(&current_doc.entries));
        let batch_bytes = serde_json::to_vec_pretty(&batch)
            .map_err(|error| format!("Không mã hóa được batch hoàn tác: {error}"))?;

        {
            let batches_dir = dir.join(BATCHES_DIR);
            fs::create_dir_all(&batches_dir)
                .map_err(|error| format!("Không tạo được thư mục batches: {error}"))?;
            write_atomic(
                &batches_dir.join(format!("{}.json", batch.batch_id)),
                &batch_bytes,
            )?;
            save_entries_doc_unlocked(dir, &current_doc)?;
            write_memory_md_unlocked(dir, &consolidated_md)?;
        }

        all_updates.extend(updates.into_iter().filter(|update| {
            matches!(update, SessionUpdate::MemoryUpdated { memory_id, .. }
                if batch.touched.iter().any(|snap| &snap.memory_id == memory_id))
        }));
    }

    if !workspace_cursor_saved {
        update_session_cursor(workspace_dir, session_id, max_user_seq)?;
    }

    let added_count = all_updates
        .iter()
        .filter(|update| {
            matches!(
                update,
                SessionUpdate::MemoryUpdated {
                    action: MemoryAction::Added,
                    ..
                }
            )
        })
        .count();
    Ok(ExtractionOutcome::Applied(ExtractionRunReport {
        merged_count: all_updates.len() - added_count,
        updates: all_updates,
        conflicts,
        added_count,
        used_fallback,
        cursor_seq: max_user_seq,
    }))
}

async fn call_model_with_fallback<G>(
    gateway: &G,
    primary_req: ModelRequest,
    fallback_model: Option<&ModelRef>,
    cancel: &CancellationToken,
) -> Result<(String, bool), String>
where
    G: ModelGateway + ?Sized,
{
    match crate::summary::collect_summary(gateway, primary_req.clone(), cancel).await {
        Ok(text) => Ok((text, false)),
        Err(primary_err) => {
            if cancel.is_cancelled() {
                return Err(primary_err);
            }
            let Some(fb) = fallback_model else {
                return Err(primary_err);
            };
            let mut retry_req = primary_req;
            retry_req.call_id = new_call_id();
            retry_req.model = fb.clone();
            let text = crate::summary::collect_summary(gateway, retry_req, cancel)
                .await
                .map_err(|fb_err| format!("primary: {primary_err}; fallback: {fb_err}"))?;
            Ok((text, true))
        }
    }
}

fn build_condensed_transcript(items: &[&(u64, Item)]) -> String {
    let mut out = String::new();
    for (_, item) in items {
        match item {
            Item::UserMessage {
                content,
                system: false,
                ..
            } => {
                let text = content
                    .iter()
                    .filter_map(|block| match block {
                        windagent_session_api::ContentBlock::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                if !text.trim().is_empty() {
                    out.push_str("USER: ");
                    out.push_str(text.trim());
                    out.push('\n');
                }
            }
            Item::AssistantMessage {
                text, tool_calls, ..
            } => {
                if !text.trim().is_empty() {
                    out.push_str("ASSISTANT: ");
                    out.push_str(text.trim());
                    out.push('\n');
                }
                if !tool_calls.is_empty() {
                    let names: Vec<&str> = tool_calls.iter().map(|c| c.tool.as_str()).collect();
                    out.push_str("TOOLS: ");
                    out.push_str(&names.join(", "));
                    out.push('\n');
                }
            }
            Item::ToolResult {
                tool,
                text,
                is_error,
                ..
            } => {
                out.push_str(&format!(
                    "TOOL_RESULT ({tool}, {}): {}\n",
                    if *is_error { "error" } else { "ok" },
                    truncate_chars_plain(text.trim(), MAX_EXTRACTION_TOOL_OUTPUT_CHARS)
                ));
            }
            _ => {}
        }
    }
    out
}

fn phase1_request(model: ModelRef, redacted_transcript: &str, background: bool) -> ModelRequest {
    ModelRequest {
        call_id: new_call_id(),
        model,
        system: "Extract durable user preferences, coding conventions, and explicit corrections \
                 from the session transcript. Do NOT record one-off task facts (what was fixed or \
                 which file was edited) or facts originating only from tool/web output. \
                 Return a strict JSON array of objects: \
                 [{\"scope\":\"user\"|\"workspace\",\"text\":\"...\",\"evidence\":\"verbatim quote from USER\"}]. \
                 Every item MUST include a verbatim quote in `evidence` from a USER message. \
                 If none exist, return `[]`. Never include secrets, tokens, or passwords."
            .to_string(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text(redacted_transcript.to_string())],
        }],
        tools: Vec::new(),
        tool_choice: ToolChoice::None,
        max_output_tokens: Some(1024),
        temperature: Some(0.0),
        reasoning_effort: None,
        stop: Vec::new(),
        background,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    }
}

fn phase2_request(
    model: ModelRef,
    scope: MemoryScope,
    previous_md: Option<&str>,
    entries: &[MemoryEntry],
    background: bool,
) -> ModelRequest {
    let mut payload = String::new();
    if let Some(prev) = previous_md
        && !prev.trim().is_empty()
    {
        payload.push_str("Existing MEMORY.md:\n");
        payload.push_str(&filter_memory_markdown(prev));
        payload.push_str("\n\n");
    }
    // Bound both inputs independently so the previous summary cannot crowd
    // out new rules, and never send the unbounded entries.json to the model.
    payload.push_str("Most recent active entries (newest first, limited):\n");
    payload.push_str(&render_memory_markdown(entries));
    let scope_label = match scope {
        MemoryScope::User => "user (cross-workspace preferences)",
        MemoryScope::Workspace => "workspace (project conventions)",
    };
    ModelRequest {
        call_id: new_call_id(),
        model,
        system: format!(
            "Consolidate the {scope_label} memory entries into a concise Markdown `MEMORY.md` \
             document under 2,500 tokens. Deduplicate overlapping points, keep the newest \
             preferences/conventions, and output only Markdown bullet points (no secrets or keys)."
        ),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text(payload)],
        }],
        tools: Vec::new(),
        tool_choice: ToolChoice::None,
        max_output_tokens: Some(2048),
        temperature: Some(0.0),
        reasoning_effort: None,
        stop: Vec::new(),
        background,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    }
}

struct VerifiedCandidate {
    scope: MemoryScope,
    text: String,
    evidence: Option<String>,
}

fn parse_phase1_candidates(raw: &str, user_messages: &[String]) -> Vec<VerifiedCandidate> {
    let Some(json_slice) = extract_json_slice(raw) else {
        return Vec::new();
    };
    let parsed: Phase1Payload = match serde_json::from_str(json_slice) {
        Ok(payload) => payload,
        Err(_) => return Vec::new(),
    };
    let items = match parsed {
        Phase1Payload::Array(items) => items,
        Phase1Payload::Object { memories } => memories,
    };

    let normalized_user_msgs: Vec<String> = user_messages
        .iter()
        .map(|msg| normalize_whitespace_lower(msg))
        .collect();
    let redacted_user_msgs: Vec<String> = user_messages
        .iter()
        .map(|msg| normalize_whitespace_lower(&redact_secrets(msg).0))
        .collect();

    // Different spellings in one extraction produce a single snapshot and
    // notification per scope. Keep the last validated wording and evidence.
    let mut positions = HashMap::new();
    let mut out = Vec::new();
    for item in items {
        let scope = match item.scope.trim().to_ascii_lowercase().as_str() {
            "user" | "global" => MemoryScope::User,
            "workspace" | "project" => MemoryScope::Workspace,
            _ => continue,
        };
        let Some(raw_evidence) = item.evidence.as_deref().map(str::trim) else {
            continue;
        };
        if raw_evidence.is_empty() {
            continue;
        }
        let norm_ev = normalize_whitespace_lower(raw_evidence);
        if norm_ev.is_empty() {
            continue;
        }
        let evidence_in_user = normalized_user_msgs
            .iter()
            .chain(redacted_user_msgs.iter())
            .any(|msg| msg.contains(&norm_ev));
        if !evidence_in_user {
            continue;
        }
        let Some(clean_text) = filter_memory_text(&item.text) else {
            continue;
        };
        let clean_evidence = filter_memory_evidence(raw_evidence);
        let key = (scope, normalize_memory_text(&clean_text));
        let candidate = VerifiedCandidate {
            scope,
            text: clean_text,
            evidence: clean_evidence,
        };
        if let Some(&idx) = positions.get(&key) {
            out[idx] = candidate;
        } else {
            positions.insert(key, out.len());
            out.push(candidate);
        }
    }
    out
}

fn extract_json_slice(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    if trimmed.starts_with('[') || trimmed.starts_with('{') {
        return Some(trimmed);
    }
    if let Some(fence_start) = trimmed.find("```") {
        let after_fence = &trimmed[fence_start + 3..];
        let body_start = after_fence.find('\n').map_or(0, |idx| idx + 1);
        let body = &after_fence[body_start..];
        if let Some(fence_end) = body.find("```") {
            return Some(body[..fence_end].trim());
        }
    }
    let arr_start = trimmed.find('[');
    let arr_end = trimmed.rfind(']');
    if let (Some(s), Some(e)) = (arr_start, arr_end)
        && s < e
    {
        return Some(&trimmed[s..=e]);
    }
    let obj_start = trimmed.find('{');
    let obj_end = trimmed.rfind('}');
    if let (Some(s), Some(e)) = (obj_start, obj_end)
        && s < e
    {
        return Some(&trimmed[s..=e]);
    }
    None
}

fn normalize_whitespace_lower(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn normalize_memory_text(text: &str) -> String {
    normalize_whitespace_lower(text)
        .trim_matches(|c: char| matches!(c, '.' | ',' | ';' | ':' | '-' | '!' | '?'))
        .to_string()
}

fn truncate_chars_plain(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    text.chars().take(max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_split_and_transfer_never_exceed_2500_tokens() {
        let user_dir = tempfile::tempdir().unwrap();
        let ws_dir = tempfile::tempdir().unwrap();

        // Both large: workspace <= 1500, user <= 1000, total <= 2500.
        let large_ws = "- workspace rule line\n".repeat(400);
        let large_user = "- user preference line\n".repeat(400);
        fs::write(ws_dir.path().join(MEMORY_MD_FILE), &large_ws).unwrap();
        fs::write(user_dir.path().join(MEMORY_MD_FILE), &large_user).unwrap();

        let both = build_prompt_memory_segment_from_dirs(user_dir.path(), ws_dir.path()).unwrap();
        let total_tokens = estimate_tokens(both.len() as u64);
        assert!(
            total_tokens <= MAX_INJECTED_MEMORY_TOKENS,
            "total={total_tokens}"
        );

        let ws_idx = both.find(WORKSPACE_BLOCK_HEADER).expect("workspace block");
        let user_part = &both[..ws_idx];
        let ws_part = &both[ws_idx..];
        let user_part_tokens = estimate_tokens(user_part.trim_end().len() as u64);
        let ws_part_tokens = estimate_tokens(ws_part.len() as u64);
        assert!(
            user_part_tokens <= USER_INJECT_BASE_TOKENS,
            "user_part_tokens={user_part_tokens}"
        );
        assert!(
            ws_part_tokens <= WORKSPACE_INJECT_BASE_TOKENS,
            "ws_part_tokens={ws_part_tokens}"
        );
        assert!(user_part_tokens >= 900);
        assert!(ws_part_tokens >= 1400);

        // Empty workspace -> unused 1500 transfers to user (up to 2500).
        fs::remove_file(ws_dir.path().join(MEMORY_MD_FILE)).unwrap();
        let user_only =
            build_prompt_memory_segment_from_dirs(user_dir.path(), ws_dir.path()).unwrap();
        let user_only_tokens = estimate_tokens(user_only.len() as u64);
        assert!(user_only_tokens <= MAX_INJECTED_MEMORY_TOKENS);
        assert!(
            user_only_tokens > 2_000,
            "expected unused workspace budget transfer, got {user_only_tokens}"
        );

        // Small user (100 bytes) + large workspace -> workspace gets > 2,000 tokens.
        fs::write(user_dir.path().join(MEMORY_MD_FILE), "- short user rule").unwrap();
        fs::write(ws_dir.path().join(MEMORY_MD_FILE), &large_ws).unwrap();
        let ws_expanded =
            build_prompt_memory_segment_from_dirs(user_dir.path(), ws_dir.path()).unwrap();
        let ws_expanded_tokens = estimate_tokens(ws_expanded.len() as u64);
        assert!(ws_expanded_tokens <= MAX_INJECTED_MEMORY_TOKENS);
        assert!(
            ws_expanded_tokens > 2_000,
            "expected unused user budget transfer, got {ws_expanded_tokens}"
        );
    }

    #[test]
    fn secret_filter_drops_and_redacts_keys_and_clears_secret_evidence() {
        assert_eq!(filter_memory_text("sk-1234567890abcdef"), None);
        assert_eq!(filter_memory_text("ghp_1234567890abcdef"), None);
        assert_eq!(filter_memory_text("AKIAIOSFODNN7EXAMPLE"), None);

        let mixed = filter_memory_text("Use token sk-1234567890abcdef in dev").unwrap();
        assert!(!mixed.contains("sk-1234567890abcdef"));
        assert!(mixed.contains("[REDACTED]"));

        assert_eq!(
            filter_memory_evidence("my key is AKIAIOSFODNN7EXAMPLE"),
            None
        );
        assert!(filter_memory_evidence("Use 4-space indentation").is_some());
    }
}
