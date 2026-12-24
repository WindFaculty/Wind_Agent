//! Màn hình trực tiếp và đồng bộ tệp giữa máy ảo với workspace.

use windagent_api_v4::ns::vm as q;
use windagent_api_v4::value::{BlobId, Cursor, Empty, SessionId, VmId};
use windagent_rpc::Router;
use windagent_vm_api::{VmConflictChoice, VmDisplayLeaseHolder};

use super::super::{Bridge, Result, error};
use super::{convert, core, not_session, shared};
use windagent_host_machines::vm::ops as vm_ops;

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<q::VmDisplayOpen, _, _>(|bridge, params| async move {
        display_open(&bridge, params).await
    });
    router.handle::<q::VmDisplayClose, _, _>(|bridge, params| async move {
        let screen = screen_of(&bridge, params.vm_id, params.session_id).await?;
        vm_ops::display::display_close(
            &bridge.state,
            windagent_vm_api::VmDisplayCloseParams {
                session_id: screen.owner.as_str().into(),
            },
        )
        .await
        .map_err(error::from_failure)?;
        let status = display_status_of(&bridge, &screen).await?;
        bridge.vm.publish_display(&bridge, &status);
        Ok(Empty {})
    });
    router.handle::<q::VmDisplayStatusGet, _, _>(|bridge, params| async move {
        display_status(&bridge, params).await
    });
    router.handle::<q::VmDisplayTicket, _, _>(|bridge, params| async move {
        let screen = screen_of(&bridge, params.vm_id, params.session_id).await?;
        let result: windagent_vm_api::VmDisplayTicketResult = vm_ops::display::display_ticket(
            &bridge.state,
            windagent_vm_api::VmDisplayTicketParams {
                session_id: screen.owner.as_str().into(),
            },
        )
        .await
        .map_err(error::from_failure)?;
        Ok(convert::ticket(result.ws_url))
    });
    router.handle::<q::VmDisplayLeaseSet, _, _>(|bridge, params| async move {
        let screen = screen_of(&bridge, params.vm_id, params.session_id).await?;
        let holder = match params.holder {
            q::VmDisplayHolder::Agent => VmDisplayLeaseHolder::Agent,
            q::VmDisplayHolder::Human => VmDisplayLeaseHolder::Human,
        };
        vm_ops::display::display_lease(
            &bridge.state,
            windagent_vm_api::VmDisplayLeaseParams {
                session_id: screen.owner.as_str().into(),
                holder,
            },
        )
        .await
        .map_err(error::from_failure)?;
        let status = display_status_of(&bridge, &screen).await?;
        bridge.vm.publish_display(&bridge, &status);
        Ok(status)
    });
    router.handle::<q::VmSyncChanges, _, _>(|bridge, params| async move {
        session_machine(&bridge, &params.vm_id.0)?;
        let result: windagent_vm_api::VmChangesResult = vm_ops::sync::changes(
            &bridge.state,
            windagent_vm_api::VmChangesParams {
                session_id: params.vm_id.as_str().into(),
            },
        )
        .await
        .map_err(error::from_failure)?;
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
            q::VmConflictSide::Host => VmConflictChoice::Host,
            q::VmConflictSide::Guest => VmConflictChoice::Guest,
        };
        vm_ops::machine::resolve_conflict(
            &bridge.state,
            windagent_vm_api::VmResolveConflictParams {
                session_id: params.vm_id.as_str().into(),
                path: params.path,
                keep,
            },
        )
        .await
        .map_err(error::from_failure)?;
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
    if shared::is_machine_name(&bridge.state, vm_id) {
        return Err(error::unsupported(
            "vm_id",
            "Tệp trong máy ảo dùng chung thuộc về từng phiên; hãy dùng mã phiên.",
        ));
    }
    Ok(())
}

/// Một màn hình và phiên có nó.
struct Screen {
    vm_id: VmId,
    /// Chỉ có với máy dùng chung.
    session_id: Option<SessionId>,
    owner: String,
}

async fn screen_of(bridge: &Bridge, vm_id: VmId, session_id: Option<SessionId>) -> Result<Screen> {
    if shared::is_machine_name(&bridge.state, vm_id.as_str()) {
        let owner = shared::screen_owner(bridge, vm_id.as_str(), session_id).await?;
        return Ok(Screen {
            vm_id,
            owner: owner.0.clone(),
            session_id: Some(owner),
        });
    }
    session_machine(bridge, vm_id.as_str())?;
    Ok(Screen {
        owner: vm_id.0.clone(),
        vm_id,
        session_id: None,
    })
}

fn holder(value: windagent_vm_api::VmDisplayLeaseHolder) -> q::VmDisplayHolder {
    match value {
        windagent_vm_api::VmDisplayLeaseHolder::Agent => q::VmDisplayHolder::Agent,
        windagent_vm_api::VmDisplayLeaseHolder::Human => q::VmDisplayHolder::Human,
    }
}

async fn display_status(bridge: &Bridge, params: q::VmDisplayParams) -> Result<q::VmDisplayStatus> {
    let screen = screen_of(bridge, params.vm_id, params.session_id).await?;
    let status = display_status_of(bridge, &screen).await?;
    bridge.vm.publish_display(bridge, &status);
    Ok(status)
}

async fn display_status_of(bridge: &Bridge, screen: &Screen) -> Result<q::VmDisplayStatus> {
    let value: windagent_vm_api::VmDisplayStatusResult = vm_ops::display::display_status(
        &bridge.state,
        windagent_vm_api::VmDisplayStatusParams {
            session_id: screen.owner.as_str().into(),
        },
    )
    .await
    .map_err(error::from_failure)?;
    Ok(q::VmDisplayStatus {
        vm_id: screen.vm_id.clone(),
        session_id: screen.session_id.clone(),
        guest_connected: value.guest_connected,
        viewer_connected: value.viewer_connected,
        holder: holder(value.holder),
    })
}

async fn display_open(
    bridge: &Bridge,
    params: q::VmDisplayOpenParams,
) -> Result<q::VmDisplayOpenResult> {
    let screen = screen_of(bridge, params.vm_id, params.session_id).await?;
    if screen.session_id.is_some() {
        shared::require_desktop(bridge, screen.vm_id.as_str()).await?;
    }
    let result: windagent_vm_api::VmDisplayOpenResult = vm_ops::display::display_open(
        &bridge.state,
        windagent_vm_api::VmDisplayOpenParams {
            session_id: screen.owner.as_str().into(),
            width: params.width.map(convert::wide),
            height: params.height.map(convert::wide),
        },
    )
    .await
    .map_err(error::from_failure)?;
    let status = display_status_of(bridge, &screen)
        .await
        .unwrap_or(q::VmDisplayStatus {
            vm_id: screen.vm_id.clone(),
            session_id: screen.session_id.clone(),
            guest_connected: result.state == windagent_vm_api::VmDisplayState::Connected,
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
    let result: windagent_vm_api::VmDiffResult = vm_ops::sync::diff(
        &bridge.state,
        windagent_vm_api::VmDiffParams {
            session_id: params.vm_id.as_str().into(),
            path: params.path,
        },
    )
    .await
    .map_err(error::from_failure)?;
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
    let result: windagent_vm_api::VmSyncLogResult = vm_ops::sync::sync_log(
        &bridge.state,
        windagent_vm_api::VmSyncLogParams {
            session_id: params.vm_id.as_str().into(),
            limit: Some(windagent_types::SafeU64::new(500)),
        },
    )
    .await
    .map_err(error::from_failure)?;
    let all: Vec<(usize, windagent_vm_api::VmSyncEntry)> =
        result.entries.into_iter().enumerate().collect();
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
