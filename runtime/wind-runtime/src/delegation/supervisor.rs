//! The lease heartbeat supervisor (WA04 M3).
//!
//! # Why this is a separate thread and not a step in the turn
//!
//! Inngest documents `INNGEST_CONNECT_ISOLATE_EXECUTION` for exactly this: a
//! heartbeat that shares a thread with the agent loop is a heartbeat whose
//! cadence is the slowest blocking `read()` in the turn. A provider that accepts
//! a request and then holds it for ninety seconds - which is exactly the
//! workload a sub-agent exists to run - would blow the lease TTL under precisely
//! the workloads that matter, and the worker would be fenced by its own model
//! call. The supervisor therefore owns a thread of its own and shares nothing
//! with the task but the lease identity.
//!
//! The wait is [`std::thread::park_timeout`] plus an explicit
//! [`std::thread::Thread::unpark`] on stop, copied from
//! `control/execution.rs:208-253`. `sleep` is the wrong primitive twice over: it
//! cannot be woken early, so shutdown pays a full interval, and it invites
//! "just add a little slack" edits that quietly make the renewal drift later
//! than the deadline it exists to meet.
//!
//! Nothing here decides anything. The renewal is a closure; the supervisor only
//! decides *when* to call it and *when to stop calling it*, and a refusal from
//! the closure stops the loop rather than being retried into a storm.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle, ThreadId};
use std::time::Duration;

/// What one renewal attempt produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenewOutcome {
    /// The lease was extended.
    Renewed,
    /// The lease is no longer ours: a takeover, a cancellation or an expiry
    /// already won. The holder must stop, exactly like Kubernetes'
    /// `OnStoppedLeading`.
    Lost(String),
    /// The renewal itself failed (storage down, writer shut down). Distinguished
    /// from `Lost` because a storage fault is an operator problem and a lost
    /// lease is a scheduling event; both stop the loop.
    Failed(String),
}

impl RenewOutcome {
    pub fn is_renewed(&self) -> bool {
        matches!(self, RenewOutcome::Renewed)
    }
}

/// What the supervisor thread did, for the receipts and for tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeartbeatReport {
    /// Successful renewals. Zero on a thread that never woke up in time.
    pub renewals: u64,
    /// The thread the renewals ran on.
    ///
    /// Reported, not merely assumed: mechanism 2 of this milestone is the
    /// property that the heartbeat is NOT on the worker's thread, and a
    /// property you cannot read back is a property you have not tested.
    pub thread: ThreadId,
    /// Set when the loop stopped because a renewal was refused.
    pub stopped_because: Option<String>,
    /// The last observed clock value the loop used.
    pub last_observed_ms: u64,
}

/// A running heartbeat. Dropping it without [`LeaseSupervisor::stop`] detaches
/// the thread, so `stop` is the only supported way to end one.
pub struct LeaseSupervisor {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<HeartbeatReport>,
}

impl LeaseSupervisor {
    /// Start the supervisor.
    ///
    /// `clock` is the caller's observed clock, not a reading the worker reports
    /// about itself: `LeaseTable::renew` measures validity from the moment the
    /// scheduler saw the beat, and a fast worker clock would fence a healthy
    /// worker (see `lease.rs:170-183`).
    pub fn spawn<C, F>(
        thread_name: String,
        interval: Duration,
        clock: C,
        renew: F,
    ) -> std::io::Result<Self>
    where
        C: Fn() -> u64 + Send + Sync + 'static,
        F: Fn(u64) -> RenewOutcome + Send + 'static,
    {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let handle = thread::Builder::new().name(thread_name).spawn(move || {
            let mut renewals = 0_u64;
            let mut last_observed_ms = 0_u64;
            let mut stopped_because = None;
            while !flag.load(Ordering::SeqCst) {
                // Parked, not slept: `stop` unparks this immediately, so a
                // worker that finishes does not pay the remaining interval
                // before its terminal commit can even start.
                thread::park_timeout(interval);
                if flag.load(Ordering::SeqCst) {
                    break;
                }
                last_observed_ms = clock();
                match renew(last_observed_ms) {
                    RenewOutcome::Renewed => renewals += 1,
                    RenewOutcome::Lost(reason) | RenewOutcome::Failed(reason) => {
                        stopped_because = Some(reason);
                        break;
                    }
                }
            }
            HeartbeatReport {
                renewals,
                thread: thread::current().id(),
                stopped_because,
                last_observed_ms,
            }
        })?;
        Ok(Self { stop, handle })
    }

    /// Stop the loop, wake it now, and join it. Returns what it did.
    pub fn stop(self) -> HeartbeatReport {
        self.stop.store(true, Ordering::SeqCst);
        let thread = self.handle.thread().id();
        self.handle.thread().unpark();
        self.handle.join().unwrap_or_else(|_| HeartbeatReport {
            // A panicking supervisor reported nothing. Returning a zeroed
            // report keeps the caller's shape total; the caller is expected to
            // log it, which is exactly what `run_execution_worker` does at
            // `execution.rs:351-358`.
            renewals: 0,
            thread,
            stopped_because: Some("heartbeat thread panicked".to_string()),
            last_observed_ms: 0,
        })
    }
}
