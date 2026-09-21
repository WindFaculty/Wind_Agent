//! FX02-W5: rate admission and shared limiter integration tests.
//!
//! Verifies the bounded-concurrency gate (`BoundedSemaphore`), the shared
//! provider health store that carries a 429 cooldown across workers, the
//! jittered `Retry-After`-bounded backoff, and clean slot parking/timeout
//! behavior. These tests exercise the real public types across thread
//! boundaries rather than mocking them.

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

use wind_model::application::limits::BoundedSemaphore;
use wind_model::domain::ProviderErrorKind;
use wind_model::routing::backoff::retry_delay_ms;
use wind_model::routing::{
    now_ms, HealthEvent, HealthPolicy, HealthState, InMemoryProviderHealthStore,
    ProviderHealthStore, ProviderHealthTracker, RouteAvailability,
};
use wind_model::RetryPolicy;

/// Multiple concurrent "roles" (master, coder, reviewer, ...) compete for a
/// bounded semaphore. Concurrency must never exceed the capacity, every task
/// must finish, and every slot must be released.
#[test]
fn test_bounded_concurrency_across_concurrent_workers() {
    const CAPACITY: usize = 3;
    const WORKERS: usize = 12;

    let semaphore = Arc::new(BoundedSemaphore::new(CAPACITY));
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let completed = Arc::new(AtomicUsize::new(0));
    let start = Arc::new(Barrier::new(WORKERS));

    let mut handles = Vec::with_capacity(WORKERS);
    for _ in 0..WORKERS {
        let semaphore = Arc::clone(&semaphore);
        let active = Arc::clone(&active);
        let peak = Arc::clone(&peak);
        let completed = Arc::clone(&completed);
        let start = Arc::clone(&start);
        handles.push(thread::spawn(move || {
            start.wait();
            let permit = semaphore
                .acquire_timeout(Duration::from_secs(5))
                .expect("a slot must become available for every worker");

            let current = active.fetch_add(1, Ordering::SeqCst) + 1;
            let mut observed = peak.load(Ordering::SeqCst);
            while current > observed {
                match peak.compare_exchange(
                    observed,
                    current,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                ) {
                    Ok(_) => break,
                    Err(next) => observed = next,
                }
            }

            // Hold the slot long enough for genuine overlap between workers.
            thread::sleep(Duration::from_millis(10));
            active.fetch_sub(1, Ordering::SeqCst);
            drop(permit);
            completed.fetch_add(1, Ordering::SeqCst);
        }));
    }

    for handle in handles {
        handle.join().expect("worker thread must not panic");
    }

    let peak = peak.load(Ordering::SeqCst);
    assert!(
        peak <= CAPACITY,
        "observed concurrency {peak} exceeded the capacity {CAPACITY}"
    );
    assert!(
        peak > 0,
        "at least one worker should have held a slot (measurement is alive)"
    );
    assert_eq!(
        completed.load(Ordering::SeqCst),
        WORKERS,
        "every worker must complete orderly"
    );
    assert_eq!(
        semaphore.active(),
        0,
        "every permit must be released once all workers finish"
    );
}

/// Thread A observes a 429 and records it in the shared store. Thread B,
/// holding a distinct tracker over that same store, must immediately detect the
/// cooldown and refuse dispatch; after the cooldown only one half-open probe is
/// admitted across both workers.
#[test]
fn test_shared_rate_limit_cooldown_across_threads() {
    let store: Arc<dyn ProviderHealthStore> = Arc::new(InMemoryProviderHealthStore::new());
    let policy = HealthPolicy {
        rate_limit_cooldown_ms: 200,
        rate_limit_cooldown_max_ms: 5_000,
        ..HealthPolicy::default()
    };
    let worker_a = ProviderHealthTracker::with_store(policy, Arc::clone(&store));
    let worker_b = ProviderHealthTracker::with_store(policy, Arc::clone(&store));
    let worker_a_thread = worker_a.clone();
    let key = "openrouter|credential:SHARED";
    let now = now_ms();

    let (tx, rx) = mpsc::channel();
    let handle = thread::spawn(move || {
        let event =
            worker_a_thread.record_failure(key, ProviderErrorKind::RateLimit, None, now);
        tx.send(event).expect("worker A must report its 429");
    });

    let event = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("worker A must report before worker B inspects");
    assert_eq!(
        event,
        HealthEvent::RateLimited { cooldown_ms: 200 },
        "a 429 with no hint applies the base cooldown"
    );
    handle.join().expect("worker A must not panic");

    assert_eq!(
        worker_b.acquire(key, now + 10),
        RouteAvailability::Cooling,
        "worker B must skip the account worker A just rate limited"
    );
    let snapshot = worker_b
        .snapshot(key, now + 10)
        .expect("the shared record must be visible to worker B");
    assert_eq!(snapshot.state, HealthState::RateLimited);
    assert_eq!(snapshot.cooldown_remaining_ms, Some(190));

    // Cooldown elapsed: exactly one half-open probe is handed out across the
    // shared store, whichever worker asks first.
    assert_eq!(
        worker_b.acquire(key, now + 201),
        RouteAvailability::Probe,
        "the first worker after the cooldown gets the probe"
    );
    assert_eq!(
        worker_a.acquire(key, now + 201),
        RouteAvailability::CircuitOpen,
        "the second worker contends for the same single probe slot"
    );
}

/// `retry_delay_ms` honors a provider `Retry-After` hint inside `[base, cap]`
/// and, absent a hint, adds bounded jitter so concurrent workers do not retry
/// in lockstep.
#[test]
fn test_retry_after_hint_and_jittered_backoff() {
    let retry = RetryPolicy {
        max_attempts: 3,
        base_backoff_ms: 100,
        max_backoff_ms: 1_000,
    };

    // Provider hint wins inside the configured bounds.
    assert_eq!(retry_delay_ms(retry, 1, Some(500)), 500);
    assert_eq!(
        retry_delay_ms(retry, 1, Some(10)),
        100,
        "a hint below the base delay is raised to the base"
    );
    assert_eq!(
        retry_delay_ms(retry, 1, Some(60_000)),
        1_000,
        "a hint above the cap is clipped"
    );

    // Without a hint the attempt-1 delay is the base plus jitter bounded to one
    // fifth of the base (so `[100, 120]` here), and it varies between calls.
    let mut seen = HashSet::new();
    for _ in 0..64 {
        let delay = retry_delay_ms(retry, 1, None);
        assert!(
            (100..=120).contains(&delay),
            "attempt-1 delay {delay} fell outside the jitter band [100, 120]"
        );
        seen.insert(delay);
    }
    assert!(
        seen.len() > 1,
        "consecutive attempts produced a single delay ({seen:?}); backoff is not jittered"
    );

    // Concurrent workers draw independent jitter from the shared counter.
    let barrier = Arc::new(Barrier::new(8));
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let barrier = Arc::clone(&barrier);
            thread::spawn(move || {
                barrier.wait();
                (0..16)
                    .map(|_| retry_delay_ms(retry, 1, None))
                    .collect::<Vec<u64>>()
            })
        })
        .collect();
    let distinct: HashSet<u64> = handles
        .into_iter()
        .flat_map(|handle| handle.join().expect("jitter worker must not panic"))
        .collect();
    assert!(
        distinct.len() > 1,
        "concurrent workers must not share one jitter value: {distinct:?}"
    );
}

/// When every slot is saturated, later acquisitions park and time out cleanly
/// without leaking a slot or deadlocking; a parked waiter acquires as soon as a
/// slot is released.
#[test]
fn test_slot_parking_and_timeout() {
    let semaphore = Arc::new(BoundedSemaphore::new(1));
    let held = semaphore
        .acquire_timeout(Duration::from_millis(50))
        .expect("the first acquisition takes the only slot");
    assert_eq!(semaphore.active(), 1);

    // Saturated: a subsequent acquire parks for the full timeout, then returns
    // `None` without consuming a slot.
    let started = Instant::now();
    assert!(
        semaphore
            .acquire_timeout(Duration::from_millis(60))
            .is_none(),
        "a saturated gate must time out rather than deadlock"
    );
    assert!(
        started.elapsed() >= Duration::from_millis(50),
        "the acquire must actually park until the timeout"
    );
    assert_eq!(
        semaphore.active(),
        1,
        "a timed-out acquire must not leak a slot"
    );

    // A parked waiter is woken and admitted once the slot is released.
    let parked = Arc::clone(&semaphore);
    let waiter = thread::spawn(move || {
        let permit = parked
            .acquire_timeout(Duration::from_secs(5))
            .expect("a parked waiter must acquire after release");
        assert_eq!(parked.active(), 1);
        drop(permit);
    });
    thread::sleep(Duration::from_millis(30));
    drop(held);
    waiter
        .join()
        .expect("the parked waiter must not deadlock or leak");

    assert_eq!(
        semaphore.active(),
        0,
        "all permits must be released after parking resolves"
    );
}
