//! The slots that background runs and orchestration workers share.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use windagent_orchestration_api::OrchDispatch;
use windagent_setting_api::HostSettings;
use windagent_types::{OrchDispatchId, RunId};

use crate::ledger::RunRow;

/// Which queue owns a parallel slot (observability + tests).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SlotKey {
    Run(RunId),
    Worker(OrchDispatchId),
}

#[derive(Default)]
struct SlotState {
    cap: usize,
    next_id: u64,
    holders: HashMap<u64, Option<SlotKey>>,
}

/// Shared parallel-slot counter for background runs and orchestration workers
/// (DES-ORCH-012): both queues draw from one cap (1..=6). A guard releases its
/// slot on drop and notifies the host hook so the next queued item is pumped.
pub struct ParallelSlots {
    inner: Mutex<SlotState>,
    on_release: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl ParallelSlots {
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(SlotState {
                cap: 6,
                next_id: 1,
                holders: HashMap::new(),
            }),
            on_release: Mutex::new(None),
        })
    }

    /// Sets the effective cap, clamped to 1..=6. Lowering the cap never kills
    /// running holders; it only stops granting new slots until usage drops.
    pub fn set_cap(&self, cap: usize) {
        let cap = cap.clamp(1, 6);
        if let Ok(mut inner) = self.inner.lock() {
            inner.cap = cap;
        }
    }

    #[must_use]
    pub fn cap(&self) -> usize {
        self.inner.lock().map(|inner| inner.cap).unwrap_or(1)
    }

    #[must_use]
    pub fn used(&self) -> usize {
        self.inner
            .lock()
            .map(|inner| inner.holders.len())
            .unwrap_or(0)
    }

    #[must_use]
    pub fn available(&self) -> usize {
        self.inner
            .lock()
            .map(|inner| inner.cap.saturating_sub(inner.holders.len()))
            .unwrap_or(0)
    }

    /// Grants one slot when usage is below the cap.
    #[must_use]
    pub fn try_acquire(self: &Arc<Self>) -> Option<SlotGuard> {
        let mut inner = self.inner.lock().ok()?;
        if inner.holders.len() >= inner.cap {
            return None;
        }
        let slot_id = inner.next_id;
        inner.next_id = inner.next_id.wrapping_add(1).max(1);
        inner.holders.insert(slot_id, None);
        Some(SlotGuard {
            slots: Arc::clone(self),
            slot_id,
            key: None,
        })
    }

    /// Binds a key to an acquired guard (idempotent; the latest key wins).
    pub fn bind(guard: &mut SlotGuard, key: SlotKey) {
        guard.key = Some(key.clone());
        if let Ok(mut inner) = guard.slots.inner.lock()
            && let Some(slot) = inner.holders.get_mut(&guard.slot_id)
        {
            *slot = Some(key);
        }
    }

    #[must_use]
    pub fn contains(&self, key: &SlotKey) -> bool {
        self.inner.lock().is_ok_and(|inner| {
            inner
                .holders
                .values()
                .any(|holder| holder.as_ref() == Some(key))
        })
    }

    /// Workers that hold a slot now.
    #[must_use]
    pub fn workers(&self) -> Vec<OrchDispatchId> {
        self.inner
            .lock()
            .map(|inner| {
                let keys = inner.holders.values().flatten();
                keys.filter_map(|key| match key {
                    SlotKey::Worker(id) => Some(id.clone()),
                    SlotKey::Run(_) => None,
                })
                .collect()
            })
            .unwrap_or_default()
    }

    /// Installs the host hook invoked (outside the slot lock) whenever a bound
    /// guard is dropped, i.e. when a slot is freed.
    pub fn set_on_release(&self, hook: Arc<dyn Fn() + Send + Sync>) {
        if let Ok(mut slot) = self.on_release.lock() {
            *slot = Some(hook);
        }
    }
}

/// RAII slot guard: dropping it frees the slot (including panic/cancel paths).
pub struct SlotGuard {
    slots: Arc<ParallelSlots>,
    slot_id: u64,
    key: Option<SlotKey>,
}

impl SlotGuard {
    #[must_use]
    pub fn key(&self) -> Option<&SlotKey> {
        self.key.as_ref()
    }
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        if let Ok(mut inner) = self.slots.inner.lock() {
            inner.holders.remove(&self.slot_id);
        }
        // Unbound guards (e.g. a claim that lost a race) free nothing, so they
        // do not wake the pump.
        if self.key.is_some()
            && let Ok(hook) = self.slots.on_release.lock()
            && let Some(hook) = hook.as_ref()
        {
            hook();
        }
    }
}

/// Effective shared parallel cap (DES-ORCH-012): the orchestration cap only
/// applies while `orchestration.enabled`; otherwise the background cap rules.
#[must_use]
pub fn effective_parallel_cap(settings: &HostSettings) -> usize {
    let background = settings
        .background
        .as_ref()
        .map_or(6, |background| background.max_parallel_runs.get());
    let company_core = settings
        .company
        .as_ref()
        .is_some_and(|company| company.enabled && company.orchestration_core);
    let cap = if settings.effective_orchestration_enabled() || company_core {
        background.min(settings.effective_orchestration_max_parallel_workers())
    } else {
        background
    };
    usize::try_from(cap.clamp(1, 6)).unwrap_or(6)
}

/// Global FIFO ordering key across the two parallel queues: lower
/// `enqueue_ms` first; equal timestamps put workers (rank 0) before background
/// runs (rank 1); `seq` (dispatch/run id) makes the order total.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ParallelKey {
    pub enqueue_ms: i64,
    pub kind_rank: u8,
    pub seq: String,
}

#[must_use]
pub fn worker_fifo_key(dispatch: &OrchDispatch) -> ParallelKey {
    ParallelKey {
        enqueue_ms: i64::try_from(dispatch.created_ms.get()).unwrap_or(i64::MAX),
        kind_rank: 0,
        seq: dispatch.id.as_str().to_string(),
    }
}

#[must_use]
pub fn run_fifo_key(run: &RunRow) -> ParallelKey {
    ParallelKey {
        enqueue_ms: run.queue_order_at_ms,
        kind_rank: 1,
        seq: run.id.as_str().to_string(),
    }
}

/// True when a pending worker enqueued at `worker_ms` goes before a queued
/// background run enqueued at `run_ms` (tie: worker first).
#[must_use]
pub fn fifo_worker_wins(worker_ms: i64, run_ms: i64) -> bool {
    worker_ms <= run_ms
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use windagent_setting_api::{BackgroundSettings, OrchestrationSettings};
    use windagent_types::SafeU64;

    use super::*;

    #[test]
    fn parallel_slots_cap_bind_release_and_release_hook() {
        let slots = ParallelSlots::new();
        let released = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&released);
        slots.set_on_release(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        slots.set_cap(2);
        assert_eq!(slots.available(), 2);
        let mut first = slots.try_acquire().expect("slot 1");
        ParallelSlots::bind(&mut first, SlotKey::Run(RunId::from("run-1")));
        assert!(slots.contains(&SlotKey::Run(RunId::from("run-1"))));
        let mut second = slots.try_acquire().expect("slot 2");
        ParallelSlots::bind(&mut second, SlotKey::Worker(OrchDispatchId::from("disp_1")));
        assert_eq!(slots.available(), 0);
        assert_eq!(slots.used(), 2);
        assert!(slots.try_acquire().is_none());
        drop(first);
        assert_eq!(slots.available(), 1);
        assert_eq!(released.load(Ordering::SeqCst), 1);
        // Lowering the cap never kills holders; it only stops new grants.
        slots.set_cap(1);
        assert_eq!(slots.used(), 1);
        assert_eq!(slots.available(), 0);
        assert!(slots.try_acquire().is_none());
        drop(second);
        assert_eq!(released.load(Ordering::SeqCst), 2);
        assert_eq!(slots.available(), 1);
        // Unbound guards free the slot without waking the pump hook.
        let unbound = slots.try_acquire().expect("slot");
        drop(unbound);
        assert_eq!(released.load(Ordering::SeqCst), 2);
        // Cap is clamped to 1..=6.
        slots.set_cap(0);
        assert_eq!(slots.cap(), 1);
        slots.set_cap(99);
        assert_eq!(slots.cap(), 6);
    }

    #[test]
    fn effective_parallel_cap_applies_orchestration_cap_only_when_enabled() {
        let mut settings: HostSettings = serde_json::from_value(serde_json::json!({
            "max_steps": 100, "command_timeout_s": 120, "deny_path_globs": [],
            "deny_command_prefixes": [], "external_agents": [], "acp_agents": [], "budgets": [], "rate_limits": []
        }))
        .expect("settings");
        settings.background = Some(BackgroundSettings {
            max_parallel_runs: SafeU64::new(4),
            ..Default::default()
        });
        assert_eq!(effective_parallel_cap(&settings), 4);
        settings.orchestration = Some(OrchestrationSettings {
            enabled: false,
            max_parallel_workers: SafeU64::new(2),
            ..Default::default()
        });
        assert_eq!(
            effective_parallel_cap(&settings),
            4,
            "disabled: background only"
        );
        settings.orchestration = Some(OrchestrationSettings {
            enabled: true,
            max_parallel_workers: SafeU64::new(2),
            ..Default::default()
        });
        assert_eq!(effective_parallel_cap(&settings), 2, "min of both caps");
        settings.orchestration = Some(OrchestrationSettings {
            enabled: true,
            max_parallel_workers: SafeU64::new(6),
            ..Default::default()
        });
        settings.background = Some(BackgroundSettings {
            max_parallel_runs: SafeU64::new(6),
            ..Default::default()
        });
        assert_eq!(effective_parallel_cap(&settings), 6);
        settings.orchestration = Some(OrchestrationSettings {
            enabled: true,
            max_parallel_workers: SafeU64::new(6),
            ..Default::default()
        });
        settings.background = None;
        assert_eq!(
            effective_parallel_cap(&settings),
            6,
            "default background cap"
        );
    }

    #[test]
    fn global_fifo_orders_by_enqueue_time_and_puts_worker_first_on_tie() {
        assert!(fifo_worker_wins(1_000, 2_000), "earlier worker wins");
        assert!(!fifo_worker_wins(2_000, 1_000), "earlier run wins");
        assert!(fifo_worker_wins(1_500, 1_500), "tie: worker first");
        let run_key = ParallelKey {
            enqueue_ms: 1_500,
            kind_rank: 1,
            seq: "run-1".to_string(),
        };
        let worker_key = ParallelKey {
            enqueue_ms: 1_500,
            kind_rank: 0,
            seq: "disp_1".to_string(),
        };
        assert!(worker_key < run_key);
        let earlier_run = ParallelKey {
            enqueue_ms: 1_499,
            kind_rank: 1,
            seq: "run-9".to_string(),
        };
        assert!(earlier_run < worker_key);
    }
}
