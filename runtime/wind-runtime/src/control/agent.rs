//! Desktop V1 agent control handlers (`desktop/01-agent-runtime`).
//!
//! These are projections of the *existing* durable agent runtime, not a second
//! one: sessions, turns, messages, tool operations, model usage and durable
//! events are read straight from the tables the coding loop already writes, and
//! the four writes reuse the existing command/idempotency machinery
//! (`SessionFacade`, `MissionService`, `AgentFacade::cancel_turn`).
//!
//! Honesty rules this module follows, because the UI contract is nullable in
//! exactly the places the runtime is not omniscient:
//!
//! * `agent_todos_list` fails with `CapabilityUnsupported`. Todos are not a
//!   durable concept in this runtime; an empty list would claim "the agent has
//!   no todos", which is a different statement.
//! * per-message `tokens` is `null`: token deltas are transient by design
//!   (ADR-008) and only the per-request aggregate survives in `model_usage`.
//! * `agent_session_delete` archives (soft delete). The durable tables have no
//!   DELETE path and the control plane refuses to pretend otherwise; the UI
//!   contract's `{ deleted: boolean }` is answered with the archive result.
//! * `SubAgentDetail.logs`/`todos` are empty lists: neither is keyed by task.
//!   Session-level logs come from `agent_logs_list`.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Value};

use crate::control::contract::{error, task_id};
use crate::control::handler::request_support::{map_app, map_mission_error, to_value};
use crate::control::handler::RuntimeControl;
use crate::facade::CancelTurnOutcome;
use crate::AppError;
use wind_adapters::persistence::{
    DelegationSnapshot, EventRepository, ModelRequestRepository, ModelUsageRepository,
    TaskRepository, ToolOperationRepository, TurnMessageRepository,
};
use wind_kernel::{ErrorCode, RuntimeError, SessionId, Timestamp, TurnId};
use wind_protocol::control::ControlRequest;

mod dto;
mod render;
pub use dto::*;
use render::*;

const DEFAULT_MESSAGE_LIMIT: u64 = 200;
const MAX_MESSAGE_LIMIT: u64 = 1_000;
const DEFAULT_LOG_LIMIT: u64 = 200;
const MAX_LOG_LIMIT: u64 = 1_000;
const MAX_EVENT_BATCH: u64 = 500;

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

impl RuntimeControl {
    /// `agent_sessions_list`: every non-archived durable session with its
    /// turn/usage roll-up.
    pub(crate) fn agent_sessions_list(
        &self,
        request: &ControlRequest,
    ) -> Result<Value, RuntimeError> {
        let summaries = self
            .runtime
            .sessions
            .list(false)
            .map_err(|app| map_app(request, app))?;
        let mut views = Vec::with_capacity(summaries.len());
        for summary in &summaries {
            views.push(
                self.agent_session_detail(request, &summary.session_id)?
                    .summary,
            );
        }
        to_value(request, &views)
    }

    /// `agent_session_get`: one durable session, or a typed `NotFound`.
    pub(crate) fn agent_session_get(&self, request: &ControlRequest) -> Result<Value, RuntimeError> {
        let session = task_id(request)?;
        let detail = self.agent_session_detail(request, &session)?;
        to_value(request, &detail)
    }

    /// `agent_session_create`: a durable session in `CREATED`.
    ///
    /// The request `title`/`model` are presentation fields with no durable home
    /// in this runtime; the runtime answers what it actually knows (an id-derived
    /// title, the model of the first request once one exists). The desktop core
    /// persists the requested title/model app-side and overlays them.
    pub(crate) fn agent_session_create(
        &self,
        request: &ControlRequest,
    ) -> Result<Value, RuntimeError> {
        let workspace = request
            .payload
            .get("workspace_root")
            .and_then(Value::as_str)
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| self.workspace_root.clone());
        let key = request
            .idempotency_key
            .as_ref()
            .map(|key| key.as_str())
            .ok_or_else(|| {
                error(
                    request,
                    ErrorCode::InvalidCommand,
                    "agent_session_create requires idempotency_key",
                )
            })?;
        let receipt = self
            .runtime
            .sessions
            .create_for_workspace(&workspace, "new", Some(key))
            .map_err(|app| map_app(request, app))?;
        let session = session_id_from_receipt(request, &receipt)?;
        let detail = self.agent_session_detail(request, &session)?;
        to_value(request, &detail)
    }

    /// `agent_session_delete`: archive (soft delete). The durable tables have no
    /// delete path; the session disappears from `agent_sessions_list` because
    /// that read excludes archived rows.
    pub(crate) fn agent_session_delete(
        &self,
        request: &ControlRequest,
    ) -> Result<Value, RuntimeError> {
        let session = task_id(request)?;
        let key = request.idempotency_key.as_ref().map(|key| key.as_str());
        let receipt = self
            .runtime
            .sessions
            .archive(&session, key)
            .map_err(|app| map_app(request, app))?;
        if let Some(rejection) = receipt.error {
            return Err(rejection);
        }
        to_value(
            request,
            &DeletedView {
                deleted: true,
            },
        )
    }

    /// `agent_messages_list`: durable turn messages, oldest-first.
    ///
    /// `limit` bounds the window; `before` is a message id cursor. Tool call /
    /// tool result blocks are resolved against `model_tool_calls` and
    /// `tool_operations`, and a tool result whose operation cannot be resolved is
    /// dropped rather than rendered with an invented `ok`.
    pub(crate) fn agent_messages_list(
        &self,
        request: &ControlRequest,
    ) -> Result<Value, RuntimeError> {
        let session = task_id(request)?;
        let limit = payload_u64(request, "limit")
            .unwrap_or(DEFAULT_MESSAGE_LIMIT)
            .clamp(1, MAX_MESSAGE_LIMIT);
        let before = request
            .payload
            .get("before")
            .and_then(Value::as_str)
            .map(str::to_string);
        let rows = self.read_messages(&session, before.as_deref(), limit + 1)?;
        let has_more = rows.len() as u64 > limit;
        let window: Vec<_> = if has_more {
            rows[rows.len() - limit as usize..].to_vec()
        } else {
            rows
        };
        let index = self.message_tool_index(&session, &window)?;
        let messages: Vec<AgentMessageView> = window
            .iter()
            .map(|row| render_message(row, None, &index))
            .collect();
        let oldest_cursor = messages.first().map(|message| message.id.clone());
        to_value(
            request,
            &AgentMessagePageView {
                page: PageInfoView {
                    total: messages.len() as u64,
                    has_more,
                },
                messages,
                oldest_cursor,
            },
        )
    }

    /// `agent_message_send`: submit a durable turn for the session and start the
    /// existing execution worker. Returns the durable turn id.
    ///
    /// Attachments have no path into `turn.submit` (`input.kind = "text"` only),
    /// so a non-empty attachment list is refused instead of silently dropped.
    pub(crate) fn agent_message_send(
        &self,
        request: &ControlRequest,
    ) -> Result<Value, RuntimeError> {
        let session = task_id(request)?;
        if request
            .payload
            .get("attachments")
            .and_then(Value::as_array)
            .is_some_and(|attachments| !attachments.is_empty())
        {
            return Err(error(
                request,
                ErrorCode::CapabilityUnsupported,
                "attachments are not supported by the durable turn input",
            ));
        }
        let text = request
            .payload
            .get("text")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .ok_or_else(|| {
                error(
                    request,
                    ErrorCode::InvalidCommand,
                    "agent_message_send requires a non-empty text",
                )
            })?
            .to_string();
        let workspace = self
            .runtime
            .sessions
            .workspace_root(&session)
            .map_err(|app| map_app(request, app))?;
        let key = request
            .idempotency_key
            .as_ref()
            .map(|key| key.as_str())
            .ok_or_else(|| {
                error(
                    request,
                    ErrorCode::InvalidCommand,
                    "agent_message_send requires idempotency_key",
                )
            })?;
        let accepted = self
            .missions
            .submit_existing(&session, &text, &workspace, None, key)
            .map_err(|failure| map_mission_error(&self.runtime, request, failure))?;
        to_value(
            request,
            &SentTurnView {
                turn_id: accepted.turn_id.as_str().to_string(),
            },
        )
    }

    /// `agent_turn_cancel`: signal the active turn. Without `turn_id` the newest
    /// non-terminal turn of the session is cancelled; a session with no active
    /// turn answers `cancelled: false` instead of inventing a failure.
    pub(crate) fn agent_turn_cancel(
        &self,
        request: &ControlRequest,
    ) -> Result<Value, RuntimeError> {
        let session = task_id(request)?;
        let turn = match request
            .payload
            .get("turn_id")
            .and_then(Value::as_str)
            .map(TurnId::new)
            .transpose()
            .map_err(|id| {
                error(
                    request,
                    ErrorCode::InvalidCommand,
                    format!("turn_id is not a canonical turn id: {id}"),
                )
            })? {
            Some(turn) => Some(turn),
            None => {
                let view = self
                    .runtime
                    .sessions
                    .show(&session)
                    .map_err(|app| map_app(request, app))?;
                view.turns
                    .iter()
                    .filter(|turn| turn.state.is_nonterminal())
                    .max_by_key(|turn| turn.ordinal)
                    .map(|turn| turn.turn_id.clone())
            }
        };
        let Some(turn) = turn else {
            return to_value(request, &CancelledView { cancelled: false });
        };
        let reason = request.payload.get("reason").and_then(Value::as_str);
        let outcome = self
            .runtime
            .agents
            .cancel_turn(&turn, reason)
            .map_err(|app| map_app(request, app))?;
        let cancelled = match outcome {
            CancelTurnOutcome::Requested { .. } => true,
            CancelTurnOutcome::Durable { receipt } => receipt.error.is_none(),
        };
        to_value(request, &CancelledView { cancelled })
    }

    /// `agent_subagents_list`: durable delegation task rows, nested by parent.
    pub(crate) fn agent_subagents_list(
        &self,
        request: &ControlRequest,
    ) -> Result<Value, RuntimeError> {
        let session = task_id(request)?;
        let nodes = self.subagent_nodes(request, &session)?;
        to_value(request, &nodes)
    }

    /// `agent_subagent_get`: one task with its turn transcript and tools.
    ///
    /// `logs` and `todos` are empty: durable events and todos are not keyed by
    /// task id in this runtime, and inventing a per-task log from a session-wide
    /// feed would attribute another worker's events to this one.
    pub(crate) fn agent_subagent_get(
        &self,
        request: &ControlRequest,
    ) -> Result<Value, RuntimeError> {
        let session = task_id(request)?;
        let subagent_id = request
            .payload
            .get("subagent_id")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                error(
                    request,
                    ErrorCode::InvalidCommand,
                    "agent_subagent_get requires subagent_id",
                )
            })?;
        let nodes = self.subagent_nodes(request, &session)?;
        let flat = flatten_nodes(&nodes);
        let node = flat
            .iter()
            .find(|node| node.id == subagent_id)
            .cloned()
            .ok_or_else(|| {
                error(
                    request,
                    ErrorCode::NotFound,
                    format!("sub-agent {subagent_id} was not found in session {session}"),
                )
            })?;
        let turn_id = self.task_turn_id(&subagent_id)?;
        let messages = match turn_id {
            Some(turn) => {
                let rows = self.read_turn_messages(&turn)?;
                let index = self.turn_tool_index(&session, &turn)?;
                rows.iter()
                    .map(|row| render_message(row, None, &index))
                    .collect()
            }
            None => Vec::new(),
        };
        let tools = self
            .tool_views(&session)?
            .into_iter()
            .filter(|tool| tool.subagent_id.as_deref() == Some(subagent_id))
            .collect();
        let detail = SubAgentDetailView {
            node,
            messages,
            logs: Vec::new(),
            tools,
            todos: Vec::new(),
        };
        to_value(request, &detail)
    }

    /// `agent_todos_list`: not a durable concept in this runtime.
    ///
    /// The contract shape is `TodoItem[]`; the honest answer is an explicit
    /// `CapabilityUnsupported` that the UI renders as UNAVAILABLE, because an
    /// empty list would read as "the agent has no todos".
    pub(crate) fn agent_todos_list(
        &self,
        _request: &ControlRequest,
    ) -> Result<Value, RuntimeError> {
        Err(error(
            _request,
            ErrorCode::CapabilityUnsupported,
            "todos are not a durable concept in this runtime; the agent authors them in-chat \
             only in the mock contract",
        ))
    }

    /// `agent_tools_list`: durable tool operations of one session.
    pub(crate) fn agent_tools_list(
        &self,
        request: &ControlRequest,
    ) -> Result<Value, RuntimeError> {
        let session = task_id(request)?;
        let tools = self.tool_views(&session)?;
        to_value(request, &tools)
    }

    /// `agent_logs_list`: the durable event stream of one session, projected as
    /// log entries. Durable events are the only append-only record this runtime
    /// keeps; nothing here is synthesized from memory.
    pub(crate) fn agent_logs_list(&self, request: &ControlRequest) -> Result<Value, RuntimeError> {
        let session = task_id(request)?;
        let after = payload_u64(request, "after_seq").unwrap_or(0);
        let limit = payload_u64(request, "limit")
            .unwrap_or(DEFAULT_LOG_LIMIT)
            .clamp(1, MAX_LOG_LIMIT);
        let events = self.read_events(&session, after, limit)?;
        let entries: Vec<LogEntryView> = events
            .iter()
            .map(|event| log_entry(&session, event))
            .collect();
        to_value(request, &entries)
    }

    /// `agent_usage_get`: durable usage aggregate plus a by-model/by-tool
    /// breakdown.
    ///
    /// `requests`/`failures` come from `model_requests`; they count requests,
    /// which is what the runtime actually knows. `started_at` is the session
    /// creation time; `last_turn_at` is the newest turn update, `null` when the
    /// session never had a turn.
    pub(crate) fn agent_usage_get(
        &self,
        request: &ControlRequest,
    ) -> Result<Value, RuntimeError> {
        let session = task_id(request)?;
        let view = self
            .runtime
            .sessions
            .show(&session)
            .map_err(|app| map_app(request, app))?;
        let totals = self
            .runtime
            .models
            .usage_totals(Some(&session))
            .map_err(|app| map_app(request, app))?;
        let session_owned = session.clone();
        let (by_model, by_tool, failures) = self
            .runtime
            .core
            .storage
            .read(move |conn| {
                let requests = ModelRequestRepository.list_by_session(conn, &session_owned)?;
                let mut groups: BTreeMap<String, TokenTotalsView> = BTreeMap::new();
                let mut failures = 0u64;
                for row in &requests {
                    if row.state == "FAILED" {
                        failures += 1;
                    }
                    if let Some(usage) = ModelUsageRepository.get(conn, &row.request_id)? {
                        let totals = groups.entry(row.model_id.clone()).or_default();
                        add_usage(totals, &usage);
                    }
                }
                let operations = ToolOperationRepository.list_by_session(conn, &session_owned)?;
                let mut by_tool: BTreeMap<String, (u64, Option<u64>)> = BTreeMap::new();
                for row in &operations {
                    let entry = by_tool.entry(row.tool_id.clone()).or_insert((0, Some(0)));
                    entry.0 += 1;
                    let duration = row
                        .finished_at
                        .map(|end| (end.unix_millis() - row.created_at.unix_millis()).max(0) as u64);
                    entry.1 = match (entry.1, duration) {
                        (Some(base), Some(value)) => Some(base + value),
                        (None, _) => None,
                        (Some(_), None) => None,
                    };
                }
                Ok((
                    groups
                        .into_iter()
                        .map(|(model, totals)| ModelUsageBreakdownView { model, totals })
                        .collect::<Vec<_>>(),
                    by_tool
                        .into_iter()
                        .map(|(tool, (calls, duration_ms))| ToolUsageBreakdownView {
                            tool,
                            calls,
                            duration_ms,
                        })
                        .collect::<Vec<_>>(),
                    failures,
                ))
            })
            .map_err(|storage| map_app(request, AppError::from(storage)))?;
        let last_turn_at = view
            .turns
            .iter()
            .map(|turn| turn.updated_at.unix_millis())
            .max();
        to_value(
            request,
            &AgentUsageView {
                session_id: session.as_str().to_string(),
                totals: token_totals(&totals),
                by_model,
                by_tool,
                requests: Some(totals.requests),
                failures: Some(failures),
                started_at: view.created_at.unix_millis(),
                last_turn_at,
            },
        )
    }

    /// `agent_events_poll`: durable events after a cursor, projected onto the
    /// desktop event contract.
    ///
    /// Only `turn.created` maps onto a live event (`agent.turn.started`); every
    /// other durable kind is delivered as `agent.log.appended` with its real
    /// sequence/kind/payload. Nothing is emitted for a stream the runtime does
    /// not produce (there is no token-delta event over the pipe).
    pub(crate) fn agent_events_poll(
        &self,
        request: &ControlRequest,
    ) -> Result<Value, RuntimeError> {
        let session = task_id(request)?;
        let after = payload_u64(request, "after_seq").unwrap_or(0);
        let events = self.read_events(&session, after, MAX_EVENT_BATCH)?;
        let mut views = Vec::with_capacity(events.len());
        for event in &events {
            let at = event.occurred_at.unix_millis();
            if event.kind == "turn.created" {
                let turn_id = serde_json::from_str::<Value>(&event.payload)
                    .ok()
                    .and_then(|payload| {
                        payload
                            .get("turn_id")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                    });
                if let Some(turn_id) = turn_id {
                    views.push(DesktopEventView {
                        name: "agent.turn.started".to_string(),
                        seq: event.sequence,
                        at,
                        payload: json!({
                            "sessionId": session.as_str(),
                            "turnId": turn_id,
                            "at": at,
                        }),
                    });
                    continue;
                }
            }
            let entry = log_entry(&session, event);
            views.push(DesktopEventView {
                name: "agent.log.appended".to_string(),
                seq: event.sequence,
                at,
                payload: json!({
                    "sessionId": session.as_str(),
                    "entry": entry,
                }),
            });
        }
        to_value(request, &views)
    }

    // -- read helpers ------------------------------------------------------

    fn agent_session_detail(
        &self,
        request: &ControlRequest,
        session: &SessionId,
    ) -> Result<AgentSessionDetailView, RuntimeError> {
        let view = self
            .runtime
            .sessions
            .show(session)
            .map_err(|app| map_app(request, app))?;
        let usage = self
            .runtime
            .models
            .usage_totals(Some(session))
            .map_err(|app| map_app(request, app))?;
        let workspace_root = self
            .runtime
            .sessions
            .workspace_root(session)
            .map(|root| root.display().to_string())
            .ok();
        let session_owned = session.clone();
        let (last_message, model) = self
            .runtime
            .core
            .storage
            .read(move |conn| {
                let last = TurnMessageRepository.list_by_session(conn, &session_owned, 1)?;
                let requests = ModelRequestRepository.list_by_session(conn, &session_owned)?;
                Ok((
                    last.into_iter().next(),
                    requests.last().map(|row| row.model_id.clone()),
                ))
            })
            .map_err(|storage| map_app(request, AppError::from(storage)))?;
        let cancellable = view.turns.iter().any(|turn| turn.state.is_nonterminal());
        let elapsed_ms = if cancellable {
            Timestamp::now_utc().unix_millis() - view.created_at.unix_millis()
        } else {
            view.updated_at.unix_millis() - view.created_at.unix_millis()
        };
        let summary = AgentSessionSummaryView {
            id: session.as_str().to_string(),
            title: session_title(session),
            model,
            runtime_state: runtime_state_from_session(view.state.as_str()).to_string(),
            created_at: view.created_at.unix_millis(),
            updated_at: view.updated_at.unix_millis(),
            turn_count: view.turns.len() as u64,
            tokens: token_totals(&usage),
            active_subagents: view
                .tasks
                .iter()
                .filter(|task| !task.state.is_terminal())
                .count() as u64,
            last_message_preview: last_message
                .as_ref()
                .and_then(message_preview),
        };
        Ok(AgentSessionDetailView {
            summary,
            workspace_root,
            parent_task_id: None,
            elapsed_ms: Some(elapsed_ms),
            cancellable,
        })
    }

    fn read_messages(
        &self,
        session: &SessionId,
        before: Option<&str>,
        limit: u64,
    ) -> Result<Vec<wind_adapters::persistence::TurnMessageRow>, RuntimeError> {
        let session = session.clone();
        let before = before.map(str::to_string);
        self.runtime
            .core
            .storage
            .read(move |conn| match before.as_deref() {
                Some(cursor) => {
                    TurnMessageRepository.list_by_session_before(conn, &session, cursor, limit)
                }
                None => TurnMessageRepository.list_by_session(conn, &session, limit),
            })
            .map_err(|storage| map_app_storage(storage))
    }

    fn read_turn_messages(
        &self,
        turn: &TurnId,
    ) -> Result<Vec<wind_adapters::persistence::TurnMessageRow>, RuntimeError> {
        let turn = turn.clone();
        self.runtime
            .core
            .storage
            .read(move |conn| TurnMessageRepository.list_by_turn(conn, &turn))
            .map_err(map_app_storage)
    }

    fn read_events(
        &self,
        session: &SessionId,
        after: u64,
        limit: u64,
    ) -> Result<Vec<wind_adapters::persistence::EventRow>, RuntimeError> {
        let session = session.clone();
        self.runtime
            .core
            .storage
            .read(move |conn| EventRepository.read_after(conn, &session, after, limit))
            .map_err(map_app_storage)
    }

    fn task_turn_id(&self, task: &str) -> Result<Option<TurnId>, RuntimeError> {
        let task = wind_kernel::TaskId::new(task).map_err(|_| {
            RuntimeError::new(
                ErrorCode::Internal,
                "sub-agent id is not a canonical task id".to_string(),
                "wind_control_agent",
            )
        })?;
        let turn = self
            .runtime
            .core
            .storage
            .read(move |conn| TaskRepository.get(conn, &task))
            .map_err(map_app_storage)?;
        Ok(turn.and_then(|row| row.turn_id))
    }

    /// Tool call / result index across the turns represented in a message page.
    fn message_tool_index(
        &self,
        session: &SessionId,
        rows: &[wind_adapters::persistence::TurnMessageRow],
    ) -> Result<ToolIndex, RuntimeError> {
        let mut turns: BTreeSet<TurnId> = BTreeSet::new();
        for row in rows {
            turns.insert(row.turn_id.clone());
        }
        self.tool_index(session, &turns)
    }

    fn turn_tool_index(
        &self,
        session: &SessionId,
        turn: &TurnId,
    ) -> Result<ToolIndex, RuntimeError> {
        let turns: BTreeSet<TurnId> = [turn.clone()].into_iter().collect();
        self.tool_index(session, &turns)
    }

    fn tool_index(
        &self,
        session: &SessionId,
        turns: &BTreeSet<TurnId>,
    ) -> Result<ToolIndex, RuntimeError> {
        let turns: BTreeSet<TurnId> = turns.clone();
        let session = session.clone();
        self.runtime
            .core
            .storage
            .read(move |conn| {
                let mut by_provider: BTreeMap<String, String> = BTreeMap::new();
                let mut by_call: BTreeMap<String, (String, Option<bool>, Option<u64>)> =
                    BTreeMap::new();
                for turn in &turns {
                    for call in wind_adapters::persistence::ModelToolCallRepository
                        .list_by_turn(conn, turn)?
                    {
                        let provider = call
                            .provider_call_id
                            .clone()
                            .unwrap_or_else(|| format!("call_{}", call.tool_name));
                        by_provider.insert(provider, call.call_id.clone());
                        by_call.entry(call.call_id.clone()).or_insert((
                            call.tool_name.clone(),
                            None,
                            None,
                        ));
                    }
                }
                for row in ToolOperationRepository.list_by_session(conn, &session)? {
                    if !row
                        .turn_id
                        .as_ref()
                        .is_some_and(|turn| turns.contains(turn))
                    {
                        continue;
                    }
                    let duration = row.finished_at.map(|end| {
                        (end.unix_millis() - row.created_at.unix_millis()).max(0) as u64
                    });
                    by_call.insert(
                        row.tool_call_id.as_str().to_string(),
                        (row.tool_id.clone(), tool_ok(row.state.as_str()), duration),
                    );
                }
                Ok(ToolIndex {
                    by_provider,
                    by_call,
                })
            })
            .map_err(map_app_storage)
    }

    fn tool_views(
        &self,
        session: &SessionId,
    ) -> Result<Vec<ToolInvocationView>, RuntimeError> {
        let session_owned = session.clone();
        self.runtime
            .core
            .storage
            .read(move |conn| {
                Ok(
                    ToolOperationRepository
                        .list_by_session(conn, &session_owned)?
                        .into_iter()
                        .map(|row| tool_view(&session_owned, &row))
                        .collect::<Vec<_>>(),
                )
            })
            .map_err(map_app_storage)
    }

    fn subagent_nodes(
        &self,
        request: &ControlRequest,
        session: &SessionId,
    ) -> Result<Vec<SubAgentNodeView>, RuntimeError> {
        let session_owned = session.clone();
        let (tasks, parents, rows) = self
            .runtime
            .core
            .storage
            .read(move |conn| {
                let tasks = DelegationSnapshot.results_for_session(conn, &session_owned)?;
                let parents = DelegationSnapshot
                    .parents_for_session(conn, &session_owned)?
                    .into_iter()
                    .map(|(task, parent)| {
                        (task.as_str().to_string(), parent.as_str().to_string())
                    })
                    .collect::<BTreeMap<String, String>>();
                let rows = TaskRepository.list_by_session(conn, &session_owned)?;
                Ok((tasks, parents, rows))
            })
            .map_err(|storage| map_app(request, AppError::from(storage)))?;
        let rows: BTreeMap<String, wind_session::domain::rows::TaskRow> = rows
            .into_iter()
            .map(|row| (row.task_id.as_str().to_string(), row))
            .collect();
        let turn_ids: Vec<TurnId> = rows
            .values()
            .filter_map(|row| row.turn_id.clone())
            .collect();
        let usage = self.turn_usage(&turn_ids, request)?;
        let current_tool = self.current_tools(session)?;
        let mut nodes: Vec<SubAgentNodeView> = tasks
            .iter()
            .map(|task| {
                let id = task.task_id.as_str().to_string();
                let row = rows.get(&id);
                let (model, tokens) = row
                    .and_then(|row| row.turn_id.as_ref())
                    .and_then(|turn| usage.get(turn.as_str()))
                    .cloned()
                    .unwrap_or_default();
                let role = task
                    .role
                    .clone()
                    .unwrap_or_else(|| "IMPLEMENTER".to_string());
                let terminal = is_terminal_task(&task.state);
                SubAgentNodeView {
                    id: id.clone(),
                    session_id: session.as_str().to_string(),
                    parent_id: parents.get(&id).cloned(),
                    name: role_name(&role),
                    role,
                    model,
                    state: runtime_state_from_task(&task.state),
                    task: task.goal.clone(),
                    tokens,
                    current_tool: current_tool.get(&id).cloned(),
                    started_at: row.map(|row| row.created_at.unix_millis()).unwrap_or(0),
                    ended_at: if terminal {
                        row.map(|row| row.updated_at.unix_millis())
                    } else {
                        None
                    },
                    children: Vec::new(),
                }
            })
            .collect();
        nodes.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(nest_nodes(nodes))
    }

    /// The newest non-terminal tool operation per delegated task, which is what
    /// the sub-agent is inside right now. A terminal operation is history and
    /// belongs to `tools`, not to `currentTool`.
    fn current_tools(&self, session: &SessionId) -> Result<BTreeMap<String, String>, RuntimeError> {
        let session = session.clone();
        self.runtime
            .core
            .storage
            .read(move |conn| {
                let mut out: BTreeMap<String, String> = BTreeMap::new();
                for row in ToolOperationRepository.list_by_session(conn, &session)? {
                    let Some(task) = row.task_id.as_ref() else {
                        continue;
                    };
                    if row.finished_at.is_some() {
                        continue;
                    }
                    out.insert(task.as_str().to_string(), row.tool_id.clone());
                }
                Ok(out)
            })
            .map_err(map_app_storage)
    }

    /// Summed model usage and latest model id per turn.
    fn turn_usage(
        &self,
        turns: &[TurnId],
        request: &ControlRequest,
    ) -> Result<BTreeMap<String, (Option<String>, TokenTotalsView)>, RuntimeError> {
        let turns: Vec<TurnId> = turns.to_vec();
        self.runtime
            .core
            .storage
            .read(move |conn| {
                let mut out: BTreeMap<String, (Option<String>, TokenTotalsView)> = BTreeMap::new();
                for turn in &turns {
                    let requests = ModelRequestRepository.list_by_turn(conn, turn)?;
                    let entry = out.entry(turn.as_str().to_string()).or_default();
                    for row in &requests {
                        entry.0 = Some(row.model_id.clone());
                        if let Some(usage) = ModelUsageRepository.get(conn, &row.request_id)? {
                            add_usage(&mut entry.1, &usage);
                        }
                    }
                }
                Ok(out)
            })
            .map_err(|storage| map_app(request, AppError::from(storage)))
    }
}

fn map_app_storage(storage: wind_platform::database::StorageError) -> RuntimeError {
    RuntimeError::new(storage.code(), storage.to_string(), "wind_control_agent")
}

// ---------------------------------------------------------------------------
// Payload helpers
// ---------------------------------------------------------------------------

fn payload_u64(request: &ControlRequest, field: &str) -> Option<u64> {
    request.payload.get(field).and_then(Value::as_u64)
}

fn session_id_from_receipt(
    request: &ControlRequest,
    receipt: &wind_protocol::CommandReceipt,
) -> Result<SessionId, RuntimeError> {
    if let Some(rejection) = &receipt.error {
        return Err(rejection.clone());
    }
    let raw = receipt
        .result
        .as_ref()
        .and_then(|value| value.get("session_id"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            error(
                request,
                ErrorCode::Internal,
                "session.create receipt is missing session_id",
            )
        })?;
    SessionId::new(raw).map_err(|id| {
        error(
            request,
            ErrorCode::Internal,
            format!("session.create returned an invalid id: {id}"),
        )
    })
}

#[cfg(test)]
mod tests;
