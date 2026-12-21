//! Persisted trigger/CI-fix result attention items (follow-up of PH20).
//!
//! A Run created by a trigger is marked in `orch_trigger_runs` and never wakes
//! a coordinator LLM turn. When such a Run's dispatch reaches a terminal state
//! (completed/failed/circuit-broken/stopped/abandoned), the completion
//! transaction upserts exactly one attention item keyed by `run_id` so the
//! result survives restarts and can be surfaced in the "Cần bạn" inbox.
//! Attention items only report the result and ChangeSet/worktree identifiers;
//! they never merge or revert changes.

use rusqlite::{Connection, OptionalExtension, params};
use windagent_protocol::v3::{
    ChangeSetId, ErrorCode, OrchAttentionItem, OrchAttentionKind, OrchDispatch, OrchDispatchState,
    OrchOutcome, OrchRunId, SafeU64, TriggerId, TriggerKind, WorkspaceId,
};
use windagent_store::eventlog::now_ms;

use crate::orchestration::store::to_i64;
use crate::scheduler::store::{StoreError, StoreResult};
use crate::state::HostState;

pub(crate) const MAX_ATTENTION_ITEMS: usize = 50;

fn now_safe() -> SafeU64 {
    SafeU64::new(u64::try_from(now_ms().max(0)).unwrap_or(0))
}

fn parse_digits_after(text: &str, needles: &[&str]) -> Option<SafeU64> {
    for needle in needles {
        let Some(position) = text.find(needle) else {
            continue;
        };
        let digits: String = text[position + needle.len()..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        if let Ok(value) = digits.parse::<u64>() {
            return Some(SafeU64::new(value));
        }
    }
    None
}

fn parse_pr_number(event_id: &str, event_type: &str, detail: Option<&str>) -> Option<SafeU64> {
    let parts: Vec<&str> = event_id.split(':').collect();
    if event_type == "pr_opened"
        && let Some(number) = parts.get(2).and_then(|value| value.parse::<u64>().ok())
    {
        return Some(SafeU64::new(number));
    }
    if event_type == "mention" {
        if parts.get(2).copied() == Some("pr")
            && let Some(number) = parts.get(3).and_then(|value| value.parse::<u64>().ok())
        {
            return Some(SafeU64::new(number));
        }
        if let Some(detail) = detail {
            return parse_digits_after(detail, &["/pull/", "/issues/"]);
        }
    }
    None
}

fn parse_check_id(event_id: &str, event_type: &str) -> Option<String> {
    if event_type != "check_failed" {
        return None;
    }
    let parts: Vec<&str> = event_id.split(':').collect();
    let raw = if parts.get(2).copied() == Some("check_run") {
        parts.get(3).copied()
    } else {
        parts.get(2).copied()
    }?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(64).collect())
}

fn parse_repo(event_id: &str) -> String {
    event_id
        .split(':')
        .nth(1)
        .map(str::trim)
        .unwrap_or_default()
        .to_string()
}

fn outcome_text(outcome: OrchOutcome) -> &'static str {
    match outcome {
        OrchOutcome::Succeeded => "succeeded",
        OrchOutcome::Failed => "failed",
    }
}

fn parse_outcome(raw: &str) -> OrchOutcome {
    if raw == "succeeded" {
        OrchOutcome::Succeeded
    } else {
        OrchOutcome::Failed
    }
}

fn kind_text(kind: TriggerKind) -> &'static str {
    match kind {
        TriggerKind::GithubPoll => "github_poll",
        TriggerKind::Webhook => "webhook",
    }
}

fn parse_trigger_kind(raw: Option<&str>) -> TriggerKind {
    if raw == Some("webhook") {
        TriggerKind::Webhook
    } else {
        TriggerKind::GithubPoll
    }
}

struct MarkerRow {
    trigger_id: String,
    event_id: String,
    trigger_name: Option<String>,
    trigger_kind: Option<String>,
    workspace_id: Option<String>,
    event_type: Option<String>,
    detail: Option<String>,
}

/// Upserts one attention item for a terminal dispatch of a trigger-origin Run.
/// Non-trigger Runs (no `orch_trigger_runs` marker) are a no-op. Called inside
/// the same transaction that commits the terminal dispatch, so a crash cannot
/// leave a finished trigger Run without its persisted result item.
pub(crate) fn record_terminal_dispatch_tx(
    conn: &Connection,
    dispatch: &OrchDispatch,
    now_ms: SafeU64,
) -> StoreResult<()> {
    if !matches!(
        dispatch.state,
        OrchDispatchState::Completed | OrchDispatchState::Failed | OrchDispatchState::CircuitBroken
    ) {
        return Ok(());
    }
    let marker = conn
        .query_row(
            "SELECT r.trigger_id AS trigger_id, r.event_id AS event_id, \
                    t.name AS trigger_name, t.kind AS trigger_kind, \
                    t.workspace_id AS workspace_id, e.event_type AS event_type, \
                    e.detail AS detail \
             FROM orch_trigger_runs r \
             LEFT JOIN orch_triggers t ON t.id = r.trigger_id \
             LEFT JOIN orch_trigger_events e ON e.trigger_id = r.trigger_id AND e.event_id = r.event_id \
             WHERE r.run_id = ?1",
            params![dispatch.run_id.as_str()],
            |row| {
                Ok(MarkerRow {
                    trigger_id: row.get("trigger_id")?,
                    event_id: row.get("event_id")?,
                    trigger_name: row.get("trigger_name")?,
                    trigger_kind: row.get("trigger_kind")?,
                    workspace_id: row.get("workspace_id")?,
                    event_type: row.get("event_type")?,
                    detail: row.get("detail")?,
                })
            },
        )
        .optional()?;
    let Some(marker) = marker else {
        return Ok(());
    };

    let trigger_id = TriggerId::from(marker.trigger_id);
    let event_id = marker.event_id;
    let trigger_name = marker.trigger_name;
    let trigger_kind = parse_trigger_kind(marker.trigger_kind.as_deref());
    let workspace_id = marker.workspace_id;
    let event_type = marker.event_type;
    let detail = marker.detail;
    let event_type = event_type
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| event_id.split(':').next().unwrap_or("event").to_string());
    let detail = detail.filter(|value| !value.trim().is_empty());
    let repo = parse_repo(&event_id);
    let pr_number = parse_pr_number(&event_id, &event_type, detail.as_deref());
    let check_id = parse_check_id(&event_id, &event_type);
    let event_title = detail.clone().unwrap_or_else(|| event_type.clone());
    let outcome = dispatch.outcome.unwrap_or(match dispatch.state {
        OrchDispatchState::Completed => OrchOutcome::Succeeded,
        _ => OrchOutcome::Failed,
    });
    let summary = dispatch
        .summary
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
        .or_else(|| {
            dispatch
                .worker
                .last_error
                .as_deref()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_else(|| match outcome {
            OrchOutcome::Succeeded => "Hoàn tất.".to_string(),
            OrchOutcome::Failed => "Thất bại.".to_string(),
        });
    let id = format!("attn_{}", dispatch.run_id.as_str());
    let now = to_i64(now_ms);
    let trigger_name = trigger_name
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| trigger_id.as_str().to_string());
    let workspace_id = workspace_id.unwrap_or_default();
    let changeset_id = dispatch.changeset_id.as_ref().map(ChangeSetId::as_str);
    let worktree_id = dispatch.worker.worktree_id.as_deref();
    let pr_number = pr_number.and_then(|value| i64::try_from(value.get()).ok());
    conn.execute(
        "INSERT INTO orch_attention_items \
         (id, run_id, kind, workspace_id, trigger_id, trigger_name, trigger_kind, \
          event_id, event_type, repo, pr_number, check_id, event_title, outcome, summary, \
          changeset_id, worktree_id, created_ms, updated_ms, dismissed_ms) \
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?18,NULL) \
         ON CONFLICT(run_id) DO UPDATE SET \
          workspace_id=excluded.workspace_id, trigger_id=excluded.trigger_id, \
          trigger_name=excluded.trigger_name, trigger_kind=excluded.trigger_kind, \
          event_id=excluded.event_id, event_type=excluded.event_type, repo=excluded.repo, \
          pr_number=excluded.pr_number, check_id=excluded.check_id, \
          event_title=excluded.event_title, outcome=excluded.outcome, summary=excluded.summary, \
          changeset_id=excluded.changeset_id, worktree_id=excluded.worktree_id, \
          updated_ms=excluded.updated_ms",
        params![
            id,
            dispatch.run_id.as_str(),
            "trigger_result",
            workspace_id,
            trigger_id.as_str(),
            trigger_name,
            kind_text(trigger_kind),
            event_id,
            event_type,
            repo,
            pr_number,
            check_id,
            event_title,
            outcome_text(outcome),
            summary,
            changeset_id,
            worktree_id,
            now,
        ],
    )?;
    Ok(())
}

const ITEM_COLUMNS: &str = "id, kind, run_id, workspace_id, trigger_id, trigger_name, \
    trigger_kind, event_id, event_type, repo, pr_number, check_id, event_title, outcome, \
    summary, changeset_id, worktree_id, created_ms, updated_ms, dismissed_ms";

fn item_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<OrchAttentionItem> {
    let outcome: String = row.get("outcome")?;
    let trigger_kind: String = row.get("trigger_kind")?;
    let created_ms: i64 = row.get("created_ms")?;
    let updated_ms: i64 = row.get("updated_ms")?;
    let dismissed_ms: Option<i64> = row.get("dismissed_ms")?;
    let pr_number: Option<i64> = row.get("pr_number")?;
    let safe = |value: i64| SafeU64::new(u64::try_from(value.max(0)).unwrap_or(0));
    Ok(OrchAttentionItem {
        id: row.get("id")?,
        kind: OrchAttentionKind::TriggerResult,
        run_id: OrchRunId::from(row.get::<_, String>("run_id")?),
        workspace_id: WorkspaceId::from(row.get::<_, String>("workspace_id")?),
        trigger_id: TriggerId::from(row.get::<_, String>("trigger_id")?),
        trigger_name: row.get("trigger_name")?,
        trigger_kind: parse_trigger_kind(Some(trigger_kind.as_str())),
        event_id: row.get("event_id")?,
        event_type: row.get("event_type")?,
        repo: row.get("repo")?,
        pr_number: pr_number
            .and_then(|value| u64::try_from(value).ok())
            .map(SafeU64::new),
        check_id: row.get("check_id")?,
        event_title: row.get("event_title")?,
        outcome: parse_outcome(&outcome),
        summary: row.get("summary")?,
        changeset_id: row
            .get::<_, Option<String>>("changeset_id")?
            .map(ChangeSetId::new),
        worktree_id: row.get("worktree_id")?,
        created_ms: safe(created_ms),
        updated_ms: safe(updated_ms),
        dismissed_ms: dismissed_ms.map(safe),
    })
}

/// `orch/attention.list`: newest first; dismissed rows remain listed with
/// `dismissed_ms` (the desktop filters them) and keep the one-item-per-Run
/// dedup row.
pub(crate) fn list(state: &HostState, limit: usize) -> Result<Vec<OrchAttentionItem>, ErrorCode> {
    let limit = limit.clamp(1, MAX_ATTENTION_ITEMS) as i64;
    state
        .scheduler
        .store()
        .with_conn(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {ITEM_COLUMNS} FROM orch_attention_items \
                 ORDER BY created_ms DESC, id DESC LIMIT ?1"
            ))?;
            let rows = stmt.query_map([limit], item_from_row)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
        })
        .map_err(|_| ErrorCode::Internal)
}

/// `orch/attention.dismiss`: marks one item dismissed (idempotent). Returns the
/// first dismissal timestamp; an unknown id is `NotFound`.
pub(crate) fn dismiss(state: &HostState, item_id: &str) -> Result<SafeU64, ErrorCode> {
    if item_id.trim().is_empty() {
        return Err(ErrorCode::InvalidParams);
    }
    let now = now_safe();
    let result: Result<Option<i64>, StoreError> = state.scheduler.store().with_conn(|conn| {
        let existing: Option<Option<i64>> = conn
            .query_row(
                "SELECT dismissed_ms FROM orch_attention_items WHERE id=?1",
                [item_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(existing) = existing else {
            return Ok(None);
        };
        if let Some(ms) = existing {
            return Ok(Some(ms));
        }
        conn.execute(
            "UPDATE orch_attention_items SET dismissed_ms=?2 \
                 WHERE id=?1 AND dismissed_ms IS NULL",
            params![item_id, to_i64(now)],
        )?;
        Ok(Some(to_i64(now)))
    });
    let Some(dismissed) = result.map_err(|_| ErrorCode::Internal)? else {
        return Err(ErrorCode::NotFound);
    };
    Ok(SafeU64::new(u64::try_from(dismissed.max(0)).unwrap_or(0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_metadata_extracts_repo_pr_and_check_ids() {
        assert_eq!(parse_repo("check_failed:owner/repo:12345"), "owner/repo");
        assert_eq!(
            parse_pr_number("pr_opened:owner/repo:7:abc123", "pr_opened", None),
            Some(SafeU64::new(7))
        );
        assert_eq!(
            parse_pr_number(
                "mention:owner/repo:comment:99:2026-01-01",
                "mention",
                Some("Mention by alice on https://github.com/owner/repo/pull/12#issuecomment-99")
            ),
            Some(SafeU64::new(12))
        );
        assert_eq!(
            parse_pr_number("mention:owner/repo:pr:15:2026-01-02", "mention", None),
            Some(SafeU64::new(15))
        );
        assert_eq!(
            parse_pr_number("mention:owner/repo:issue:15:2026-01-02", "mention", None),
            None
        );
        assert_eq!(
            parse_check_id("check_failed:owner/repo:12345", "check_failed"),
            Some("12345".to_string())
        );
        assert_eq!(
            parse_check_id(
                "check_failed:owner/repo:check_run:check_9:failure",
                "check_failed"
            ),
            Some("check_9".to_string())
        );
        assert_eq!(
            parse_check_id("pr_opened:owner/repo:7:sha", "pr_opened"),
            None
        );
    }
}
