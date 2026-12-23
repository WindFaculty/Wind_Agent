use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::time::{Instant, sleep};
use windagent_vm_metrics::{Reading, Recorder, RecorderOptions, Source};

/// Counters that grow by the same amount at every reading.
struct Steady {
    reads: Arc<AtomicU64>,
    /// Reading number at which the counters start over.
    restarts_at: u64,
}

impl Steady {
    fn new(reads: &Arc<AtomicU64>) -> Self {
        Self {
            reads: Arc::clone(reads),
            restarts_at: u64::MAX,
        }
    }
}

impl Source for Steady {
    async fn read(&self) -> Option<Reading> {
        let mut n = self.reads.fetch_add(1, Ordering::SeqCst);
        if n >= self.restarts_at {
            n -= self.restarts_at;
        }
        Some(Reading {
            cpu_time: Some(Duration::from_secs(n)),
            processors: 2,
            memory_used_bytes: Some(100),
            network_received_bytes: Some(n * 4000),
            ..Reading::default()
        })
    }
}

struct Hangs;

impl Source for Hangs {
    async fn read(&self) -> Option<Reading> {
        std::future::pending().await
    }
}

/// A clock that follows the paused time of the runtime.
fn options(keep: Duration) -> RecorderOptions {
    let start = Instant::now();
    RecorderOptions {
        keep,
        clock: Arc::new(move || 1_000_000 + start.elapsed().as_millis() as u64),
        ..RecorderOptions::default()
    }
}

#[tokio::test(start_paused = true)]
async fn rates_come_from_two_readings() {
    let recorder = Recorder::new(options(Duration::from_secs(1800)));
    let mut samples = recorder.subscribe();
    recorder.add("vm", Steady::new(&Arc::default()));
    let (key, first) = samples.recv().await.unwrap();
    assert_eq!((key.as_str(), first.cpu_ratio), ("vm", None));
    assert_eq!(first.network_received_bytes_per_s, None);
    let (_, second) = samples.recv().await.unwrap();
    assert_eq!(second.at_ms - first.at_ms, 2000);
    assert_eq!(second.cpu_ratio, Some(0.25));
    assert_eq!(second.network_received_bytes_per_s, Some(2000));
    assert_eq!(second.network_sent_bytes_per_s, None);
    assert_eq!(second.memory_used_bytes, Some(100));
    assert_eq!(recorder.history("vm", Some(first.at_ms)), [second]);
}

#[tokio::test(start_paused = true)]
async fn counters_that_start_over_give_no_rate_once() {
    let recorder = Recorder::new(options(Duration::from_secs(1800)));
    recorder.add(
        "vm",
        Steady {
            reads: Arc::default(),
            restarts_at: 3,
        },
    );
    sleep(Duration::from_millis(9000)).await;
    let rates: Vec<_> = recorder
        .history("vm", None)
        .iter()
        .map(|sample| sample.network_received_bytes_per_s)
        .collect();
    assert_eq!(rates, [None, Some(2000), Some(2000), None, Some(2000)]);
}

#[tokio::test(start_paused = true)]
async fn old_samples_fall_out_of_the_history() {
    let recorder = Recorder::new(options(Duration::from_secs(10)));
    recorder.add("vm", Steady::new(&Arc::default()));
    sleep(Duration::from_secs(60)).await;
    assert_eq!(recorder.history("vm", None).len(), 5);
}

#[tokio::test(start_paused = true)]
async fn a_hung_source_delays_only_itself() {
    let recorder = Recorder::new(options(Duration::from_secs(1800)));
    recorder.add("stuck", Hangs);
    recorder.add("vm", Steady::new(&Arc::default()));
    sleep(Duration::from_millis(20_500)).await;
    assert_eq!(recorder.history("vm", None).len(), 11);
    assert!(recorder.history("stuck", None).is_empty());
}

#[tokio::test(start_paused = true)]
async fn removing_or_dropping_stops_the_reading() {
    let reads = Arc::new(AtomicU64::new(0));
    let recorder = Recorder::new(options(Duration::from_secs(1800)));
    recorder.add("vm", Steady::new(&reads));
    sleep(Duration::from_secs(5)).await;
    recorder.remove("vm");
    let after_remove = reads.load(Ordering::SeqCst);
    sleep(Duration::from_secs(10)).await;
    assert_eq!(reads.load(Ordering::SeqCst), after_remove);
    assert!(recorder.history("vm", None).is_empty());

    recorder.add("vm", Steady::new(&reads));
    sleep(Duration::from_secs(5)).await;
    drop(recorder);
    let after_drop = reads.load(Ordering::SeqCst);
    assert!(after_drop > after_remove);
    sleep(Duration::from_secs(10)).await;
    assert_eq!(reads.load(Ordering::SeqCst), after_drop);
}
