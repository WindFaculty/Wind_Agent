//! Commands of agents, each a stream that ends with its outcome.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures_util::StreamExt as _;
use futures_util::stream::{self, BoxStream};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use windagent_vm_api::{CommandEvent, CommandRun, OutputTail};

use crate::ports::CommandRequest;
use crate::service::VmService;

/// The runs that can still be cancelled.
#[derive(Clone, Default)]
pub(super) struct Runs(Arc<Mutex<HashMap<String, CancellationToken>>>);

/// Forgets a run when its stream ends or is dropped.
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
        let cancel = CancellationToken::new();
        self.map().insert(run.run_id.clone(), cancel.clone());
        let listed = Listed {
            runs: self.clone(),
            id: run.run_id,
        };
        // A slow reader misses old previews; only the newest counts.
        let (previews, output) = mpsc::channel::<OutputTail>(8);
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
        let outcome = async move {
            let _listed = listed;
            service
                .run_command(run.machine.as_str(), request, cancel)
                .await
                .map(CommandEvent::Done)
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
