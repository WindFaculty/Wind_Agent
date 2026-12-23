//! Subscriptions. The TypeScript client wraps these two calls.

use windagent_api_macros::dto;

use crate::value::{Empty, Watermark};

crate::methods! {
    group A;
    /// Starts sending events of these topics. Missed events since `since` come first.
    command "event.subscribe" EventSubscribe(EventSubscribeParams) -> EventSubscribeResult, v3 [];
    /// Stops sending events of these topics.
    command "event.unsubscribe" EventUnsubscribe(EventUnsubscribeParams) -> Empty, v3 [];
}

#[dto]
pub struct TopicRequest {
    /// `approval`, `session:<id>`, ...
    pub topic: String,
    /// Watermark from a snapshot. Without it, only new events are sent.
    pub since: Option<Watermark>,
}

#[dto]
pub struct EventSubscribeParams {
    pub topics: Vec<TopicRequest>,
}

#[dto]
pub struct TopicSubscribed {
    pub topic: String,
    /// Events after this position follow: `since` when nothing was lost, else the newest.
    pub watermark: Watermark,
    /// `true` when the missed events are gone: load a new snapshot.
    pub resync_required: bool,
}

#[dto]
pub struct EventSubscribeResult {
    pub topics: Vec<TopicSubscribed>,
}

#[dto]
pub struct EventUnsubscribeParams {
    pub topics: Vec<String>,
}
