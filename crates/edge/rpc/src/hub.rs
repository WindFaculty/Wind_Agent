//! Keeps the recent events of every topic so that a client can continue from a
//! watermark after a snapshot or a lost connection.
//!
//! Connections pull: a slow one falls behind without blocking producers. When
//! it falls out of the kept window, the next event has a gap in `seq` and the
//! client loads a new snapshot.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::watch;
use windagent_api_v4::frame::EventFrame;
use windagent_api_v4::method::TopicFamily;
use windagent_api_v4::value::{SafeU64, Watermark};

const MAX_EVENTS: usize = 4096;
const MAX_BYTES: usize = 4 * 1024 * 1024;
/// Topics whose events are kept. The least recently used one is emptied first.
const MAX_KEPT_TOPICS: usize = 256;

#[derive(Clone)]
struct Stored {
    /// Encoded notification, shared by every connection.
    message: Arc<Vec<u8>>,
    seq: u64,
    /// Position in the producer's own log, when it has one.
    origin: Option<u64>,
}

#[derive(Default)]
struct TopicLog {
    last_seq: u64,
    events: VecDeque<Stored>,
    bytes: usize,
    used: u64,
}

struct State {
    topics: HashMap<String, TopicLog>,
    clock: u64,
}

pub struct EventHub {
    /// New for every host process: old positions mean nothing after a restart.
    epoch: String,
    state: Mutex<State>,
    changed: watch::Sender<u64>,
}

impl Default for EventHub {
    fn default() -> Self {
        Self {
            epoch: uuid::Uuid::new_v4().simple().to_string()[..12].to_owned(),
            state: Mutex::new(State {
                topics: HashMap::new(),
                clock: 0,
            }),
            changed: watch::Sender::new(0),
        }
    }
}

/// `session:<id>` for a keyed topic, `approval` otherwise.
fn topic_name<T: TopicFamily>(key: Option<&str>) -> String {
    debug_assert_eq!(T::SPEC.keyed, key.is_some(), "topic {}", T::SPEC.name);
    match key {
        Some(key) => format!("{}:{key}", T::SPEC.name),
        None => T::SPEC.name.to_owned(),
    }
}

impl EventHub {
    pub fn publish<T: TopicFamily>(&self, key: Option<&str>, event: &T::Event) {
        self.publish_from::<T>(key, event, None);
    }

    /// Publishes an event produced by entry `origin` of the producer's log, so
    /// that [`EventHub::watermark_at`] can align a snapshot of that log.
    pub fn publish_from<T: TopicFamily>(
        &self,
        key: Option<&str>,
        event: &T::Event,
        origin: Option<u64>,
    ) {
        let topic = topic_name::<T>(key);
        let payload = serde_json::to_value(event).expect("contract types always encode");
        let mut state = self.lock();
        state.clock += 1;
        let clock = state.clock;
        let log = state.topics.entry(topic.clone()).or_default();
        log.used = clock;
        log.last_seq += 1;
        let message = serde_json::to_vec(&serde_json::json!({
            "jsonrpc": "2.0",
            "method": windagent_api_v4::frame::EVENT_METHOD,
            "params": EventFrame {
                topic,
                epoch: self.epoch.clone(),
                seq: SafeU64::new(log.last_seq),
                payload,
            },
        }))
        .expect("contract types always encode");
        log.bytes += message.len();
        log.events.push_back(Stored {
            message: Arc::new(message),
            seq: log.last_seq,
            origin,
        });
        while log.events.len() > MAX_EVENTS || (log.bytes > MAX_BYTES && log.events.len() > 1) {
            if let Some(dropped) = log.events.pop_front() {
                log.bytes -= dropped.message.len();
            }
        }
        state.forget_idle_topics();
        drop(state);
        self.changed.send_modify(|version| *version += 1);
    }

    /// Position after the newest event. Read it **before** the data of a
    /// snapshot, so that a change in between is sent again rather than lost.
    #[must_use]
    pub fn watermark<T: TopicFamily>(&self, key: Option<&str>) -> Watermark {
        let topic = topic_name::<T>(key);
        let seq = self.lock().topics.get(&topic).map_or(0, |log| log.last_seq);
        self.position(seq)
    }

    /// Position after the last event that came from entry `origin` or earlier
    /// of the producer's log. Use it when replaying an event twice would be
    /// wrong, such as appending text.
    #[must_use]
    pub fn watermark_at<T: TopicFamily>(&self, key: Option<&str>, origin: u64) -> Watermark {
        let topic = topic_name::<T>(key);
        let state = self.lock();
        let seq = state.topics.get(&topic).map_or(0, |log| {
            log.events
                .iter()
                .find(|event| event.origin.is_some_and(|at| at > origin))
                .map_or(log.last_seq, |event| event.seq - 1)
        });
        drop(state);
        self.position(seq)
    }

    /// Leaves a gap in the numbers, so that every client of the topic loads a
    /// new snapshot. Use it when what happened cannot be told as events.
    pub fn invalidate<T: TopicFamily>(&self, key: Option<&str>) {
        let topic = topic_name::<T>(key);
        if let Some(log) = self.lock().topics.get_mut(&topic) {
            log.last_seq += 1;
            log.events.clear();
            log.bytes = 0;
        }
    }

    /// Whether any client is connected, so that a feed that polls can rest.
    #[must_use]
    pub fn has_clients(&self) -> bool {
        self.changed.receiver_count() > 0
    }

    /// Changes whenever an event is published.
    pub(crate) fn changes(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    /// Resolves where a new subscription starts, and whether events were lost.
    pub(crate) fn start(&self, topic: &str, since: Option<&Watermark>) -> (Watermark, bool) {
        let state = self.lock();
        let log = state.topics.get(topic);
        let last = log.map_or(0, |log| log.last_seq);
        let first_kept = log
            .and_then(|log| log.events.front())
            .map_or(last + 1, |event| event.seq);
        drop(state);
        match since {
            None => (self.position(last), false),
            Some(since)
                if since.epoch == self.epoch
                    && since.seq.get() <= last
                    && since.seq.get() + 1 >= first_kept =>
            {
                (since.clone(), false)
            }
            Some(_) => (self.position(last), true),
        }
    }

    /// Messages after `seq`, at most `limit`, and the position after them.
    pub(crate) fn after(&self, topic: &str, seq: u64, limit: usize) -> (Vec<Arc<Vec<u8>>>, u64) {
        let mut state = self.lock();
        state.clock += 1;
        let clock = state.clock;
        let Some(log) = state.topics.get_mut(topic) else {
            return (Vec::new(), seq);
        };
        log.used = clock;
        let from = log.events.partition_point(|event| event.seq <= seq);
        let batch: Vec<_> = log.events.iter().skip(from).take(limit).cloned().collect();
        let end = batch.last().map_or(seq, |event| event.seq);
        (batch.into_iter().map(|event| event.message).collect(), end)
    }

    fn position(&self, seq: u64) -> Watermark {
        Watermark {
            epoch: self.epoch.clone(),
            seq: SafeU64::new(seq),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl State {
    /// Empties old topics but keeps their `last_seq`: numbers never repeat.
    fn forget_idle_topics(&mut self) {
        while self
            .topics
            .values()
            .filter(|log| !log.events.is_empty())
            .count()
            > MAX_KEPT_TOPICS
        {
            let Some(oldest) = self
                .topics
                .values_mut()
                .filter(|log| !log.events.is_empty())
                .min_by_key(|log| log.used)
            else {
                return;
            };
            oldest.events.clear();
            oldest.bytes = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_api_v4::ns::session::{SessionEvent, SessionTopic};

    fn say(hub: &EventHub, key: &str, text: &str, origin: Option<u64>) {
        let event = SessionEvent::ItemText {
            item_id: "i".into(),
            text: text.into(),
        };
        hub.publish_from::<SessionTopic>(Some(key), &event, origin);
    }

    fn at(hub: &EventHub, seq: u64) -> Watermark {
        hub.position(seq)
    }

    #[test]
    fn continues_from_a_watermark() {
        let hub = EventHub::default();
        for text in ["a", "b", "c"] {
            say(&hub, "s", text, None);
        }
        let (start, lost) = hub.start("session:s", Some(&at(&hub, 1)));
        assert!(!lost);
        let (messages, end) = hub.after("session:s", start.seq.get(), 10);
        assert_eq!((messages.len(), end), (2, 3));
        let first: serde_json::Value = serde_json::from_slice(&messages[0]).unwrap();
        assert_eq!(first["params"]["topic"], "session:s");
        assert_eq!(first["params"]["seq"], 2);
        assert_eq!(first["params"]["type"], "item.text");
        assert_eq!(first["params"]["data"]["text"], "b");
    }

    #[test]
    fn reports_lost_positions() {
        let hub = EventHub::default();
        for _ in 0..MAX_EVENTS + 10 {
            say(&hub, "s", "x", None);
        }
        assert!(!hub.start("session:s", Some(&at(&hub, 10))).1);
        assert!(hub.start("session:s", Some(&at(&hub, 9))).1);
        let restarted = Watermark {
            epoch: "old".into(),
            seq: SafeU64::new(20),
        };
        assert!(hub.start("session:s", Some(&restarted)).1);
        assert!(!hub.start("session:unknown", Some(&at(&hub, 0))).1);
    }

    #[test]
    fn aligns_a_snapshot_with_the_producer_log() {
        let hub = EventHub::default();
        // Entry 5 produced two events, entry 6 none, entry 8 one.
        say(&hub, "s", "a", Some(5));
        say(&hub, "s", "b", Some(5));
        say(&hub, "s", "c", Some(8));
        let seq = |origin| {
            hub.watermark_at::<SessionTopic>(Some("s"), origin)
                .seq
                .get()
        };
        assert_eq!([seq(4), seq(5), seq(7), seq(8), seq(9)], [0, 2, 2, 3, 3]);
    }

    #[test]
    fn bounds_memory_without_reusing_numbers() {
        let hub = EventHub::default();
        say(&hub, "first", "x", None);
        for index in 0..MAX_KEPT_TOPICS {
            say(&hub, &index.to_string(), "x", None);
        }
        assert!(hub.after("session:first", 0, 10).0.is_empty());
        assert!(hub.start("session:first", Some(&at(&hub, 0))).1);
        say(&hub, "first", "y", None);
        assert_eq!(hub.watermark::<SessionTopic>(Some("first")).seq.get(), 2);
    }
}
