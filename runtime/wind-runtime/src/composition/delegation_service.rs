//! `DelegationService`: the one place sub-agent delegation is wired into the
//! composition root.
//!
//! Before this existed every piece of WA04 was a library nothing called.
//! `DelegationRuntime::open` took an `Arc<WindRuntime>`, so it could not be
//! built inside `RuntimeCore`; the plan is per-request, and there is no plan at
//! process start. The service is the answer to both:
//!
//! * it is constructed in `WindRuntime::open` **after** the storage, tooling and
//!   model layers exist, and it runs the startup recovery pass there and then;
//! * it owns the live [`DelegationRuntime`]s, one per session, and the driver
//!   thread that pumps them.
//!
//! # Why `recover()` cannot be called at the wrong moment
//!
//! Recovery requeues every task that held a lease and releases every lease, which
//! fences every live worker. The ordering that makes it safe is structural, not
//! a comment:
//!
//! ```text
//! WindRuntime::open
//!   -> DelegationService::open        <- recovery runs HERE, once
//!   -> RuntimeCore { delegation }      <- only now can a runtime exist
//!   -> return Arc<WindRuntime>        <- only now can AgentFacade::delegate run
//! ```
//!
//! A `DelegationRuntime` needs an `Arc<WindRuntime>`, and an `Arc<WindRuntime>`
//! only exists after `open` returns. So no worker thread can exist while recovery
//! runs, and the "recover while workers are live" bug is unrepresentable rather
//! than merely discouraged. `DelegationRuntime::recover` still exists for a
//! caller that wants it and refuses while any worker of that runtime is live.
//!
//! # The driver thread
//!
//! One named thread, one `Arc<AtomicBool>` stop flag, exactly like
//! `ExecutionCancels` / `spawn_execution_worker` use for control executions, and
//! for the same reason: a sub-agent outlives the IPC request that created it, and
//! killing the client must not stop it. It sleeps only when a tick proved it did
//! nothing (`PumpReport::did_work`), which is Airflow's
//! `scheduler_idle_sleep_time` shape.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use wind_adapters::persistence::{DelegationRecovery, DelegationRecoveryReport};
use wind_agent::scheduler::IDLE_SLEEP_MS;
use wind_kernel::{SessionId, Timestamp};

use crate::composition::health::RuntimeHealth;
use crate::delegation::{
    DelegationConfig, DelegationError, DelegationPlan, DelegationRuntime, DRIVER_THREAD_NAME,
};
use crate::WindRuntime;

/// Every live delegation runtime of this process, plus the startup recovery
/// report and the driver loop that pumps them.
pub(crate) struct DelegationService {
    health: Arc<RuntimeHealth>,
    /// One runtime per session. A session's plan is fixed for its lifetime; a
    /// second `open` for the same session is a caller bug and is refused rather
    /// than silently replacing the runtimes of workers that are mid-turn.
    live: Mutex<BTreeMap<SessionId, Arc<DelegationRuntime>>>,
    /// Taken in the constructor, once. `None` means recovery failed; the reason
    /// is in [`DelegationService::recovery_error`] and health is degraded.
    recovery: Option<DelegationRecoveryReport>,
    recovery_error: Option<String>,
    stop: Arc<AtomicBool>,
    driver: Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for DelegationService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DelegationService")
            .field(
                "live",
                &self.live.lock().map(|live| live.len()).unwrap_or(0),
            )
            .field("recovery", &self.recovery)
            .field("recovery_error", &self.recovery_error)
            .finish_non_exhaustive()
    }
}

impl DelegationService {
    /// Open the service and run the startup recovery pass.
    ///
    /// A recovery failure does **not** take the runtime down. It is not a fatal
    /// reason: the delegation tables are additive, a failure here leaves the
    /// durable rows exactly as they were, and everything else in WindRuntime
    /// (chat turns, the coding loop, control executions) is unaffected. The
    /// honest answer is DEGRADED with a reason, which is what
    /// `RuntimeHealth` already exists for — the same choice
    /// `WorkspaceIntelligence::open` makes one layer up. The rows recovery would
    /// have requeued stay leased, so a later restart tries again rather than this
    /// process inventing a recovery it could not perform.
    pub(crate) fn open(
        storage: Arc<wind_platform::database::Storage>,
        health: Arc<RuntimeHealth>,
    ) -> Self {
        let dispatch_at_ms = now_ms();
        let attempt = storage
            .commit(move |tx| DelegationRecovery.recover(tx, dispatch_at_ms, Timestamp::now_utc()));
        let (recovery, recovery_error) = match attempt {
            Ok(report) => {
                if !report.interrupted.is_empty() || !report.requeued.is_empty() {
                    tracing::warn!(
                        component = "wind-runtime",
                        event = "delegation.recovered",
                        interrupted = report.interrupted.len() as u64,
                        requeued = report.requeued.len() as u64,
                        scheduler_epoch = report.scheduler_epoch,
                        "delegation startup recovery requeued leased tasks; the next \
                         incarnation dispatches them at a new generation"
                    );
                }
                (Some(report), None)
            }
            Err(error) => {
                let reason = format!("delegation startup recovery failed: {error}");
                health.mark_degraded(reason.clone());
                tracing::error!(
                    component = "wind-runtime",
                    event = "delegation.recovery_failed",
                    error = %error,
                    "delegation tasks that held a lease stay leased; delegation is \
                     unavailable until a restart retries"
                );
                (None, Some(reason))
            }
        };
        Self {
            health,
            live: Mutex::new(BTreeMap::new()),
            recovery,
            recovery_error,
            stop: Arc::new(AtomicBool::new(false)),
            driver: Mutex::new(None),
        }
    }

    /// What startup recovery did. `None` before the first open, or when it
    /// failed — the reason is in [`DelegationService::recovery_error`].
    pub(crate) fn recovery(&self) -> Option<&DelegationRecoveryReport> {
        self.recovery.as_ref()
    }

    pub(crate) fn recovery_error(&self) -> Option<&str> {
        self.recovery_error.as_deref()
    }

    /// Open a plan for a session and register it with the driver loop.
    ///
    /// `runtime` is the very `Arc<WindRuntime>` this service is reachable
    /// through, so a sub-agent turn runs against the same storage, the same tool
    /// pipeline and the same session as everything else in the process.
    pub(crate) fn open_plan(
        &self,
        runtime: Arc<WindRuntime>,
        plan: DelegationPlan,
        config: DelegationConfig,
    ) -> Result<Arc<DelegationRuntime>, DelegationError> {
        let session = plan.session_id.clone();
        if self
            .live
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains_key(&session)
        {
            return Err(DelegationError::Storage(format!(
                "session {session} already has a live delegation runtime in this process"
            )));
        }
        let delegation = DelegationRuntime::open(runtime, plan, config)?;
        self.live
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(session, Arc::clone(&delegation));
        Ok(delegation)
    }

    /// The live runtime for a session, if one was opened.
    pub(crate) fn runtime_for(&self, session: &SessionId) -> Option<Arc<DelegationRuntime>> {
        self.live
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(session)
            .cloned()
    }

    /// Every live runtime, for the driver loop.
    fn snapshot(&self) -> Vec<Arc<DelegationRuntime>> {
        self.live
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .cloned()
            .collect()
    }

    /// Start the driver loop. Idempotent: a second call is a no-op, because two
    /// loops over one scheduler would be the split brain this design exists to
    /// avoid.
    pub(crate) fn start_driver_loop(self: &Arc<Self>) -> std::io::Result<()> {
        let mut driver = self.driver.lock().unwrap_or_else(|p| p.into_inner());
        if driver.is_some() {
            return Ok(());
        }
        // ponytail: the thread holds an `Arc` to the service that holds its
        // `JoinHandle`, so the pair never drops. That is deliberate for a
        // process-lifetime composition-root service and matches
        // `DelegationCore`'s `Arc<WindRuntime>`; it costs one leaked handle, not
        // a live lock.
        let service = Arc::clone(self);
        let handle = std::thread::Builder::new()
            .name(DRIVER_THREAD_NAME.to_string())
            .spawn(move || service.drive())?;
        *driver = Some(handle);
        Ok(())
    }

    /// Stop the driver loop and wait for the tick in flight to finish.
    ///
    /// The wait is bounded by one pump: a pump takes the scheduler lock, drains
    /// at most `INBOX_BATCH` inbox rows and starts at most a pool's worth of
    /// worker threads. It never waits for a worker, so a long sub-agent turn
    /// does not hold shutdown.
    pub(crate) fn stop_driver_loop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        let handle = self.driver.lock().unwrap_or_else(|p| p.into_inner()).take();
        if let Some(handle) = handle {
            handle.thread().unpark();
            if handle.join().is_err() {
                tracing::error!(
                    component = "wind-runtime",
                    event = "delegation.driver_panicked",
                    "the delegation driver thread panicked; its scheduler state is lost"
                );
            }
        }
    }

    /// `reap -> drain inbox -> self-fence -> dispatch`, once per live runtime,
    /// forever. [`DelegationRuntime::pump`] is one tick; this is the loop.
    fn drive(self: Arc<Self>) {
        let idle = Duration::from_millis(IDLE_SLEEP_MS);
        while !self.stop.load(Ordering::SeqCst) {
            let mut worked = false;
            for delegation in self.snapshot() {
                match delegation.pump(delegation.now_ms()) {
                    Ok(report) => worked |= report.did_work(),
                    Err(error) => {
                        // A pump that cannot read its own inbox or storage is an
                        // operator problem, and the loop keeps running: stopping
                        // would make one bad row permanent.
                        self.health.mark_degraded(format!(
                            "delegation pump for {} failed: {error}",
                            delegation.now_ms()
                        ));
                        tracing::error!(
                            component = "wind-runtime",
                            event = "delegation.pump_failed",
                            error = %error,
                            "a delegation tick failed; the runtime is degraded and the \
                             loop keeps draining the rest"
                        );
                    }
                }
            }
            if !worked {
                // Parked, not slept, so `stop_driver_loop` returns immediately
                // instead of paying the remaining interval.
                std::thread::park_timeout(idle);
            }
        }
        tracing::info!(
            component = "wind-runtime",
            event = "delegation.driver_stopped",
            "the delegation driver loop stopped"
        );
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}
