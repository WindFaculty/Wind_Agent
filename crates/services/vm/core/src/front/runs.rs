//! Commands of agents, each a stream that ends with its outcome.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures_util::StreamExt as _;
use futures_util::future::BoxFuture;
use futures_util::stream::{self, BoxStream};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use windagent_vm_api::{CommandEvent, CommandOutcome, CommandRun, OutputTail};

use crate::ports::CommandRequest;
use crate::service::VmService;

/// The runs that can still be cancelled.
#[derive(Clone, Default)]
pub(super) struct Runs(Arc<Mutex<HashMap<String, CancellationToken>>>);

/// Forgets a run when its task finishes.
struct Listed {
    runs: Runs,
    id: String,
}

impl Drop for Listed {
    fn drop(&mut self) {
        self.runs.map().remove(&self.id);
    }
}

impl Runs {
    fn map(&self) -> MutexGuard<'_, HashMap<String, CancellationToken>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn cancel(&self, run_id: &str) {
        if let Some(cancel) = self.map().get(run_id) {
            cancel.cancel();
        }
    }

    pub(super) fn start(
        &self,
        service: Arc<VmService>,
        run: CommandRun,
    ) -> BoxStream<'static, Result<CommandEvent, String>> {
        self.spawn_run(run.run_id, move |previews, cancel| {
            let request = CommandRequest {
                turn_id: run.turn_id,
                command: run.command,
                cwd_host: run.cwd_host,
                timeout: run.timeout,
                session_id: run.session_id,
                tool_call_id: run.tool_call_id,
                progress: Some(Arc::new(move |tail| {
                    let _ = previews.try_send(tail);
                })),
            };
            Box::pin(async move {
                service
                    .run_command(run.machine.as_str(), request, cancel)
                    .await
            })
        })
    }

    fn spawn_run<F>(
        &self,
        run_id: String,
        runner: F,
    ) -> BoxStream<'static, Result<CommandEvent, String>>
    where
        F: FnOnce(
                mpsc::Sender<OutputTail>,
                CancellationToken,
            ) -> BoxFuture<'static, Result<CommandOutcome, String>>
            + Send
            + 'static,
    {
        let cancel = CancellationToken::new();
        self.map().insert(run_id.clone(), cancel.clone());
        let listed = Listed {
            runs: self.clone(),
            id: run_id,
        };
        // A slow reader misses old previews; only the newest counts.
        let (previews, output) = mpsc::channel::<OutputTail>(8);
        let (done_tx, done_rx) = oneshot::channel();
        // Run on a detached task so dropping the stream cannot release the VM
        // lock early or cut short post-command sync.
        tokio::spawn(async move {
            let result = runner(previews, cancel).await.map(CommandEvent::Done);
            drop(listed);
            let _ = done_tx.send(result);
        });
        let outcome = async move {
            match done_rx.await {
                Ok(event) => event,
                Err(_) => Err("tác vụ chạy lệnh trong máy ảo đã dừng bất ngờ".to_string()),
            }
        };
        // The outcome comes last: the previews end with the command.
        let previews = stream::unfold(output, |mut output| async move {
            Some((Ok(CommandEvent::Output(output.recv().await?)), output))
        });
        stream::select(previews, stream::once(outcome))
            .scan(false, |ended, event| {
                let after = *ended;
                *ended |= !matches!(event, Ok(CommandEvent::Output(_)));
                std::future::ready((!after).then_some(event))
            })
            .boxed()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use tokio::sync::{Mutex as AsyncMutex, Notify};

    use super::*;

    fn empty_outcome(cancelled: bool) -> CommandOutcome {
        CommandOutcome {
            sync_note: None,
            exit_code: (!cancelled).then_some(0),
            stdout: Vec::new(),
            stderr: Vec::new(),
            truncated: false,
            timed_out: false,
            cancelled,
            user_cancelled: false,
            rejected: false,
            duration: Duration::ZERO,
        }
    }

    #[tokio::test]
    async fn dropping_stream_keeps_task_holding_lock_until_finished() {
        let runs = Runs::default();
        let vm_lock = Arc::new(AsyncMutex::new(()));
        let started = Arc::new(Notify::new());
        let gate = Arc::new(Notify::new());
        let finished = Arc::new(AtomicBool::new(false));
        let done = Arc::new(Notify::new());

        let lock = Arc::clone(&vm_lock);
        let started_tx = Arc::clone(&started);
        let gate_rx = Arc::clone(&gate);
        let finished_flag = Arc::clone(&finished);
        let done_tx = Arc::clone(&done);

        let stream = runs.spawn_run("run-drop".to_string(), move |_previews, _cancel| {
            Box::pin(async move {
                let _guard = lock.lock().await;
                started_tx.notify_one();
                gate_rx.notified().await;
                finished_flag.store(true, Ordering::SeqCst);
                drop(_guard);
                done_tx.notify_one();
                Ok(empty_outcome(false))
            })
        });

        started.notified().await;
        // Dropping the stream must not cancel the task or release the lock.
        drop(stream);
        tokio::task::yield_now().await;
        assert!(vm_lock.try_lock().is_err(), "VM lock must stay held");
        assert!(!finished.load(Ordering::SeqCst));

        gate.notify_one();
        tokio::time::timeout(Duration::from_secs(2), done.notified())
            .await
            .expect("detached task must finish");
        assert!(finished.load(Ordering::SeqCst));
        assert!(vm_lock.try_lock().is_ok(), "VM lock released after finish");
    }

    #[tokio::test]
    async fn cancel_run_cancels_active_task_and_delivers_outcome() {
        let runs = Runs::default();
        let started = Arc::new(Notify::new());
        let started_tx = Arc::clone(&started);

        let mut stream = runs.spawn_run("run-cancel".to_string(), move |_previews, cancel| {
            Box::pin(async move {
                started_tx.notify_one();
                cancel.cancelled().await;
                Ok(empty_outcome(true))
            })
        });

        started.notified().await;
        runs.cancel("run-cancel");
        let event = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("outcome must arrive")
            .expect("stream must yield outcome")
            .expect("outcome ok");
        assert_eq!(event, CommandEvent::Done(empty_outcome(true)));
        assert!(stream.next().await.is_none());
        assert!(runs.map().is_empty());
    }
}
