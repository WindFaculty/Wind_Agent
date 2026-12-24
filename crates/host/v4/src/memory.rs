//! `memory.*`: profile and workspace memory entries, undo and upkeep reports.

use std::sync::Arc;

use windagent_api_v4::error::{ApiError, ErrorCode, ErrorDetails};
use windagent_api_v4::ns::memory::{
    MemoryDelete, MemoryDeleteParams, MemoryDiffItem, MemoryEntry, MemoryList, MemoryListParams,
    MemoryListResult, MemoryScope, MemoryUndo, MemoryUndoParams, MemoryUndoResult, MemoryUpdate,
    MemoryUpdateParams, MemoryUpkeepList, MemoryUpkeepListParams, MemoryUpkeepListResult,
    MemoryUpkeepReport, MemoryUpkeepRun, MemoryUpkeepRunParams,
};
use windagent_api_v4::value::{
    Cursor, Empty, JobAccepted, MemoryBatchId, MemoryId, MemoryUpkeepId, SafeU64, WorkspaceId,
};
use windagent_rpc::Router;

use super::{Bridge, Result, convert, error, session};

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<MemoryList, _, _>(|b, p| async move { list(&b, p) });
    router.handle::<MemoryUpdate, _, _>(|b, p| async move { update(&b, p).await });
    router.handle::<MemoryDelete, _, _>(|b, p| async move { delete(&b, p).await });
    router.handle::<MemoryUndo, _, _>(|b, p| async move { undo(&b, p).await });
    router.handle::<MemoryUpkeepRun, _, _>(|b, p| async move { upkeep_run(b, p) });
    router.handle::<MemoryUpkeepList, _, _>(|b, p| async move { upkeep_list(&b, p).await });
}

/// Revision of an entry as the page shows it. `is_new` is left out: marking
/// entries seen must not make a save look stale.
fn entry_revision(entry: &windagent_memory_api::MemoryEntry) -> SafeU64 {
    convert::revision(&serde_json::json!({
        "memory_id": entry.id,
        "scope": serde_json::to_value(entry.scope).unwrap_or_default(),
        "text": entry.text,
        "evidence": entry.evidence,
        "source": serde_json::to_value(entry.source).unwrap_or_default(),
        "created_ms": entry.created_ms.get(),
        "updated_ms": entry.updated_ms.get(),
    }))
}

fn entry_view(entry: windagent_memory_api::MemoryEntry) -> MemoryEntry {
    let revision = entry_revision(&entry);
    let windagent_memory_api::MemoryEntry {
        id,
        scope,
        text,
        evidence,
        source,
        is_new,
        created_ms,
        updated_ms,
    } = entry;
    MemoryEntry {
        memory_id: MemoryId::from(id),
        scope: convert::memory_scope(scope),
        text,
        evidence,
        source: convert::memory_source(source),
        is_new,
        created_ms: convert::num(created_ms),
        updated_ms: convert::num(updated_ms),
        revision,
    }
}

fn conflict(message: &str, current_revision: SafeU64) -> ApiError {
    ApiError::new(ErrorCode::Conflict, message).with_details(ErrorDetails {
        current_revision: Some(current_revision),
        ..ErrorDetails::default()
    })
}

fn not_found_entry() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "Không tìm thấy mục ghi nhớ này.")
}

/// The entry as stored now, when it still has the revision the caller saw.
fn unchanged_since(
    bridge: &Bridge,
    scope: windagent_memory_api::MemoryScope,
    workspace: Option<&windagent_types::WorkspaceId>,
    id: &str,
    expected: SafeU64,
) -> Result<()> {
    let entry = bridge.state.memory.get(scope, workspace, id);
    let entry = entry
        .map_err(error::from_code)?
        .ok_or_else(not_found_entry)?;
    let revision = entry_revision(&entry);
    if expected != revision {
        return Err(conflict(
            "Mục ghi nhớ đã thay đổi ở nơi khác. Đọc lại rồi thử tiếp.",
            revision,
        ));
    }
    Ok(())
}

fn scope_params(
    scope: MemoryScope,
    workspace_id: Option<WorkspaceId>,
) -> Result<(
    windagent_memory_api::MemoryScope,
    Option<windagent_types::WorkspaceId>,
)> {
    let scope_domain = convert::domain_memory_scope(scope);
    let workspace_domain = workspace_id.map(|id| windagent_types::WorkspaceId::from(id.0));
    if scope_domain == windagent_memory_api::MemoryScope::Workspace && workspace_domain.is_none() {
        return Err(error::invalid(
            "workspace_id",
            "Cần workspace_id cho ghi nhớ của workspace.",
        ));
    }
    Ok((scope_domain, workspace_domain))
}

fn list(bridge: &Bridge, params: MemoryListParams) -> Result<MemoryListResult> {
    let workspace = windagent_types::WorkspaceId::from(params.workspace_id.0);
    let mark_seen = params.mark_seen.unwrap_or(false);
    let entries = bridge.state.memory.list(&workspace, mark_seen);
    let entries = entries.map_err(error::from_code)?;
    Ok(MemoryListResult {
        items: entries.into_iter().map(entry_view).collect(),
    })
}

async fn update(bridge: &Bridge, params: MemoryUpdateParams) -> Result<MemoryEntry> {
    let (scope, workspace) = scope_params(params.scope, params.workspace_id)?;
    let workspace = workspace.as_ref();
    let id = params.memory_id.as_ref().map(|id| id.0.as_str());
    if let Some(id) = id {
        let Some(expected) = params.expected_revision else {
            return Err(error::invalid(
                "expected_revision",
                "Cần expected_revision khi sửa mục ghi nhớ.",
            ));
        };
        unchanged_since(bridge, scope, workspace, id, expected)?;
    }
    let memory = &bridge.state.memory;
    let saved = memory.save(scope, workspace, id, &params.text).await;
    Ok(entry_view(saved.map_err(error::from_code)?))
}

async fn delete(bridge: &Bridge, params: MemoryDeleteParams) -> Result<Empty> {
    let (scope, workspace) = scope_params(params.scope, params.workspace_id)?;
    let workspace = workspace.as_ref();
    let id = params.memory_id.as_str();
    if let Some(expected) = params.expected_revision {
        unchanged_since(bridge, scope, workspace, id, expected)?;
    }
    let deleted = bridge.state.memory.delete(scope, workspace, id).await;
    deleted.map_err(error::from_code)?;
    Ok(Empty {})
}

async fn undo(bridge: &Bridge, params: MemoryUndoParams) -> Result<MemoryUndoResult> {
    let (scope, workspace) = scope_params(params.scope, params.workspace_id)?;
    let memory = &bridge.state.memory;
    let outcome = memory
        .undo(scope, workspace.as_ref(), &params.batch_id.0)
        .await
        .map_err(error::from_code)?;
    Ok(MemoryUndoResult {
        undone: outcome.undone,
        conflicts: outcome.conflicts.into_iter().map(MemoryId::from).collect(),
    })
}

fn report_view(report: windagent_memory_api::MemoryUpkeepReport) -> MemoryUpkeepReport {
    MemoryUpkeepReport {
        upkeep_id: MemoryUpkeepId::from(report.id),
        created_ms: convert::num(report.created_ms),
        scope: convert::memory_scope(report.scope),
        workspace_id: report.workspace_id.map(|id| WorkspaceId::from(id.as_str())),
        model_ref: report.model_ref.map(convert::model_ref),
        status: convert::upkeep_status(report.status),
        summary: report.summary,
        batch_id: report.batch_id.map(MemoryBatchId::from),
        diff: report
            .diff
            .into_iter()
            .map(|item| MemoryDiffItem {
                memory_id: MemoryId::from(item.memory_id),
                kind: convert::upkeep_diff_kind(item.kind),
                before: item.before,
                after: item.after,
                reason: item.reason,
            })
            .collect(),
        skipped: report.skipped,
        undone: report.undone,
    }
}

fn upkeep_run(bridge: Arc<Bridge>, params: MemoryUpkeepRunParams) -> Result<JobAccepted> {
    let (scope_domain, workspace_domain) = scope_params(params.scope, params.workspace_id)?;
    if !bridge.state.memory.upkeep_enabled() {
        return Err(error::invalid_state(
            "Dọn bộ nhớ đang tắt. Hãy bật trong Cài đặt rồi chạy lại.",
        ));
    }
    let title = match scope_domain {
        windagent_memory_api::MemoryScope::User => "Chạy dọn bộ nhớ hồ sơ",
        windagent_memory_api::MemoryScope::Workspace => "Chạy dọn bộ nhớ workspace",
    };
    let host = Arc::clone(&bridge);
    Ok(bridge
        .jobs
        .start::<MemoryUpkeepRun, _, _>(title, move |_| async move {
            let memory = &host.state.memory;
            let report = memory
                .run_upkeep(scope_domain, workspace_domain.as_ref())
                .await;
            Ok(report_view(report.map_err(error::from_code)?))
        }))
}

async fn upkeep_list(
    bridge: &Bridge,
    params: MemoryUpkeepListParams,
) -> Result<MemoryUpkeepListResult> {
    let scope_domain = params.scope.map(convert::domain_memory_scope);
    let workspace_domain = params
        .workspace_id
        .map(|id| windagent_types::WorkspaceId::from(id.0));
    let page = bridge
        .state
        .memory
        .upkeep_reports(
            scope_domain,
            workspace_domain.as_ref(),
            params.cursor.as_ref().map(|cursor| cursor.0.as_str()),
            session::page_size(params.limit) as u64,
        )
        .map_err(|code| match code {
            windagent_types::ErrorCode::InvalidParams => session::bad_cursor(),
            code => error::from_code(code),
        })?;
    Ok(MemoryUpkeepListResult {
        items: page.items.into_iter().map(report_view).collect(),
        next_cursor: page.next_cursor.map(Cursor::from),
    })
}
