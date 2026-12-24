//! What scheduled work, triggers and the company need on top of orchestration.

use std::ops::Deref;
use std::sync::{Arc, Weak, atomic::AtomicBool};

use futures_util::future::BoxFuture;

use crate::base::notify::Notifier;
use crate::orchestration::Orchestrator;
use crate::runs::SlotPump;

pub struct Schedules {
    pub(crate) layer: Arc<Orchestrator>,
    pub scheduler: Arc<super::Scheduler>,
    pub background_executor: Arc<super::executor::BackgroundExecutor>,
    /// GitHub poll loop and local loopback webhook listener (PH20).
    pub triggers: Arc<super::trigger::TriggerService>,
    /// Serializes attempt finalization with manager rollback and cancellation.
    pub(crate) run_mutation_lock: tokio::sync::Mutex<()>,
    /// Serializes the global parallel-slot arbiter (PH10).
    pub(crate) schedule_lock: tokio::sync::Mutex<()>,
    /// True while a parallel pump task is scheduled/running (coalesces events).
    pub(crate) parallel_pump_queued: AtomicBool,
    /// Serializes company coordinator creation / migration-related work.
    pub company_lock: tokio::sync::Mutex<()>,
}

impl Deref for Schedules {
    type Target = Arc<Orchestrator>;

    fn deref(&self) -> &Arc<Orchestrator> {
        &self.layer
    }
}

impl Schedules {
    /// Fills in what the layers below left open for this one.
    pub(crate) fn plug_in(self: &Arc<Self>) {
        let _ = self.pump.set(Arc::new(QueuePump(Arc::downgrade(self))));
        let _ = self
            .company
            .set(Arc::new(super::company_orch::WorkerTasks(Arc::downgrade(
                self,
            ))));
        // PH10: a freed parallel slot (bound SlotGuard dropped) wakes the
        // global pump to refill the shared cap.
        let host = Arc::downgrade(self);
        self.slots.set_on_release(Arc::new(move || {
            if let Some(state) = host.upgrade() {
                state.wake_queues();
            }
        }));
    }

    pub fn attach_notifier(&self, notifier: Notifier) {
        self.scheduler.attach_notifier(notifier.clone());
        self.set_notifier(notifier);
    }
}

struct QueuePump(Weak<Schedules>);

impl SlotPump for QueuePump {
    fn wake(&self) {
        if let Some(state) = self.0.upgrade() {
            state.wake_queues();
        }
    }

    fn fill(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if let Some(state) = self.0.upgrade() {
                state.fill_parallel_slots().await;
            }
        })
    }
}
