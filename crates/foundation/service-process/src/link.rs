//! The way from a service that outlives its hosts to the present one.

use std::sync::{Arc, Mutex, PoisonError};

use futures_util::StreamExt as _;
use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;
use serde_json::Value;
use windagent_service::{CallError, Caller, Failure};

use crate::peer::Peer;

/// A [`Caller`] that follows the hosts of a service as they come and go. While
/// there is none, calls fail and posts are lost.
#[derive(Default)]
pub struct Link(Mutex<Option<Arc<Peer>>>);

impl Link {
    pub(crate) fn set(&self, peer: Option<Arc<Peer>>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = peer;
    }

    fn peer(&self) -> Option<Arc<Peer>> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn is_connected(&self) -> bool {
        self.peer().is_some_and(|peer| !peer.is_closed())
    }
}

fn nobody() -> Failure {
    CallError::Unavailable("the app is not running".into()).into()
}

impl Caller for Link {
    fn call(
        self: Arc<Self>,
        method: &'static str,
        params: Value,
    ) -> BoxFuture<'static, Result<Value, Failure>> {
        match self.peer() {
            Some(peer) => peer.call(method, params),
            None => Box::pin(async { Err(nobody()) }),
        }
    }

    fn open(
        self: Arc<Self>,
        method: &'static str,
        params: Value,
    ) -> BoxStream<'static, Result<Value, Failure>> {
        match self.peer() {
            Some(peer) => peer.open(method, params),
            None => futures_util::stream::iter([Err(nobody())]).boxed(),
        }
    }

    fn post(&self, method: &'static str, params: Value) {
        if let Some(peer) = self.peer() {
            Caller::post(&*peer, method, params);
        }
    }
}
