//! Worker-side mechanics around one provider attempt: the bounded channel the
//! adapter streams into, and the permit reaper that holds a concurrency slot
//! until a detached worker has really stopped.
//!
//! Split out of `attempt.rs`. Neither is part of the attempt's timeout logic,
//! and both are about the worker thread's lifetime rather than the request's.

use super::limits::Permit;
use crate::domain::{CancelToken, ModelStreamEvent, ProviderError};
use crate::ports::{SinkOutcome, StreamSink};
use std::sync::mpsc::{SyncSender, TrySendError};
use std::thread::JoinHandle;
use std::time::Duration;

/// Bounded adapter -> gateway channel. `try_send` with a short retry loop gives
/// explicit backpressure without blocking cancellation.
pub(crate) struct ChannelSink {
    pub(crate) tx: SyncSender<ModelStreamEvent>,
    pub(crate) cancel: CancelToken,
}

impl ChannelSink {
    fn send(&self, event: ModelStreamEvent) -> SinkOutcome {
        loop {
            if self.cancel.is_cancelled() {
                return SinkOutcome::Stop;
            }
            match self.tx.try_send(event.clone()) {
                Ok(()) => return SinkOutcome::Continue,
                Err(TrySendError::Full(_)) => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(TrySendError::Disconnected(_)) => return SinkOutcome::Stop,
            }
        }
    }

    pub(crate) fn send_terminal_error(&self, error: ProviderError) {
        let event = ModelStreamEvent::Error { error };
        loop {
            // Same cancel check as `send`: on a full channel the retry loop
            // would otherwise spin for the whole grace window on a worker whose
            // request nobody is waiting for any more.
            if self.cancel.is_cancelled() {
                return;
            }
            match self.tx.try_send(event.clone()) {
                Ok(()) => return,
                Err(TrySendError::Full(_)) => std::thread::sleep(Duration::from_millis(2)),
                Err(TrySendError::Disconnected(_)) => return,
            }
        }
    }
}

impl StreamSink for ChannelSink {
    fn emit(&mut self, event: ModelStreamEvent) -> Result<SinkOutcome, ProviderError> {
        Ok(self.send(event))
    }
}

/// Retains the concurrency permit until every detached provider worker has
/// actually terminated. Without this, a worker that ignores cancellation past
/// the join grace window would release its slot while still running, letting
/// repeated requests accumulate live provider workers beyond
/// `max_concurrent_requests`.
pub(crate) struct PermitReaper {
    permit: Option<Permit>,
    workers: Vec<JoinHandle<Result<(), ProviderError>>>,
}

impl PermitReaper {
    pub(crate) fn new(permit: Permit) -> Self {
        Self {
            permit: Some(permit),
            workers: Vec::new(),
        }
    }

    pub(crate) fn detach(&mut self, worker: JoinHandle<Result<(), ProviderError>>) {
        self.workers.push(worker);
    }
}

impl Drop for PermitReaper {
    fn drop(&mut self) {
        if self.workers.is_empty() {
            return;
        }
        let permit = self.permit.take();
        let workers = std::mem::take(&mut self.workers);
        let spawned = std::thread::Builder::new()
            .name("wind-provider-reaper".to_string())
            .spawn(move || {
                for worker in workers {
                    let _ = worker.join();
                }
                drop(permit);
            });
        if let Err(error) = spawned {
            // Spawn failure is effectively resource exhaustion; log loudly.
            // The permit is dropped with the failed closure, the only path
            // where the slot can be returned before the worker terminated.
            tracing::error!(
                component = "wind-model",
                event = "provider.reaper_spawn_failed",
                error = %error,
                "cannot spawn provider worker reaper; concurrency slot may be released early"
            );
        }
    }
}
