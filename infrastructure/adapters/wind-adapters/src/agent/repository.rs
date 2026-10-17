//! Turn repository adapter: implements every agent-owned atomic unit of work
//! over the durable storage, preserving the compare-and-set semantics the
//! agent's state machine decided.

use crate::agent::events::from_event_pointer;
use crate::messaging::EventStore;
use crate::persistence::{
    ModelRequestRepository, ModelRequestRow, ModelToolCallRepository, ModelToolCallRow,
    ModelUsageRepository, ModelUsageRow, StartOutcome, TurnMessageRepository, TurnMessageRow,
    TurnRepository as StorageTurns, VerificationRunRepository, VerificationRunRow,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use wind_agent::ports::turn_repository::{
    ClearHoldRequest, ClearHoldResult, CommitResult, CompleteResponseRequest,
    DispatchModelStepRequest, DispatchModelStepResult, FailOutcome, FailResponseRequest,
    FinalizeTurnRequest, FinalizeTurnResult, InterruptRequestRequest, InterruptRequestResult,
    ModelRequestInfo, ModelToolCall, SetPhaseRequest, SetPhaseResult, StartModelStepRequest,
    StartModelStepResult, TurnMessage, TurnRepository, VerificationRun,
};
use wind_agent::{
    EventPointer as AgentEventPointer, EventSpec, TransitionIntent, TransitionResult, TurnSnapshot,
    TurnStateMachine,
};
use wind_agent::{TurnPhase, TurnState, VerificationState};
use wind_kernel::{Clock, CorrelationId, RuntimeError, SessionId, Timestamp, TurnId};
use wind_platform::database::{crash_if, FaultPoint, Storage, StorageError, WriteTx};
use wind_session::domain::rows::TurnRow;

pub struct StorageTurnRepository {
    storage: Arc<Storage>,
    events: EventStore,
    clock: Arc<dyn Clock>,
}

impl StorageTurnRepository {
    pub fn new(storage: Arc<Storage>, events: EventStore, clock: Arc<dyn Clock>) -> Self {
        Self {
            storage,
            events,
            clock,
        }
    }

    /// The event store this repository writes through (the composition root
    /// build caller transactions with the same store).
    pub fn event_store(&self) -> &EventStore {
        &self.events
    }
}

fn rt(error: StorageError) -> RuntimeError {
    error.to_runtime("corr_agent")
}

fn append_event(
    events: &EventStore,
    tx: &WriteTx<'_>,
    session_id: &SessionId,
    correlation_id: &CorrelationId,
    spec: &EventSpec,
) -> Result<AgentEventPointer, StorageError> {
    let draft = events
        .draft(&spec.kind, session_id, correlation_id, spec.payload.clone())
        .map_err(|error| StorageError::Invariant(error.to_string()))?;
    let pointer = events
        .append(tx, draft)
        .map_err(|error| StorageError::Invariant(error.to_string()))?;
    Ok(from_event_pointer(&pointer))
}

fn snapshot(row: &TurnRow) -> TurnSnapshot {
    TurnSnapshot {
        session_id: row.session_id.clone(),
        state: row.state,
        execution_phase: row.execution_phase,
        cancel_requested: row.cancel_requested_at.is_some(),
    }
}

fn message(row: TurnMessageRow) -> TurnMessage {
    TurnMessage {
        message_id: row.message_id,
        session_id: row.session_id,
        turn_id: row.turn_id,
        ordinal: row.ordinal,
        role: row.role,
        blocks_json: row.blocks_json,
        partial: row.partial,
        created_at: row.created_at,
    }
}

fn tool_call(row: ModelToolCallRow) -> ModelToolCall {
    ModelToolCall {
        call_id: row.call_id,
        request_id: row.request_id,
        turn_id: row.turn_id,
        provider_call_id: row.provider_call_id,
        tool_name: row.tool_name,
        arguments_json: row.arguments_json,
        status: row.status,
        created_at: row.created_at,
    }
}

impl TurnRepository for StorageTurnRepository {
    fn turn(&self, turn_id: &TurnId) -> Result<Option<TurnSnapshot>, RuntimeError> {
        let turn = turn_id.clone();
        self.storage
            .read(move |conn| StorageTurns.get(conn, &turn))
            .map_err(rt)
            .map(|row| row.as_ref().map(snapshot))
    }

    fn max_turn_ordinal(&self, session_id: &SessionId) -> Result<u64, RuntimeError> {
        let session = session_id.clone();
        self.storage
            .read(move |conn| StorageTurns.max_ordinal(conn, &session))
            .map_err(rt)
    }

    fn turn_messages(&self, turn_id: &TurnId) -> Result<Vec<TurnMessage>, RuntimeError> {
        let turn = turn_id.clone();
        self.storage
            .read(move |conn| TurnMessageRepository.list_by_turn(conn, &turn))
            .map_err(rt)
            .map(|rows| rows.into_iter().map(message).collect())
    }

    fn session_messages(
        &self,
        session_id: &SessionId,
        limit: u64,
    ) -> Result<Vec<TurnMessage>, RuntimeError> {
        let session = session_id.clone();
        self.storage
            .read(move |conn| TurnMessageRepository.list_by_session(conn, &session, limit))
            .map_err(rt)
            .map(|rows| rows.into_iter().map(message).collect())
    }

    fn max_message_ordinal(&self, turn_id: &TurnId) -> Result<Option<u64>, RuntimeError> {
        let turn = turn_id.clone();
        self.storage
            .read(move |conn| TurnMessageRepository.max_ordinal(conn, &turn))
            .map_err(rt)
    }

    fn tool_calls_for_turn(&self, turn_id: &TurnId) -> Result<Vec<ModelToolCall>, RuntimeError> {
        let turn = turn_id.clone();
        self.storage
            .read(move |conn| ModelToolCallRepository.list_by_turn(conn, &turn))
            .map_err(rt)
            .map(|rows| rows.into_iter().map(tool_call).collect())
    }

    fn tool_calls_for_request(&self, request_id: &str) -> Result<Vec<ModelToolCall>, RuntimeError> {
        let request = request_id.to_string();
        self.storage
            .read(move |conn| ModelToolCallRepository.list_by_request(conn, &request))
            .map_err(rt)
            .map(|rows| rows.into_iter().map(tool_call).collect())
    }

    fn nonterminal_requests(&self) -> Result<Vec<ModelRequestInfo>, RuntimeError> {
        self.storage
            .read(|conn| ModelRequestRepository.list_nonterminal(conn))
            .map_err(rt)
            .map(|rows| {
                rows.into_iter()
                    .map(|row| ModelRequestInfo {
                        request_id: row.request_id,
                        session_id: row.session_id,
                        turn_id: row.turn_id,
                        state: row.state,
                    })
                    .collect()
            })
    }

    fn verification_run_count(&self, turn_id: &TurnId) -> Result<u32, RuntimeError> {
        let turn = turn_id.clone();
        self.storage
            .read(move |conn| VerificationRunRepository.list_by_turn(conn, &turn))
            .map_err(rt)
            .map(|rows| rows.len() as u32)
    }

    fn insert_message(&self, message: TurnMessage) -> Result<(), RuntimeError> {
        let row = TurnMessageRow {
            message_id: message.message_id,
            session_id: message.session_id,
            turn_id: message.turn_id,
            ordinal: message.ordinal,
            role: message.role,
            blocks_json: message.blocks_json,
            partial: message.partial,
            created_at: message.created_at,
        };
        self.storage
            .commit(move |tx| TurnMessageRepository.insert(tx, &row))
            .map_err(rt)
    }

    fn start_model_step(
        &self,
        request: StartModelStepRequest,
    ) -> Result<StartModelStepResult, RuntimeError> {
        let started = Arc::new(AtomicBool::new(false));
        let started_flag = Arc::clone(&started);
        // `Some(None)` is a terminal refusal, `Some(Some(owner))` a refused
        // lease; the outer Option distinguishes "no refusal" from both.
        let refused: Arc<Mutex<Option<Option<String>>>> = Arc::new(Mutex::new(None));
        let refused_flag = Arc::clone(&refused);
        let events = self.events.clone();
        let request_row = ModelRequestRow {
            request_id: request.request.request_id.clone(),
            session_id: request.request.session_id.clone(),
            turn_id: request.request.turn_id.clone(),
            provider_instance: request.request.provider_instance.clone(),
            provider: request.request.provider.clone(),
            model_id: request.request.model_id.clone(),
            provider_model_id: request.request.provider_model_id.clone(),
            strategy: request.request.strategy.clone(),
            state: "REQUESTED".to_string(),
            attempt: 1,
            correlation_id: request.request.correlation_id.clone(),
            committed: false,
            committed_at: None,
            requested_at: request.request.requested_at,
            dispatched_at: None,
            first_token_at: None,
            finished_at: None,
            finish_reason: None,
            error_kind: None,
            error_code: None,
            error_message_safe: None,
            response_json: None,
        };
        let pointers = self
            .storage
            .commit(move |tx| {
                // Guarded start: a concurrent cancellation (or any terminal
                // transition) must win instead of being resurrected to RUNNING
                // (G04 invariants I08/I09), and a turn already owned by another
                // runner must be refused rather than started twice (P01).
                let outcome = StorageTurns.start_running_if_nonterminal(
                    tx,
                    &request.turn_id,
                    Some(TurnPhase::WaitingModel),
                    request.request.requested_at,
                    &request.lease_owner,
                )?;
                match outcome {
                    StartOutcome::Started => {}
                    StartOutcome::Terminal => {
                        *refused_flag
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(None);
                        return Ok(Vec::new());
                    }
                    StartOutcome::Leased { owner } => {
                        *refused_flag
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Some(owner));
                        return Ok(Vec::new());
                    }
                }
                started_flag.store(true, Ordering::SeqCst);
                ModelRequestRepository.insert(tx, &request_row)?;
                let pointer = append_event(
                    &events,
                    tx,
                    &request.session_id,
                    &request.request.correlation_id,
                    &request.event,
                )?;
                Ok(vec![pointer])
            })
            .map_err(rt)?;
        let did_start = started.load(Ordering::SeqCst);
        if did_start {
            // Crash A: request persisted, before dispatch.
            crash_if(FaultPoint::AfterModelRequest);
        }
        Ok(StartModelStepResult {
            started: did_start,
            leased_by: if did_start {
                None
            } else {
                refused
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone()
                    .flatten()
            },
            events: pointers,
        })
    }

    fn dispatch_model_step(
        &self,
        request: DispatchModelStepRequest,
    ) -> Result<DispatchModelStepResult, RuntimeError> {
        let dispatched = Arc::new(AtomicBool::new(false));
        let dispatched_flag = Arc::clone(&dispatched);
        let events = self.events.clone();
        let clock = Arc::clone(&self.clock);
        let event = self
            .storage
            .commit(move |tx| {
                let marked =
                    ModelRequestRepository.mark_dispatched(tx, &request.request_id, clock.now())?;
                if !marked {
                    return Ok(None);
                }
                dispatched_flag.store(true, Ordering::SeqCst);
                let pointer = append_event(
                    &events,
                    tx,
                    &request.session_id,
                    &request.correlation_id,
                    &request.event,
                )?;
                Ok(Some(pointer))
            })
            .map_err(rt)?;
        Ok(DispatchModelStepResult {
            dispatched: dispatched.load(Ordering::SeqCst),
            event,
        })
    }

    fn complete_response(
        &self,
        request: CompleteResponseRequest,
    ) -> Result<CommitResult, RuntimeError> {
        let events = self.events.clone();
        let clock = Arc::clone(&self.clock);
        let (transition, pointers) =
            self.storage
                .commit(move |tx| {
                    let now = clock.now();
                    let previous = StorageTurns.get(&tx.as_read(), &request.turn_id)?;
                    let snapshot = previous.as_ref().map(snapshot);
                    let transition =
                        TurnStateMachine::transition(snapshot.as_ref(), request.transition);
                    if !transition.changed {
                        return Ok((transition, Vec::new()));
                    }
                    let applied = match request.transition {
                        TransitionIntent::PhaseIfRunning(phase) => StorageTurns
                            .update_phase_if_running(tx, &request.turn_id, phase, now)?,
                        TransitionIntent::Finish(state) => {
                            StorageTurns.finish_state(tx, &request.turn_id, state, now)?
                        }
                        TransitionIntent::StartRunning(_) => {
                            return Err(StorageError::Invariant(
                                "complete_response does not accept StartRunning".to_string(),
                            ))
                        }
                        TransitionIntent::ClearHold => {
                            return Err(StorageError::Invariant(
                                "complete_response does not accept ClearHold".to_string(),
                            ))
                        }
                    };
                    if !applied {
                        return Ok((TransitionResult::no_change(transition.previous), Vec::new()));
                    }
                    let mut pointers = Vec::new();
                    if let Some(first_token_at) = request.first_token_at {
                        ModelRequestRepository.record_first_token(
                            tx,
                            &request.request_id,
                            first_token_at,
                        )?;
                    }
                    if request.committed {
                        ModelRequestRepository.mark_committed(tx, &request.request_id, now)?;
                    }
                    ModelRequestRepository.update_route(
                        tx,
                        &request.request_id,
                        &request.route.instance_id,
                        &request.route.provider,
                        &request.route.model_id,
                        &request.route.provider_model_id,
                    )?;
                    ModelRequestRepository.complete(
                        tx,
                        &request.request_id,
                        &request.finish_reason,
                        &request.response_json,
                        now,
                    )?;
                    // Usage is durable even when the provider returned no usage
                    // block: missing values stay NULL (UNKNOWN).
                    ModelUsageRepository.upsert(
                        tx,
                        &ModelUsageRow {
                            request_id: request.usage.request_id.clone(),
                            input_tokens: request.usage.input_tokens,
                            output_tokens: request.usage.output_tokens,
                            cache_read_tokens: request.usage.cache_read_tokens,
                            cache_write_tokens: request.usage.cache_write_tokens,
                            reasoning_tokens: request.usage.reasoning_tokens,
                            total_tokens: request.usage.total_tokens,
                            cost_usd: request.usage.cost_usd,
                            cost_source: request.usage.cost_source.clone(),
                            pricing_source: request.usage.pricing_source.clone(),
                            pricing_version: request.usage.pricing_version.clone(),
                            recorded_at: request.usage.recorded_at,
                        },
                    )?;
                    TurnMessageRepository.insert(
                        tx,
                        &TurnMessageRow {
                            message_id: request.assistant_message.message_id.clone(),
                            session_id: request.assistant_message.session_id.clone(),
                            turn_id: request.assistant_message.turn_id.clone(),
                            ordinal: request.assistant_message.ordinal,
                            role: request.assistant_message.role.clone(),
                            blocks_json: request.assistant_message.blocks_json.clone(),
                            partial: request.assistant_message.partial,
                            created_at: request.assistant_message.created_at,
                        },
                    )?;
                    for call in &request.tool_calls {
                        ModelToolCallRepository.insert(
                            tx,
                            &ModelToolCallRow {
                                call_id: call.call_id.clone(),
                                request_id: call.request_id.clone(),
                                turn_id: call.turn_id.clone(),
                                provider_call_id: call.provider_call_id.clone(),
                                tool_name: call.tool_name.clone(),
                                arguments_json: call.arguments_json.clone(),
                                status: call.status.clone(),
                                created_at: call.created_at,
                            },
                        )?;
                    }
                    for event in &request.tool_call_events {
                        pointers.push(append_event(
                            &events,
                            tx,
                            &request.session_id,
                            &request.correlation_id,
                            event,
                        )?);
                    }
                    pointers.push(append_event(
                        &events,
                        tx,
                        &request.session_id,
                        &request.correlation_id,
                        &request.response_event,
                    )?);
                    if let Some(terminal) = &request.terminal_event {
                        pointers.push(append_event(
                            &events,
                            tx,
                            &request.session_id,
                            &request.correlation_id,
                            terminal,
                        )?);
                    }
                    Ok((transition, pointers))
                })
                .map_err(rt)?;
        Ok(CommitResult {
            transition,
            events: pointers,
        })
    }

    fn fail_response(&self, request: FailResponseRequest) -> Result<CommitResult, RuntimeError> {
        let events = self.events.clone();
        let clock = Arc::clone(&self.clock);
        let (transition, pointers) = self
            .storage
            .commit(move |tx| {
                let now = clock.now();
                let previous = StorageTurns.get(&tx.as_read(), &request.turn_id)?;
                let snapshot = previous.as_ref().map(snapshot);
                // Phase A: `KeepRunning` is "the request died, the turn lives".
                // There is no turn transition to apply, so the request failure
                // is recorded on its own; a terminal turn is never resurrected
                // here, which is what `TurnStateMachine` decides for `Finish`.
                let transition = match request.outcome {
                    FailOutcome::KeepRunning => {
                        TransitionResult::no_change(snapshot.as_ref().map(|turn| turn.state))
                    }
                    FailOutcome::Finish(state) => {
                        let transition = TurnStateMachine::transition(
                            snapshot.as_ref(),
                            TransitionIntent::Finish(state),
                        );
                        if !transition.changed {
                            return Ok((transition, Vec::new()));
                        }
                        if !StorageTurns.finish_state(tx, &request.turn_id, state, now)? {
                            return Ok((
                                TransitionResult::no_change(transition.previous),
                                Vec::new(),
                            ));
                        }
                        transition
                    }
                };
                let cancelled =
                    matches!(request.outcome, FailOutcome::Finish(TurnState::Cancelled));
                if let Some(first_token_at) = request.first_token_at {
                    ModelRequestRepository.record_first_token(
                        tx,
                        &request.request_id,
                        first_token_at,
                    )?;
                }
                // A failed request still spent provider tokens. Recording them
                // is what keeps a 362 s timeout from reading as a free failure
                // in every cost report downstream.
                if let Some(usage) = request.partial_usage {
                    ModelUsageRepository.upsert(
                        tx,
                        &ModelUsageRow {
                            request_id: usage.request_id,
                            input_tokens: usage.input_tokens,
                            output_tokens: usage.output_tokens,
                            cache_read_tokens: usage.cache_read_tokens,
                            cache_write_tokens: usage.cache_write_tokens,
                            reasoning_tokens: usage.reasoning_tokens,
                            total_tokens: usage.total_tokens,
                            cost_usd: usage.cost_usd,
                            cost_source: usage.cost_source,
                            pricing_source: usage.pricing_source,
                            pricing_version: usage.pricing_version,
                            recorded_at: usage.recorded_at,
                        },
                    )?;
                }
                if cancelled {
                    ModelRequestRepository.cancel(tx, &request.request_id, now)?;
                } else {
                    ModelRequestRepository.fail(
                        tx,
                        &request.request_id,
                        &request.error_kind,
                        &request.error_code,
                        &request.message_safe,
                        now,
                    )?;
                }
                let mut pointers = vec![append_event(
                    &events,
                    tx,
                    &request.session_id,
                    &request.correlation_id,
                    &request.request_event,
                )?];
                if let Some(turn_event) = &request.turn_event {
                    pointers.push(append_event(
                        &events,
                        tx,
                        &request.session_id,
                        &request.correlation_id,
                        turn_event,
                    )?);
                }
                Ok((transition, pointers))
            })
            .map_err(rt)?;
        Ok(CommitResult {
            transition,
            events: pointers,
        })
    }

    fn finalize_turn(
        &self,
        request: FinalizeTurnRequest,
    ) -> Result<FinalizeTurnResult, RuntimeError> {
        let events = self.events.clone();
        let clock = Arc::clone(&self.clock);
        let event = self
            .storage
            .commit(move |tx| {
                let now = clock.now();
                let previous = StorageTurns.get(&tx.as_read(), &request.turn_id)?;
                let snapshot = previous.as_ref().map(snapshot);
                let intent = TransitionIntent::Finish(request.state);
                let transition = TurnStateMachine::transition(snapshot.as_ref(), intent);
                if !transition.changed {
                    return Ok(None);
                }
                let applied =
                    StorageTurns.finish_state(tx, &request.turn_id, request.state, now)?;
                if !applied {
                    return Ok(None);
                }
                let pointer = append_event(
                    &events,
                    tx,
                    &request.session_id,
                    &request.correlation_id,
                    &request.event,
                )?;
                Ok(Some(pointer))
            })
            .map_err(rt)?;
        Ok(FinalizeTurnResult {
            changed: event.is_some(),
            event,
        })
    }

    fn set_turn_phase(&self, request: SetPhaseRequest) -> Result<SetPhaseResult, RuntimeError> {
        let events = self.events.clone();
        let clock = Arc::clone(&self.clock);
        let event = self
            .storage
            .commit(move |tx| {
                let now = clock.now();
                let previous = StorageTurns.get(&tx.as_read(), &request.turn_id)?;
                let snapshot = previous.as_ref().map(snapshot);
                let intent = TransitionIntent::PhaseIfRunning(request.phase);
                let transition = TurnStateMachine::transition(snapshot.as_ref(), intent);
                if !transition.changed {
                    return Ok(None);
                }
                let applied = StorageTurns.update_phase_if_running(
                    tx,
                    &request.turn_id,
                    request.phase,
                    now,
                )?;
                if !applied {
                    return Ok(None);
                }
                let pointer = append_event(
                    &events,
                    tx,
                    &request.session_id,
                    &request.correlation_id,
                    &request.event,
                )?;
                Ok(Some(pointer))
            })
            .map_err(rt)?;
        Ok(SetPhaseResult {
            changed: event.is_some(),
            event,
        })
    }

    fn clear_turn_hold(&self, request: ClearHoldRequest) -> Result<ClearHoldResult, RuntimeError> {
        let events = self.events.clone();
        let clock = Arc::clone(&self.clock);
        let event = self
            .storage
            .commit(move |tx| {
                let now = clock.now();
                let applied = StorageTurns.clear_phase_if_held(tx, &request.turn_id, now)?;
                if !applied {
                    return Ok(None);
                }
                let pointer = append_event(
                    &events,
                    tx,
                    &request.session_id,
                    &request.correlation_id,
                    &request.event,
                )?;
                Ok(Some(pointer))
            })
            .map_err(rt)?;
        Ok(ClearHoldResult {
            cleared: event.is_some(),
            event,
        })
    }

    fn interrupt_request(
        &self,
        request: InterruptRequestRequest,
    ) -> Result<InterruptRequestResult, RuntimeError> {
        let events = self.events.clone();
        let clock = Arc::clone(&self.clock);
        let event = self
            .storage
            .commit(move |tx| {
                let changed =
                    ModelRequestRepository.interrupt(tx, &request.request_id, clock.now())?;
                if !changed {
                    return Ok(None);
                }
                let pointer = append_event(
                    &events,
                    tx,
                    &request.session_id,
                    &request.correlation_id,
                    &request.event,
                )?;
                Ok(Some(pointer))
            })
            .map_err(rt)?;
        Ok(InterruptRequestResult {
            changed: event.is_some(),
            event,
        })
    }

    fn start_verification_run(&self, run: VerificationRun) -> Result<(), RuntimeError> {
        let row = VerificationRunRow {
            verification_id: run.verification_id,
            session_id: run.session_id,
            turn_id: run.turn_id,
            task_id: run.task_id,
            plan_version: run.plan_version,
            state: run.state,
            criteria_json: run.criteria_json,
            result_json: run.result_json,
            started_at: run.started_at,
            finished_at: run.finished_at,
        };
        self.storage
            .commit(move |tx| VerificationRunRepository.insert(tx, &row))
            .map_err(rt)
    }

    fn finish_verification_run(
        &self,
        verification_id: &str,
        state: VerificationState,
        result_json: &str,
        finished_at: Timestamp,
    ) -> Result<(), RuntimeError> {
        let id = verification_id.to_string();
        let result_json = result_json.to_string();
        self.storage
            .commit(move |tx| {
                VerificationRunRepository
                    .finish(tx, &id, state, &result_json, finished_at)
                    .map(|_| ())
            })
            .map_err(rt)
    }
}
