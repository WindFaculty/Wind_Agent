//! History of processor, memory, network and disk use of machines, and of the
//! computer they run on (`vm.metrics.get`, `vm.measured`).
//!
//! Make a [`Recorder`], [`add`](Recorder::add) each machine with a [`Source`]
//! that reports running totals, and read [`history`](Recorder::history) or
//! [`subscribe`](Recorder::subscribe). Shares and speeds are worked out between
//! two readings. Every machine is measured on its own task, so a source that
//! hangs delays only itself; with no machine added nothing runs.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::broadcast;
use tokio::task::AbortHandle;
use tokio::time::{Instant, MissedTickBehavior, interval, timeout};

/// What a source sees at one moment. A value it cannot measure is `None`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reading {
    /// Processor time used since the machine started, summed over processors.
    pub cpu_time: Option<Duration>,
    pub processors: u32,
    pub memory_used_bytes: Option<u64>,
    pub memory_total_bytes: Option<u64>,
    /// Bytes since the machine started.
    pub network_received_bytes: Option<u64>,
    pub network_sent_bytes: Option<u64>,
    pub disk_used_bytes: Option<u64>,
    pub disk_total_bytes: Option<u64>,
}

pub trait Source: Send + 'static {
    /// `None` when the machine cannot be measured now, such as when it is off.
    fn read(&self) -> impl Future<Output = Option<Reading>> + Send;
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sample {
    /// Epoch milliseconds.
    pub at_ms: u64,
    /// Share of all processors of the machine, 0 to 1.
    pub cpu_ratio: Option<f64>,
    pub memory_used_bytes: Option<u64>,
    pub memory_total_bytes: Option<u64>,
    pub network_received_bytes_per_s: Option<u64>,
    pub network_sent_bytes_per_s: Option<u64>,
    pub disk_used_bytes: Option<u64>,
    pub disk_total_bytes: Option<u64>,
}

#[derive(Clone)]
pub struct RecorderOptions {
    pub interval: Duration,
    /// How far back samples are kept.
    pub keep: Duration,
    /// A reading that takes longer is given up.
    pub read_timeout: Duration,
    /// Epoch milliseconds.
    pub clock: Arc<dyn Fn() -> u64 + Send + Sync>,
}

impl Default for RecorderOptions {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(2),
            keep: Duration::from_secs(30 * 60),
            read_timeout: Duration::from_secs(5),
            clock: Arc::new(|| {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default();
                u64::try_from(now.as_millis()).unwrap_or(u64::MAX)
            }),
        }
    }
}

struct Machine {
    /// Tells this machine from an earlier one under the same key.
    generation: u64,
    history: VecDeque<Sample>,
    task: AbortHandle,
}

#[derive(Default)]
struct Machines {
    by_key: HashMap<String, Machine>,
    added: u64,
}

/// Dropping it stops all measuring.
pub struct Recorder {
    options: RecorderOptions,
    machines: Arc<Mutex<Machines>>,
    samples: broadcast::Sender<(String, Sample)>,
}

fn lock(machines: &Mutex<Machines>) -> MutexGuard<'_, Machines> {
    machines.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Recorder {
    pub fn new(options: RecorderOptions) -> Self {
        Self {
            options,
            machines: Arc::default(),
            samples: broadcast::Sender::new(256),
        }
    }

    /// Starts measuring, replacing an earlier machine of the same key. Needs a
    /// running Tokio runtime.
    pub fn add(&self, key: &str, source: impl Source + Sync) {
        let mut machines = lock(&self.machines);
        machines.added += 1;
        let generation = machines.added;
        let task = tokio::spawn(measure(
            key.to_owned(),
            generation,
            source,
            self.options.clone(),
            Arc::clone(&self.machines),
            self.samples.clone(),
        ));
        let machine = Machine {
            generation,
            history: VecDeque::new(),
            task: task.abort_handle(),
        };
        if let Some(old) = machines.by_key.insert(key.to_owned(), machine) {
            old.task.abort();
        }
    }

    /// Stops measuring and forgets the history.
    pub fn remove(&self, key: &str) {
        if let Some(machine) = lock(&self.machines).by_key.remove(key) {
            machine.task.abort();
        }
    }

    /// Samples taken after `since` (all when `None`), oldest first.
    pub fn history(&self, key: &str, since: Option<u64>) -> Vec<Sample> {
        let machines = lock(&self.machines);
        let Some(machine) = machines.by_key.get(key) else {
            return Vec::new();
        };
        machine
            .history
            .iter()
            .filter(|sample| since.is_none_or(|since| sample.at_ms > since))
            .copied()
            .collect()
    }

    /// Samples of every machine from now on, with its key.
    pub fn subscribe(&self) -> broadcast::Receiver<(String, Sample)> {
        self.samples.subscribe()
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        for machine in lock(&self.machines).by_key.values() {
            machine.task.abort();
        }
    }
}

async fn measure(
    key: String,
    generation: u64,
    source: impl Source + Sync,
    options: RecorderOptions,
    machines: Arc<Mutex<Machines>>,
    samples: broadcast::Sender<(String, Sample)>,
) {
    let mut ticks = interval(options.interval);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut earlier: Option<(Instant, Reading)> = None;
    loop {
        ticks.tick().await;
        let reading = match timeout(options.read_timeout, source.read()).await {
            Ok(Some(reading)) => reading,
            // The machine was off: its counters may start again from zero.
            Ok(None) => {
                earlier = None;
                continue;
            }
            Err(_) => continue,
        };
        let now = Instant::now();
        let at_ms = (options.clock)();
        let sample = sample(
            at_ms,
            &reading,
            earlier.map(|(at, before)| (now - at, before)),
        );
        earlier = Some((now, reading));

        let mut machines = lock(&machines);
        let Some(machine) = machines
            .by_key
            .get_mut(&key)
            .filter(|machine| machine.generation == generation)
        else {
            return;
        };
        let oldest =
            at_ms.saturating_sub(u64::try_from(options.keep.as_millis()).unwrap_or(u64::MAX));
        machine.history.push_back(sample);
        while machine
            .history
            .front()
            .is_some_and(|first| first.at_ms <= oldest)
        {
            machine.history.pop_front();
        }
        // No receiver is not an error: the history is kept anyway.
        let _ = samples.send((key.clone(), sample));
    }
}

fn sample(at_ms: u64, now: &Reading, earlier: Option<(Duration, Reading)>) -> Sample {
    // A counter that went back means a restart, which voids every difference.
    let earlier = earlier.filter(|(elapsed, before)| {
        !elapsed.is_zero()
            && !went_back(before.cpu_time, now.cpu_time)
            && !went_back(before.network_received_bytes, now.network_received_bytes)
            && !went_back(before.network_sent_bytes, now.network_sent_bytes)
    });
    let speed = |before: Option<u64>, after: Option<u64>, elapsed: Duration| {
        let bytes = after?.checked_sub(before?)?;
        Some((bytes as f64 / elapsed.as_secs_f64()).round() as u64)
    };
    Sample {
        at_ms,
        cpu_ratio: earlier.and_then(|(elapsed, before)| {
            let used = now.cpu_time?.checked_sub(before.cpu_time?)?;
            let room = elapsed.as_secs_f64() * f64::from(now.processors);
            (room > 0.0).then(|| (used.as_secs_f64() / room).min(1.0))
        }),
        memory_used_bytes: now.memory_used_bytes,
        memory_total_bytes: now.memory_total_bytes,
        network_received_bytes_per_s: earlier.and_then(|(elapsed, before)| {
            speed(
                before.network_received_bytes,
                now.network_received_bytes,
                elapsed,
            )
        }),
        network_sent_bytes_per_s: earlier.and_then(|(elapsed, before)| {
            speed(before.network_sent_bytes, now.network_sent_bytes, elapsed)
        }),
        disk_used_bytes: now.disk_used_bytes,
        disk_total_bytes: now.disk_total_bytes,
    }
}

fn went_back<T: PartialOrd>(before: Option<T>, now: Option<T>) -> bool {
    matches!((before, now), (Some(before), Some(now)) if now < before)
}
