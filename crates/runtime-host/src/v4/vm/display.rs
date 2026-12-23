//! Màn hình trực tiếp và đồng bộ tệp giữa máy ảo với workspace.

use serde_json::json;
use windagent_api_v4::ns::vm as q;
use windagent_api_v4::value::{BlobId, Cursor, Empty};
use windagent_protocol::v3 as p;
use windagent_rpc::Router;

use super::super::{Bridge, Result, error};
use super::{convert, core, not_session};

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<q::VmDisplayOpen, _, _>(|bridge, params| async move {
        display_open(&bridge, params).await
    });
    router.handle::<q::VmDisplayClose, _, _>(|bridge, params| async move {
        session_machine(&bridge, &params.vm_id.0)?;
        bridge
            .v3::<_, p::VmDisplayCloseResult>(
                "vm/display_close",
                &json!({ "session_id": params.vm_id.0 }),
            )
            .await?;
        let status = display_status_of(&bridge, &params.vm_id.0).await?;
        bridge.vm.publish_display(&bridge, &status);
        Ok(Empty {})
    });
    router.handle::<q::VmDisplayStatusGet, _, _>(|bridge, params| async move {
        display_status(&bridge, params).await
    });
    router.handle::<q::VmDisplayTicket, _, _>(|bridge, params| async move {
        session_machine(&bridge, &params.vm_id.0)?;
        let result: p::VmDisplayTicketResult = bridge
            .v3(
                "vm/display_ticket",
                &json!({ "session_id": params.vm_id.0 }),
            )
            .await?;
        Ok(convert::ticket(result.ws_url))
    });
    router.handle::<q::VmDisplayLeaseSet, _, _>(|bridge, params| async move {
        session_machine(&bridge, &params.vm_id.0)?;
        let holder = match params.holder {
            q::VmDisplayHolder::Agent => "agent",
            q::VmDisplayHolder::Human => "human",
        };
        bridge
            .v3::<_, p::VmDisplayLeaseResult>(
                "vm/display_lease",
                &json!({ "session_id": params.vm_id.0, "holder": holder }),
            )
            .await?;
        let status = display_status_of(&bridge, &params.vm_id.0).await?;
        bridge.vm.publish_display(&bridge, &status);
        Ok(status)
    });
    router.handle::<q::VmSyncChanges, _, _>(|bridge, params| async move {
        session_machine(&bridge, &params.vm_id.0)?;
        let result: p::VmChangesResult = bridge
            .v3("vm/changes", &json!({ "session_id": params.vm_id.0 }))
            .await?;
        Ok(q::VmSyncChangesResult {
            items: result.files.into_iter().map(convert::file_change).collect(),
            computed_ms: super::super::convert::num(result.computed_ms),
        })
    });
    router.handle::<q::VmSyncDiff, _, _>(|bridge, params| async move {
        sync_diff(&bridge, params).await
    });
    router.handle::<q::VmSyncLog, _, _>(
        |bridge, params| async move { sync_log(&bridge, params).await },
    );
    router.handle::<q::VmSyncResolve, _, _>(|bridge, params| async move {
        session_machine(&bridge, &params.vm_id.0)?;
        let keep = match params.keep {
            q::VmConflictSide::Host => "host",
            q::VmConflictSide::Guest => "guest",
        };
        bridge
            .v3::<_, p::VmResolveConflictResult>(
                "vm/resolve_conflict",
                &json!({
                    "session_id": params.vm_id.0,
                    "path": params.path,
                    "keep": keep,
                }),
            )
            .await?;
        bridge.settled().await;
        let status = core::status_of(&bridge, &params.vm_id.0).await?;
        bridge.vm.publish_status(&bridge, &status);
        Ok(status)
    });
}

fn session_machine(bridge: &Bridge, vm_id: &str) -> Result<()> {
    if vm_id == "host" || bridge.vm.machines.contains(vm_id) {
        return Err(not_session());
    }
    Ok(())
}

fn holder(value: p::VmDisplayLeaseHolder) -> q::VmDisplayHolder {
    match value {
        p::VmDisplayLeaseHolder::Agent => q::VmDisplayHolder::Agent,
        p::VmDisplayLeaseHolder::Human => q::VmDisplayHolder::Human,
    }
}

fn display_status_of_result(vm_id: &str, value: p::VmDisplayStatusResult) -> q::VmDisplayStatus {
    q::VmDisplayStatus {
        vm_id: vm_id.into(),
        guest_connected: value.guest_connected,
        viewer_connected: value.viewer_connected,
        holder: holder(value.holder),
    }
}

async fn display_status(bridge: &Bridge, params: q::VmIdParams) -> Result<q::VmDisplayStatus> {
    session_machine(bridge, &params.vm_id.0)?;
    let status = display_status_of(bridge, &params.vm_id.0).await?;
    bridge.vm.publish_display(bridge, &status);
    Ok(status)
}

async fn display_status_of(bridge: &Bridge, vm_id: &str) -> Result<q::VmDisplayStatus> {
    let result: p::VmDisplayStatusResult = bridge
        .v3("vm/display_status", &json!({ "session_id": vm_id }))
        .await?;
    Ok(display_status_of_result(vm_id, result))
}

async fn display_open(
    bridge: &Bridge,
    params: q::VmDisplayOpenParams,
) -> Result<q::VmDisplayOpenResult> {
    session_machine(bridge, &params.vm_id.0)?;
    let result: p::VmDisplayOpenResult = bridge
        .v3(
            "vm/display_open",
            &json!({
                "session_id": params.vm_id.0,
                "width": params.width,
                "height": params.height,
            }),
        )
        .await?;
    let status = display_status_of(bridge, &params.vm_id.0)
        .await
        .unwrap_or(q::VmDisplayStatus {
            vm_id: params.vm_id.clone(),
            guest_connected: result.state == p::VmDisplayState::Connected,
            viewer_connected: false,
            holder: holder(result.holder),
        });
    bridge.vm.publish_display(bridge, &status);
    Ok(q::VmDisplayOpenResult {
        status,
        stream: convert::ticket(result.ws_url),
    })
}

async fn store_text(bridge: &Bridge, text: Option<String>) -> Result<Option<BlobId>> {
    let Some(text) = text else {
        return Ok(None);
    };
    let objects = bridge.state.objects.clone();
    let hash = tokio::task::spawn_blocking(move || objects.put_bytes(text.as_bytes()))
        .await
        .map_err(error::internal)?
        .map_err(error::internal)?;
    Ok(Some(BlobId::from(hash.as_str().to_owned())))
}

async fn sync_diff(bridge: &Bridge, params: q::VmSyncDiffParams) -> Result<q::VmSyncDiffResult> {
    session_machine(bridge, &params.vm_id.0)?;
    let result: p::VmDiffResult = bridge
        .v3(
            "vm/diff",
            &json!({ "session_id": params.vm_id.0, "path": params.path }),
        )
        .await?;
    let host = store_text(bridge, result.host_text).await?;
    let guest = store_text(bridge, result.guest_text).await?;
    Ok(q::VmSyncDiffResult {
        path: result.path,
        host,
        guest,
        binary: result.binary,
        too_large: result.too_large,
    })
}

fn parse_sync_cursor(cursor: &str) -> Result<(u64, usize)> {
    let (at, index) = cursor
        .split_once('|')
        .ok_or_else(super::super::session::bad_cursor)?;
    let at = at
        .parse::<u64>()
        .map_err(|_| super::super::session::bad_cursor())?;
    let index = index
        .parse::<usize>()
        .map_err(|_| super::super::session::bad_cursor())?;
    Ok((at, index))
}

async fn sync_log(bridge: &Bridge, params: q::VmSyncLogParams) -> Result<q::VmSyncLogResult> {
    session_machine(bridge, &params.vm_id.0)?;
    let watermark = bridge
        .hub
        .watermark::<q::VmTopic>(Some(params.vm_id.as_str()));
    let cursor = params
        .cursor
        .as_ref()
        .map(|cursor| parse_sync_cursor(cursor.as_str()))
        .transpose()?;
    let limit = params
        .limit
        .map_or(100usize, |value| value as usize)
        .clamp(1, 500);
    let result: p::VmSyncLogResult = bridge
        .v3(
            "vm/sync_log",
            &json!({ "session_id": params.vm_id.0, "limit": 500 }),
        )
        .await?;
    let all: Vec<(usize, p::VmSyncEntry)> = result.entries.into_iter().enumerate().collect();
    let start = cursor.map_or(0, |(at, index)| {
        all.iter()
            .position(|(pos, entry)| {
                entry.at_ms.get() < at || (entry.at_ms.get() == at && *pos > index)
            })
            .unwrap_or(all.len())
    });
    let page = &all[start.min(all.len())..];
    let take = page.len().min(limit);
    let has_more = page.len() > take;
    let chosen = &page[..take];
    let next_cursor = if has_more {
        chosen
            .last()
            .map(|(index, entry)| Cursor::from(format!("{}|{}", entry.at_ms.get(), index)))
    } else {
        None
    };
    Ok(q::VmSyncLogResult {
        items: chosen
            .iter()
            .map(|(_, entry)| convert::sync_entry(entry.clone()))
            .collect(),
        next_cursor,
        watermark,
    })
}
