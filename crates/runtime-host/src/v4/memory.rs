//! `memory.*`: profile and workspace memory entries, undo and upkeep reports.

use std::sync::Arc;

use windagent_agent::list_memories;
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
use windagent_protocol::v3;
use windagent_rpc::Router;

use super::{Bridge, Result, convert, error, session};
use crate::memory_service::resolve_scope_dir;
use crate::memory_upkeep::list_reports_page;
use crate::state::HostState;

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<MemoryList, _, _>(|b, p| async move { list(&b, p).await });
    router.handle::<MemoryUpdate, _, _>(|b, p| async move { update(&b, p).await });
    router.handle::<MemoryDelete, _, _>(|b, p| async move { delete(&b, p).await });
    router.handle::<MemoryUndo, _, _>(|b, p| async move { undo(&b, p).await });
    router.handle::<MemoryUpkeepRun, _, _>(|b, p| async move { upkeep_run(b, p) });
    router.handle::<MemoryUpkeepList, _, _>(|b, p| async move { upkeep_list(&b, p).await });
}

/// Revision of an entry as the page shows it. `is_new` is left out: marking
/// entries seen must not make a save look stale.
fn entry_revision(entry: &v3::MemoryEntry) -> SafeU64 {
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

fn entry_view(entry: v3::MemoryEntry) -> MemoryEntry {
    let revision = entry_revision(&entry);
    let v3::MemoryEntry {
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

/// The stored entry under `id` in one scope, read without marking anything seen.
fn current_entry(
    state: &HostState,
    scope: v3::MemoryScope,
    workspace_id: Option<&v3::WorkspaceId>,
    id: &str,
) -> Result<Option<v3::MemoryEntry>> {
    let user_dir = state.profile_root.memory_dir();
    let ws_dir = match scope {
        v3::MemoryScope::User => None,
        v3::MemoryScope::Workspace => {
            Some(resolve_scope_dir(state, scope, workspace_id).map_err(error::from_code)?)
        }
    };
    let entries = list_memories(&user_dir, ws_dir.as_deref(), false).map_err(error::internal)?;
    Ok(entries
        .into_iter()
        .find(|entry| entry.id == id && entry.scope == scope))
}

fn scope_params(
    scope: MemoryScope,
    workspace_id: Option<WorkspaceId>,
) -> Result<(v3::MemoryScope, Option<v3::WorkspaceId>)> {
    let scope_v3 = convert::v3_memory_scope(scope);
    let workspace_v3 = workspace_id.map(|id| v3::WorkspaceId::from(id.0));
    if scope_v3 == v3::MemoryScope::Workspace && workspace_v3.is_none() {
        return Err(error::invalid(
            "workspace_id",
            "Cần workspace_id cho ghi nhớ của workspace.",
        ));
    }
    Ok((scope_v3, workspace_v3))
}

async fn list(bridge: &Bridge, params: MemoryListParams) -> Result<MemoryListResult> {
    let request = v3::MemoryListParams {
        workspace_id: v3::WorkspaceId::from(params.workspace_id.0),
        mark_seen: params.mark_seen,
    };
    let result: v3::MemoryListResult = bridge.v3("memory/list", &request).await?;
    Ok(MemoryListResult {
        items: result.entries.into_iter().map(entry_view).collect(),
    })
}

async fn update(bridge: &Bridge, params: MemoryUpdateParams) -> Result<MemoryEntry> {
    let (scope_v3, workspace_v3) = scope_params(params.scope, params.workspace_id)?;
    let request = v3::MemoryUpdateParams {
        scope: scope_v3,
        workspace_id: workspace_v3.clone(),
        memory_id: params.memory_id.as_ref().map(|id| id.0.clone()),
        text: params.text,
    };
    if let Some(id) = params.memory_id.as_ref().map(|id| id.0.as_str()) {
        let Some(expected) = params.expected_revision else {
            return Err(error::invalid(
                "expected_revision",
                "Cần expected_revision khi sửa mục ghi nhớ.",
            ));
        };
        let current = current_entry(&bridge.state, scope_v3, workspace_v3.as_ref(), id)?
            .ok_or_else(not_found_entry)?;
        let revision = entry_revision(&current);
        if expected != revision {
            return Err(conflict(
                "Mục ghi nhớ đã thay đổi ở nơi khác. Đọc lại rồi thử tiếp.",
                revision,
            ));
        }
    }
    let result: v3::MemoryUpdateResult = bridge.v3("memory/update", &request).await?;
    Ok(entry_view(result.entry))
}

async fn delete(bridge: &Bridge, params: MemoryDeleteParams) -> Result<Empty> {
    let (scope_v3, workspace_v3) = scope_params(params.scope, params.workspace_id)?;
    if let Some(expected) = params.expected_revision {
        let current = current_entry(
            &bridge.state,
            scope_v3,
            workspace_v3.as_ref(),
            params.memory_id.as_str(),
        )?
        .ok_or_else(not_found_entry)?;
        let revision = entry_revision(&current);
        if expected != revision {
            return Err(conflict(
                "Mục ghi nhớ đã thay đổi ở nơi khác. Đọc lại rồi thử tiếp.",
                revision,
            ));
        }
    }
    let request = v3::MemoryDeleteParams {
        scope: scope_v3,
        workspace_id: workspace_v3,
        memory_id: params.memory_id.0,
    };
    let _: v3::MemoryDeleteResult = bridge.v3("memory/delete", &request).await?;
    Ok(Empty {})
}

async fn undo(bridge: &Bridge, params: MemoryUndoParams) -> Result<MemoryUndoResult> {
    let (scope_v3, workspace_v3) = scope_params(params.scope, params.workspace_id)?;
    let request = v3::MemoryUndoParams {
        scope: scope_v3,
        workspace_id: workspace_v3,
        batch_id: params.batch_id.0,
    };
    let result: v3::MemoryUndoResult = bridge.v3("memory/undo", &request).await?;
    Ok(MemoryUndoResult {
        undone: result.undone,
        conflicts: result.conflicts.into_iter().map(MemoryId::from).collect(),
    })
}

fn report_view(report: v3::MemoryUpkeepReport) -> MemoryUpkeepReport {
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
    let (scope_v3, workspace_v3) = scope_params(params.scope, params.workspace_id)?;
    let title = match scope_v3 {
        v3::MemoryScope::User => "Chạy dọn bộ nhớ hồ sơ",
        v3::MemoryScope::Workspace => "Chạy dọn bộ nhớ workspace",
    };
    let host = Arc::clone(&bridge);
    Ok(bridge
        .jobs
        .start::<MemoryUpkeepRun, _, _>(title, move |_| async move {
            let request = v3::MemoryUpkeepRunParams {
                scope: scope_v3,
                workspace_id: workspace_v3,
            };
            let result: v3::MemoryUpkeepRunResult = host.v3("memory/upkeep/run", &request).await?;
            Ok(report_view(result.report))
        }))
}

async fn upkeep_list(
    bridge: &Bridge,
    params: MemoryUpkeepListParams,
) -> Result<MemoryUpkeepListResult> {
    let scope_v3 = params.scope.map(convert::v3_memory_scope);
    let workspace_v3 = params.workspace_id.map(|id| v3::WorkspaceId::from(id.0));
    let page = list_reports_page(
        &bridge.state,
        scope_v3,
        workspace_v3.as_ref(),
        params.cursor.as_ref().map(|cursor| cursor.0.as_str()),
        session::page_size(params.limit) as u64,
    )
    .map_err(|code| match code {
        v3::ErrorCode::InvalidParams => session::bad_cursor(),
        code => error::from_code(code),
    })?;
    Ok(MemoryUpkeepListResult {
        items: page.items.into_iter().map(report_view).collect(),
        next_cursor: page.next_cursor.map(Cursor::from),
    })
}
