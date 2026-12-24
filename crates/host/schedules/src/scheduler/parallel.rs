//! The global arbiter of parallel slots: which pending run or worker starts next.

use std::{
    collections::HashSet,
    path::Path,
    sync::{Arc, atomic::Ordering},
};

use serde_json::json;
use windagent_orchestration_api::{OrchDispatch, OrchIsolation, OrchMessageKind};
use windagent_types::{OrchDispatchId, SafeU64, SessionId, WorkspaceId};

use crate::scheduler::Schedules;

impl Schedules {
    /// Runs the parallel pump promptly (materialize + global FIFO slot grant)
    /// outside the 15 s loop, e.g. after `schedule/run_now`, an approvals
    /// decision or `orch_start`.
    pub fn drive_scheduler_tick(self: &Arc<Self>) {
        self.wake_queues();
    }

    /// Schedules one coalesced parallel pump pass (PH10). Safe to call from
    /// sync code (slot release hook, tool handlers); no-op without a runtime.
    pub fn wake_queues(self: &Arc<Self>) {
        if self.parallel_pump_queued.swap(true, Ordering::SeqCst) {
            return;
        }
        let state = Arc::clone(self);
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            self.parallel_pump_queued.store(false, Ordering::SeqCst);
            return;
        };
        handle.spawn(async move {
            loop {
                state.fill_parallel_slots().await;
                if !state.parallel_pump_queued.swap(false, Ordering::SeqCst) {
                    break;
                }
            }
        });
    }

    /// Global parallel-slot arbiter for background runs and orchestration
    /// workers (PH10, chốt #3): both queues compete by enqueue time
    /// (background `queue_order_at_ms`, worker `dispatch.created_ms`; ties put
    /// the worker first) under the shared cap `effective_parallel_cap`.
    pub async fn fill_parallel_slots(self: &Arc<Self>) {
        let _guard = self.schedule_lock.lock().await;
        let settings = self.settings_snapshot();
        let slots = self.scheduler.slots();
        slots.set_cap(windagent_run::effective_parallel_cap(&settings));
        let background_enabled = settings.background.clone().unwrap_or_default().enabled;
        let busy = |workspace_id: &WorkspaceId| {
            self.workspace(workspace_id)
                .is_some_and(|actor| actor.busy_for_shared())
        };
        if background_enabled && let Err(error) = self.scheduler.maintain() {
            self.log.log(
                "scheduler_tick_failed",
                json!({ "error": error.to_string() }),
            );
        }
        let orchestration_enabled = self.orchestration_runtime_enabled();
        let min_free_gb = settings.effective_orchestration_min_free_disk_gb();
        loop {
            if slots.available() == 0 {
                break;
            }
            let worker = if orchestration_enabled {
                self.next_pending_worker(min_free_gb)
            } else {
                None
            };
            let run_ms = if background_enabled {
                match self.scheduler.next_eligible_enqueue_ms(&busy) {
                    Ok(value) => value,
                    Err(error) => {
                        self.log.log(
                            "scheduler_tick_failed",
                            json!({ "error": error.to_string() }),
                        );
                        None
                    }
                }
            } else {
                None
            };
            match (worker, run_ms) {
                (None, None) => break,
                (Some((dispatch, holder)), None) => self.launch_worker_slot(dispatch, holder),
                (None, Some(_)) => {
                    if !self.claim_run_slot(&busy) {
                        break;
                    }
                }
                (Some((dispatch, holder)), Some(run_ms)) => {
                    let worker_ms = i64::try_from(dispatch.created_ms.get()).unwrap_or(i64::MAX);
                    if windagent_run::fifo_worker_wins(worker_ms, run_ms) {
                        self.launch_worker_slot(dispatch, holder);
                    } else {
                        drop(holder);
                        if !self.claim_run_slot(&busy) {
                            break;
                        }
                    }
                }
            }
        }
    }

    /// Picks the oldest `pending` worker that may start now: not already
    /// scheduled, coordinator session open, workspace free for shared
    /// isolation and enough free disk. Disk-blocked workers keep `pending`,
    /// receive one `status` mail per blocked episode and are skipped so other
    /// workspaces can still start.
    pub fn next_pending_worker(
        &self,
        min_free_disk_gb: u64,
    ) -> Option<(
        OrchDispatch,
        Option<windagent_host_sessions::sessions::ExclusiveHolderGuard>,
    )> {
        let store = &self.work;
        let pending = match store.list_pending_orch_dispatches() {
            Ok(pending) => pending,
            Err(error) => {
                self.log.log(
                    "orch_worker_queue_failed",
                    json!({ "error": error.to_string() }),
                );
                return None;
            }
        };
        let pending_ids: HashSet<OrchDispatchId> =
            pending.iter().map(|dispatch| dispatch.id.clone()).collect();
        self.orchestration_workers.retain_disk_blocked(&pending_ids);
        let threshold = windagent_host_orchestration::orchestration::limits::disk_threshold_bytes(
            min_free_disk_gb,
        );
        for dispatch in pending {
            if self.orchestration_workers.is_scheduled(&dispatch.id) {
                continue;
            }
            let Some(run) = store.get_orch_run(&dispatch.run_id).ok().flatten() else {
                continue;
            };
            let Some(coordinator) = self.session(&run.coordinator_session_id) else {
                // Coordinator session not loaded yet (host still restoring or
                // seeded rows): leave the dispatch pending.
                continue;
            };
            if coordinator
                .config()
                .max_workers
                .is_some_and(|limit| self.running_workers_of(coordinator.session.id()) >= limit)
            {
                continue;
            }
            // PH10 waiting rule: a shared worker keeps the exclusive
            // workspace claim while waiting (holder stays set), but yields
            // the write lock. Only the shared helper of the worker holding
            // that claim may start while it is held; the helper waits for the
            // write lock in the runner. A top-level shared worker starts only
            // when the workspace is free and takes the claim itself.
            let mut shared_holder_needed = false;
            if dispatch.worker.isolation == OrchIsolation::Shared {
                let Some(actor) = self.workspace(&coordinator.workspace_id) else {
                    continue;
                };
                if actor.busy_turn().is_some() {
                    continue;
                }
                match actor.exclusive_holder_owner() {
                    Some(owner) => {
                        let owned_by_ancestor = owner
                            .strip_prefix("worker:")
                            .map(OrchDispatchId::from)
                            .is_some_and(|ancestor| {
                                self.orchestration_workers
                                    .has_ancestor(&dispatch.id, &ancestor)
                            });
                        if !owned_by_ancestor {
                            continue;
                        }
                    }
                    None => shared_holder_needed = true,
                }
            }
            if min_free_disk_gb > 0 {
                let workspace_root = coordinator.session.workspace().display_root().to_path_buf();
                let free =
                    windagent_host_orchestration::orchestration::limits::worker_free_disk_bytes(
                        self,
                        &workspace_root,
                    );
                if !free.is_some_and(|bytes| bytes >= threshold) {
                    self.report_disk_blocked(
                        &dispatch,
                        free,
                        threshold,
                        min_free_disk_gb,
                        &workspace_root,
                    );
                    continue;
                }
            }
            if self.orchestration_workers.clear_disk_blocked(&dispatch.id) {
                self.log.log(
                    "orch_worker_disk_ok",
                    json!({ "dispatch_id": dispatch.id.as_str() }),
                );
            }
            let holder = if shared_holder_needed {
                self.workspace(&coordinator.workspace_id)
                    .map(|actor| actor.acquire_exclusive_holder(format!("worker:{}", dispatch.id)))
            } else {
                None
            };
            return Some((dispatch, holder));
        }
        None
    }

    /// Workers of every run this session coordinates that hold a slot.
    pub fn running_workers_of(&self, coordinator: &SessionId) -> u32 {
        let store = &self.work;
        let of_session = |id: &OrchDispatchId| {
            let dispatch = store.get_orch_dispatch(id).ok().flatten()?;
            let run = store.get_orch_run(&dispatch.run_id).ok().flatten()?;
            (run.coordinator_session_id == *coordinator).then_some(())
        };
        let workers = self.scheduler.slots().workers();
        let count = workers.iter().filter_map(of_session).count();
        u32::try_from(count).unwrap_or(u32::MAX)
    }

    pub fn report_disk_blocked(
        &self,
        dispatch: &OrchDispatch,
        free: Option<u64>,
        threshold: u64,
        min_free_disk_gb: u64,
        workspace_root: &Path,
    ) {
        if !self.orchestration_workers.mark_disk_blocked(&dispatch.id) {
            return;
        }
        self.log.log(
            "orch_worker_disk_blocked",
            json!({
                "dispatch_id": dispatch.id.as_str(),
                "task_id": dispatch.task_id.as_str(),
                "free_bytes": free,
                "threshold_bytes": threshold,
            }),
        );
        if free.is_none() {
            self.log.log(
                "worker_disk_probe_failed",
                json!({ "dispatch_id": dispatch.id.as_str() }),
            );
        }
        let free_text = free.map_or_else(
            || "unknown (probe failed)".to_string(),
            |bytes| format!("{:.1}", bytes as f64 / (1024.0 * 1024.0 * 1024.0)),
        );
        let probe = format!(
            "{}, {}",
            self.profile_root.root().display(),
            workspace_root.display()
        );
        let draft = windagent_host_orchestration::orchestration::mailbox::SendMessage {
            run_id: dispatch.run_id.clone(),
            from: "system".to_string(),
            sender_dispatch_id: Some(dispatch.id.clone()),
            to: format!("run:{}", dispatch.run_id.as_str()),
            kind: OrchMessageKind::Status,
            subject: "worker waiting for free disk".to_string(),
            body: format!(
                "dispatch {} for task {} stays pending: free disk {} GB < threshold {} GB \
                 (probe: {}). It will start automatically when disk space is available; \
                 no retry is needed.",
                dispatch.id, dispatch.task_id, free_text, min_free_disk_gb, probe
            ),
            thread_id: None,
        };
        match windagent_host_orchestration::orchestration::mailbox::send_message(
            &self.work,
            &draft,
            &windagent_host_orchestration::orchestration::mailbox::SendOptions::default(),
            SafeU64::new(u64::try_from(windagent_clock::now_ms().max(0)).unwrap_or(0)),
        ) {
            Ok(message) => self.orchestration_wake.notify_message(&message),
            Err(error) => self.log.log(
                "orch_worker_disk_mail_failed",
                json!({
                    "dispatch_id": dispatch.id.as_str(),
                    "error": error.to_string(),
                }),
            ),
        }
    }

    pub fn launch_worker_slot(
        self: &Arc<Self>,
        dispatch: OrchDispatch,
        holder: Option<windagent_host_sessions::sessions::ExclusiveHolderGuard>,
    ) {
        let dispatch_id = dispatch.id.clone();
        if !self.orchestration_workers.try_reserve(&dispatch_id) {
            drop(holder);
            return;
        }
        let parent = self.orchestration_workers.parent_of(&dispatch_id);
        let slots = self.scheduler.slots();
        let Some(mut guard) = slots.try_acquire() else {
            drop(holder);
            self.orchestration_workers.release_scheduled(&dispatch_id);
            return;
        };
        windagent_run::ParallelSlots::bind(
            &mut guard,
            windagent_run::SlotKey::Worker(dispatch_id.clone()),
        );
        self.orchestration_workers.clear_disk_blocked(&dispatch_id);
        let state = Arc::clone(self);
        tokio::spawn(async move {
            windagent_host_orchestration::orchestration::workers::launch_reserved(
                &state,
                dispatch_id,
                parent,
                guard,
                holder,
            )
            .await;
        });
    }

    pub fn claim_run_slot(&self, workspace_busy: &(dyn Fn(&WorkspaceId) -> bool + Sync)) -> bool {
        let slots = self.scheduler.slots();
        let Some(mut guard) = slots.try_acquire() else {
            return false;
        };
        match self.scheduler.claim_next(workspace_busy) {
            Ok(Some(claimed)) => {
                let run_id = claimed.run.id.clone();
                windagent_run::ParallelSlots::bind(&mut guard, windagent_run::SlotKey::Run(run_id));
                self.scheduler.spawn_executor(claimed, Some(guard));
                true
            }
            Ok(None) => false,
            Err(error) => {
                self.log.log(
                    "scheduler_tick_failed",
                    json!({ "error": error.to_string() }),
                );
                false
            }
        }
    }
}
