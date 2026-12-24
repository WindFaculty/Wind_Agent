//! The calls of `notification.*`.

use windagent_api_v4::ns::notification::{
    NotificationEvent, NotificationList, NotificationListParams, NotificationListResult,
    NotificationRead, NotificationReadParams, NotificationReadResult, NotificationTopic,
};
use windagent_api_v4::value::Cursor;
use windagent_notification::{Error, ListQuery};
use windagent_rpc::Router;

use super::notification::{notification, publish};
use super::{Bridge, Result, approval, error, session};

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<NotificationList, _, _>(
        |bridge, params| async move { list(&bridge, params).await },
    );
    router.handle::<NotificationRead, _, _>(
        |bridge, params| async move { read(&bridge, params).await },
    );
}

async fn list(bridge: &Bridge, params: NotificationListParams) -> Result<NotificationListResult> {
    // Also ends the notifications whose approvals are gone.
    approval::refresh(bridge).await?;
    bridge.settled().await;
    let store = bridge.notifications.lock();
    let watermark = bridge.hub.watermark::<NotificationTopic>(None);
    let limit = u32::try_from(session::page_size(params.limit)).ok();
    let page = store
        .list(&ListQuery {
            only_unread: params.only_unread.unwrap_or(false),
            cursor: params.cursor.map(|cursor| cursor.0),
            limit,
        })
        .map_err(|error| match error {
            Error::InvalidCursor => session::bad_cursor(),
            error => error::internal(error),
        })?;
    Ok(NotificationListResult {
        items: page.items.into_iter().map(notification).collect(),
        unread_count: page.unread_count,
        next_cursor: page.next_cursor.map(Cursor::from),
        watermark,
    })
}

async fn read(bridge: &Bridge, params: NotificationReadParams) -> Result<NotificationReadResult> {
    bridge.settled().await;
    let store = bridge.notifications.lock();
    let outcome = match params.notification_ids {
        Some(ids) => store.mark_read(&ids.into_iter().map(|id| id.0).collect::<Vec<_>>()),
        None => store.mark_all_read(),
    }
    .map_err(error::internal)?;
    for changed in outcome.changed {
        publish(bridge, NotificationEvent::Updated(notification(changed)));
    }
    Ok(NotificationReadResult {
        unread_count: outcome.unread_count,
    })
}
