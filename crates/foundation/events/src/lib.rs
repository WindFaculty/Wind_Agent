//! Events: a domain tells what has happened without knowing who wants to know.
//!
//! An event is a plain struct that implements [`Event`], next to the other
//! types of its domain. A new kind of event therefore changes nothing here: the
//! domain emits it and the listeners that care ask for it by type.
//!
//! An event reports a fact. Code that needs an answer, or that must run for the
//! emitter to be correct, is a call to a trait and not an event.

use std::any::Any;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, PoisonError, RwLock};

pub use windagent_types::Event;

/// An event of any domain. Clones share the event.
#[derive(Clone, Debug)]
pub struct AnyEvent(Arc<dyn Event>);

impl AnyEvent {
    pub fn new(event: impl Event) -> Self {
        Self(Arc::new(event))
    }

    /// The event, if it is an `E`.
    #[must_use]
    pub fn get<E: Event>(&self) -> Option<&E> {
        let event: &dyn Any = &*self.0;
        event.downcast_ref()
    }
}

/// Who hears the events of the host.
pub trait Listener: Send + Sync {
    /// The emitter waits for this, so a listener that is slow or that emits
    /// events itself puts the event in a queue and returns.
    fn hear(&self, event: AnyEvent) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
}

/// Where events are emitted. Clones share the listener.
#[derive(Clone, Default)]
pub struct Events(Arc<RwLock<Option<Arc<dyn Listener>>>>);

impl Events {
    /// Replaces the listener: a host talks to one client at a time.
    pub fn listen(&self, listener: Arc<dyn Listener>) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = Some(listener);
    }

    /// Whether an event reaches anyone, for events that are costly to prepare.
    #[must_use]
    pub fn has_listener(&self) -> bool {
        self.listener().is_some()
    }

    /// Hands the event over; the next event of the same task arrives after it.
    pub async fn emit(&self, event: impl Event) {
        if let Some(listener) = self.listener() {
            listener.hear(AnyEvent::new(event)).await;
        }
    }

    /// Emits from code that cannot wait. Without a runtime or a listener the
    /// event is dropped.
    pub fn send(&self, event: impl Event) {
        if self.has_listener()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let events = self.clone();
            runtime.spawn(async move { events.emit(event).await });
        }
    }

    fn listener(&self) -> Option<Arc<dyn Listener>> {
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[derive(Debug, PartialEq)]
    struct Opened(u32);
    impl Event for Opened {}

    #[derive(Debug, PartialEq)]
    struct Closed(u32);
    impl Event for Closed {}

    #[derive(Default)]
    struct Heard(Mutex<Vec<AnyEvent>>);

    impl Listener for Heard {
        fn hear(&self, event: AnyEvent) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
            Box::pin(async move { self.0.lock().unwrap().push(event) })
        }
    }

    #[tokio::test]
    async fn a_listener_hears_events_of_every_type_in_order() {
        let events = Events::default();
        events.emit(Opened(0)).await;
        assert!(!events.has_listener());

        let heard = Arc::new(Heard::default());
        events.listen(heard.clone());
        events.clone().emit(Opened(1)).await;
        events.emit(Closed(2)).await;

        let heard = heard.0.lock().unwrap();
        assert_eq!(heard.len(), 2);
        assert_eq!(heard[0].get(), Some(&Opened(1)));
        assert_eq!(heard[0].get::<Closed>(), None);
        assert_eq!(heard[1].get(), Some(&Closed(2)));
    }

    #[tokio::test]
    async fn a_new_listener_takes_over() {
        let events = Events::default();
        let (first, second) = (Arc::new(Heard::default()), Arc::new(Heard::default()));
        events.listen(first.clone());
        events.listen(second.clone());
        events.emit(Opened(1)).await;
        assert!(first.0.lock().unwrap().is_empty());
        assert_eq!(second.0.lock().unwrap().len(), 1);
    }
}
