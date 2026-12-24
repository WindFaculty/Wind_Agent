//! The agent loop (DES-G3-030): model call, streaming, tools and policy.

mod execute;
mod model;
mod response;
mod state;
mod step;
mod stream;
pub(crate) mod summary;
mod text;
mod tools;
pub mod types;
pub(crate) mod untrusted;

use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;
use windagent_gateway::ModelGateway;
use windagent_platform::trace;
use windagent_protocol::v3::{TurnId, TurnState};

use crate::session::{Session, SessionError};
use crate::turn::TurnOutcome;

use model::call_model;
use response::handle_response;
use state::{TurnState as LoopState, TurnStep};
use step::{build_request, enter_step, prepare};
use tools::run_tools;
use types::{DriveWait, LoopEnd};

const MAX_PARALLEL_READS: usize = 4;
const INLINE_TOOL_LIMIT: usize = 16 * 1024;
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);
const STREAM_RETRY_ATTEMPT_MAX_DELAY: Duration = Duration::from_secs(120);
const MAX_CONSECUTIVE_EMPTY_NUDGES: usize = 3;
const CONTINUE_NUDGE_TEXT: &str = "Your last reply was empty or cut off. Continue the task: call a tool or give your final answer.";
/// M4 P4.3 (A2 §3.8 qua P2.5): bare-text final answer đầu tiên ở Autonomous
/// được nhắc đúng một lần để gọi `submit`; sau đó finish gate thường áp dụng.
const SUBMIT_NUDGE_TEXT: &str = "Submit gate (autonomous): finish with the `submit` tool instead of a bare-text reply. Call submit with `summary`, one `checklist` entry per spec row (S1, ...), `known_failures` (exact commands of failing/masked/unrun checks after your last edit; empty claims none) and `diff_reviewed` (true only after you ran `git diff` post-edit and read it). A rejection names every problem and does not finish the turn; fix it and submit again.";

/// Marker in the turn error when a background run's per-run turn cap stops
/// the loop (DES-G5-309); the host executor maps it to the run stop reason.
pub const BACKGROUND_TURN_CAP_MARKER: &str = "per-run turn cap exceeded";
/// Marker in the turn error when a background run's per-run token cap stops
/// the loop (DES-G5-309).
pub const BACKGROUND_TOKEN_CAP_MARKER: &str = "per-run token cap exceeded";

impl Session {
    /// Runs one turn to its terminal state. The gateway is shared so the loop
    /// can start a background summary without blocking.
    pub async fn run_turn<G>(
        self: &Arc<Self>,
        turn_id: &TurnId,
        gateway: Arc<G>,
    ) -> Result<TurnOutcome, SessionError>
    where
        G: ModelGateway + Send + Sync + 'static,
    {
        let span = trace::span("turn", "turn");
        let outcome = span.scope(self.run_turn_spanned(turn_id, gateway)).await;
        span.finish(matches!(&outcome, Ok(o) if o.state == TurnState::Completed));
        outcome
    }

    async fn run_turn_spanned<G>(
        self: &Arc<Self>,
        turn_id: &TurnId,
        gateway: Arc<G>,
    ) -> Result<TurnOutcome, SessionError>
    where
        G: ModelGateway + Send + Sync + 'static,
    {
        let cancel = self.turn_cancel_token(turn_id)?;
        let wait = {
            let drive = self.drive_turn(turn_id, gateway, &cancel);
            tokio::pin!(drive);
            tokio::select! {
                result = &mut drive => DriveWait::Done(result),
                () = cancel.cancelled() => {
                    // Watchdog: a tool that ignores cancellation must not keep
                    // the turn open forever. Dropping the loop kills command
                    // Job Objects through their job handle.
                    match tokio::time::timeout(CLEANUP_TIMEOUT, &mut drive).await {
                        Ok(result) => DriveWait::Done(result),
                        Err(_) => DriveWait::CleanupTimedOut,
                    }
                }
            }
        };
        match wait {
            DriveWait::CleanupTimedOut => {
                self.finish_turn(
                    turn_id,
                    TurnState::FailedCleanup,
                    "cancelled",
                    Some("dọn dẹp quá 5 giây".to_string()),
                )
                .await
            }
            DriveWait::Done(_result) if cancel.is_cancelled() => {
                self.close_cancelled(turn_id).await
            }
            DriveWait::Done(Ok(LoopEnd::Completed)) => {
                self.finish_turn(turn_id, TurnState::Completed, "end_turn", None)
                    .await
            }
            DriveWait::Done(Ok(LoopEnd::HookStopped)) => {
                self.finish_turn(turn_id, TurnState::Completed, "hook_stop", None)
                    .await
            }
            DriveWait::Done(Ok(LoopEnd::Cancelled)) => self.close_cancelled(turn_id).await,
            DriveWait::Done(Ok(LoopEnd::BudgetExhausted(message))) => {
                self.finish_turn(
                    turn_id,
                    TurnState::Failed,
                    "budget_exhausted",
                    Some(message),
                )
                .await
            }
            DriveWait::Done(Ok(LoopEnd::EmptyResponseLimit(message))) => {
                self.finish_turn(
                    turn_id,
                    TurnState::Failed,
                    "empty_response_limit",
                    Some(message),
                )
                .await
            }
            DriveWait::Done(Ok(LoopEnd::Failed(message))) => {
                self.finish_turn(turn_id, TurnState::Failed, "error", Some(message))
                    .await
            }
            DriveWait::Done(Err(error)) => {
                let message = error.to_string();
                self.finish_turn(turn_id, TurnState::Failed, "error", Some(message))
                    .await
            }
        }
    }

    async fn close_cancelled(
        self: &Arc<Self>,
        turn_id: &TurnId,
    ) -> Result<TurnOutcome, SessionError> {
        self.acknowledge_cancel(turn_id).await?;
        let finish = if self.is_shutting_down() {
            self.finish_turn(turn_id, TurnState::Interrupted, "shutdown", None)
        } else {
            self.finish_turn(turn_id, TurnState::Cancelled, "cancelled", None)
        };
        match tokio::time::timeout(CLEANUP_TIMEOUT, finish).await {
            Ok(result) => result,
            Err(_) => {
                self.finish_turn(
                    turn_id,
                    TurnState::FailedCleanup,
                    "cancelled",
                    Some("dọn dẹp quá 5 giây".to_string()),
                )
                .await
            }
        }
    }

    /// Mục lục của vòng lượt: mỗi bước là một hàm trả `TurnStep` nói bước kế
    /// tiếp; dữ liệu đi qua `TurnState`.
    async fn drive_turn<G>(
        self: &Arc<Self>,
        turn_id: &TurnId,
        gateway: Arc<G>,
        cancel: &CancellationToken,
    ) -> Result<LoopEnd, SessionError>
    where
        G: ModelGateway + Send + Sync + 'static,
    {
        let mut state = LoopState::new(self);
        let mut next = TurnStep::Prepare;
        loop {
            next = match next {
                TurnStep::Prepare => prepare(self, turn_id, cancel).await?,
                TurnStep::EnterStep => {
                    enter_step(self, turn_id, &gateway, cancel, &mut state).await?
                }
                TurnStep::BuildRequest => {
                    build_request(self, turn_id, &gateway, &mut state).await?
                }
                TurnStep::CallModel => {
                    call_model(self, turn_id, &gateway, cancel, &mut state).await?
                }
                TurnStep::HandleResponse => handle_response(self, turn_id, &mut state).await?,
                TurnStep::RunTools => {
                    run_tools(self, turn_id, &gateway, cancel, &mut state).await?
                }
                TurnStep::AdvanceStep => {
                    state.step += 1;
                    TurnStep::EnterStep
                }
                TurnStep::Finish(end) => return Ok(end),
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::summary::is_context_overflow;
    use super::*;
    use windagent_gateway::GatewayError;

    fn client(status: u16, body: &str) -> GatewayError {
        GatewayError::Client {
            status,
            body: body.to_string(),
        }
    }

    #[test]
    fn context_overflow_matches_only_400_client_errors_about_length() {
        assert!(is_context_overflow(&client(
            400,
            "This model's maximum context length is 128000 tokens"
        )));
        assert!(is_context_overflow(&client(
            400,
            "prompt is too long: 152345 tokens > 128000 maximum tokens"
        )));
        assert!(is_context_overflow(&client(
            413,
            "request exceeds max_tokens for this model"
        )));
        assert!(!is_context_overflow(&client(
            400,
            "invalid argument: empty messages"
        )));
        assert!(!is_context_overflow(&client(
            500,
            "context length exceeded"
        )));
        assert!(!is_context_overflow(&GatewayError::Server { status: 500 }));
        assert!(!is_context_overflow(&GatewayError::RateLimited {
            retry_after: Duration::from_secs(5)
        }));
        assert!(!is_context_overflow(&GatewayError::Timeout));
    }
}
