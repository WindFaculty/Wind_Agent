//! Reads a finished session for lasting preferences and conventions.
//!
//! First a model proposes entries, each with a quote the user really wrote;
//! then, per scope, a model rewrites `MEMORY.md`. Nothing is written until both
//! scopes have their answers, and an entry someone changed in between is left
//! alone.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde::Deserialize;
use tokio_util::sync::CancellationToken;
use windagent_clock::{new_ulid, now_ms};
use windagent_disk::{normalize_path, write_atomic};
use windagent_memory_api::{MemoryAction, MemoryEntry, MemoryScope, MemorySource};
use windagent_redaction::redact_secrets;
use windagent_types::{ModelRef, SafeU64, SessionId};

use crate::store::{
    BATCHES_DIR, BatchEntrySnapshot, MemoryBatch, ensure_scope_writable, load_entries_doc_unlocked,
    read_memory_md_unlocked, save_entries_doc_unlocked, scope_file_lock, session_extraction_cursor,
    update_session_cursor, write_memory_md_unlocked,
};
use crate::text::{
    filter_memory_evidence, filter_memory_markdown, filter_memory_text, normalize_memory_text,
    normalize_whitespace_lower, render_memory_markdown, truncate_chars_plain,
};
use crate::transcript::{Said, TranscriptLine};
use crate::{MemoryChange, MemoryHost, ModelCall};

/// Tool output cap in condensed extraction transcript (DES-G5-205).
const MAX_EXTRACTION_TOOL_OUTPUT_CHARS: usize = 300;

/// One reading of one session.
pub struct Extraction<'a> {
    pub session: &'a SessionId,
    pub user_dir: &'a Path,
    pub workspace_dir: &'a Path,
    pub transcript: &'a [TranscriptLine],
    pub model: &'a ModelRef,
    pub fallback: Option<&'a ModelRef>,
    pub background: bool,
}

struct PendingConsolidation<'a> {
    dir: &'a Path,
    batch: MemoryBatch,
    previous_md: Option<String>,
    existing_entries: Vec<MemoryEntry>,
    simulated_entries: Vec<MemoryEntry>,
    updates: Vec<MemoryChange>,
    consolidated_md: Option<String>,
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

/// Summary of one completed background extraction run (never holds memory text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractionRunReport {
    pub updates: Vec<MemoryChange>,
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

/// The user said something after what was last read of this session.
pub fn has_new_user_messages(
    workspace_dir: &Path,
    session: &SessionId,
    transcript: &[TranscriptLine],
) -> bool {
    let cursor = session_extraction_cursor(workspace_dir, session).unwrap_or(0);
    transcript
        .iter()
        .any(|line| line.seq > cursor && matches!(line.said, Said::User(_)))
}

impl Extraction<'_> {
    /// Reads what the session said since last time and writes what is worth
    /// keeping. Cancelling writes nothing.
    pub async fn run(
        &self,
        host: &dyn MemoryHost,
        extraction_locks: &ScopeExtractionLocks,
        cancel: &CancellationToken,
    ) -> Result<ExtractionOutcome, String> {
        extract(self, host, extraction_locks, cancel).await
    }
}

async fn extract(
    extraction: &Extraction<'_>,
    host: &dyn MemoryHost,
    extraction_locks: &ScopeExtractionLocks,
    cancel: &CancellationToken,
) -> Result<ExtractionOutcome, String> {
    let &Extraction {
        session: session_id,
        user_dir,
        workspace_dir,
        transcript,
        model: primary_model,
        fallback: fallback_model,
        background,
    } = extraction;
    let cursor = session_extraction_cursor(workspace_dir, session_id).unwrap_or(0);
    let new_lines: Vec<&TranscriptLine> =
        transcript.iter().filter(|line| line.seq > cursor).collect();

    let mut raw_user_messages = Vec::new();
    let mut max_user_seq = None;
    for line in &new_lines {
        if let Said::User(text) = &line.said
            && !text.trim().is_empty()
        {
            raw_user_messages.push(text.clone());
            max_user_seq = Some(max_user_seq.map_or(line.seq, |prev: u64| prev.max(line.seq)));
        }
    }

    let Some(max_user_seq) = max_user_seq else {
        return Ok(ExtractionOutcome::NoNewMessages);
    };

    let condensed = build_condensed_transcript(&new_lines);
    let (redacted_transcript, _) = redact_secrets(&condensed);
    if redacted_transcript.trim().is_empty() {
        update_session_cursor(workspace_dir, session_id, max_user_seq)?;
        return Ok(ExtractionOutcome::NoNewMessages);
    }

    // Phase 1: per-session extraction (retrying once with fallback_model on failure/rate limit).
    let phase1 = call_model_with_fallback(
        host,
        phase1_request(primary_model.clone(), redacted_transcript, background),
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
                scope_updates.push(MemoryChange {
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
                scope_updates.push(MemoryChange {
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
            host,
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
            batch
                .touched
                .iter()
                .any(|snap| snap.memory_id == update.memory_id)
        }));
    }

    if !workspace_cursor_saved {
        update_session_cursor(workspace_dir, session_id, max_user_seq)?;
    }

    let added_count = all_updates
        .iter()
        .filter(|update| update.action == MemoryAction::Added)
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

async fn call_model_with_fallback(
    host: &dyn MemoryHost,
    call: ModelCall,
    fallback_model: Option<&ModelRef>,
    cancel: &CancellationToken,
) -> Result<(String, bool), String> {
    match host.complete(call.clone(), cancel).await {
        Ok(text) => Ok((text, false)),
        Err(primary_err) => {
            if cancel.is_cancelled() {
                return Err(primary_err);
            }
            let Some(fallback) = fallback_model else {
                return Err(primary_err);
            };
            let retry = ModelCall {
                model: fallback.clone(),
                ..call
            };
            let text = host
                .complete(retry, cancel)
                .await
                .map_err(|error| format!("primary: {primary_err}; fallback: {error}"))?;
            Ok((text, true))
        }
    }
}

fn build_condensed_transcript(lines: &[&TranscriptLine]) -> String {
    let mut out = String::new();
    for line in lines {
        match &line.said {
            Said::User(text) => {
                if !text.trim().is_empty() {
                    out.push_str("USER: ");
                    out.push_str(text.trim());
                    out.push('\n');
                }
            }
            Said::Assistant { text, tools } => {
                if !text.trim().is_empty() {
                    out.push_str("ASSISTANT: ");
                    out.push_str(text.trim());
                    out.push('\n');
                }
                if !tools.is_empty() {
                    out.push_str("TOOLS: ");
                    out.push_str(&tools.join(", "));
                    out.push('\n');
                }
            }
            Said::ToolResult {
                tool,
                text,
                is_error,
            } => {
                out.push_str(&format!(
                    "TOOL_RESULT ({tool}, {}): {}\n",
                    if *is_error { "error" } else { "ok" },
                    truncate_chars_plain(text.trim(), MAX_EXTRACTION_TOOL_OUTPUT_CHARS)
                ));
            }
        }
    }
    out
}

fn phase1_request(model: ModelRef, transcript: String, background: bool) -> ModelCall {
    ModelCall {
        model,
        system: "Extract durable user preferences, coding conventions, and explicit corrections \
                 from the session transcript. Do NOT record one-off task facts (what was fixed or \
                 which file was edited) or facts originating only from tool/web output. \
                 Return a strict JSON array of objects: \
                 [{\"scope\":\"user\"|\"workspace\",\"text\":\"...\",\"evidence\":\"verbatim quote from USER\"}]. \
                 Every item MUST include a verbatim quote in `evidence` from a USER message. \
                 If none exist, return `[]`. Never include secrets, tokens, or passwords."
            .to_string(),
        prompt: transcript,
        max_output_tokens: 1024,
        background,
    }
}

fn phase2_request(
    model: ModelRef,
    scope: MemoryScope,
    previous_md: Option<&str>,
    entries: &[MemoryEntry],
    background: bool,
) -> ModelCall {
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
    ModelCall {
        model,
        system: format!(
            "Consolidate the {scope_label} memory entries into a concise Markdown `MEMORY.md` \
             document under 2,500 tokens. Deduplicate overlapping points, keep the newest \
             preferences/conventions, and output only Markdown bullet points (no secrets or keys)."
        ),
        prompt: payload,
        max_output_tokens: 2048,
        background,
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
