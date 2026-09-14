//! Session lifecycle orchestration (G02-04/G02-05, P07/P13).
//!
//! Every mutation is executed inside the caller's unit of work together with
//! its durable event. The service decides transitions; the [`SessionStore`]
//! port persists them and [`SessionEventLog`] appends the events.

mod command;
mod create;
mod fixture;
mod fork;
mod hold;
mod query;

use crate::ports::{SessionEventLog, SessionStore};
use serde_json::{Map, Value};
use std::sync::Arc;
use wind_kernel::{Clock, IdSource};
use wind_platform::database::Storage;

/// Session lifecycle service.
#[derive(Clone)]
pub struct SessionService {
    pub(crate) storage: Arc<Storage>,
    pub(crate) ids: Arc<dyn IdSource>,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) events: Arc<dyn SessionEventLog>,
    pub(crate) store: Arc<dyn SessionStore>,
}

impl SessionService {
    pub fn new(
        storage: Arc<Storage>,
        ids: Arc<dyn IdSource>,
        clock: Arc<dyn Clock>,
        events: Arc<dyn SessionEventLog>,
        store: Arc<dyn SessionStore>,
    ) -> Self {
        Self {
            storage,
            ids,
            clock,
            events,
            store,
        }
    }
}

/// Build an event payload map from ordered entries.
pub(crate) fn payload<const N: usize>(entries: [(&str, Value); N]) -> Map<String, Value> {
    let mut map = Map::new();
    for (key, value) in entries {
        map.insert(key.to_string(), value);
    }
    map
}
