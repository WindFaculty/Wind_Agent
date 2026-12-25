//! Turns the log of a session into what a session screen shows.
//!
//! The same code reads a stored log and follows a running session, so a
//! snapshot plus later events always equals a later snapshot.

use std::collections::{HashMap, HashSet};

use windagent_api_v4::ns::session::{
    ActivityKind, Citation, FileChange, FileChangeKind, Item, ItemBody, MessageOrigin, ModelCall,
    ModelCallState, RoutingDecision, SafetyVerdict, Session, SessionEvent, Spec, SubagentState,
    Todo, TokenUsage, ToolStatus,
};
use windagent_api_v4::ns::turn::{Turn, TurnState};
use windagent_api_v4::value::{ItemId, SafeU64, TurnId};
use windagent_session_api::SessionUpdate;

use super::{convert, error};

/// Sessions in a shared VM reach their model through the host under this name.
const GUEST_GATEWAY: &str = "guest-gateway";

struct Entry {
    /// Place in the log, which is also the cursor of the item.
    seq: u64,
    item: Item,
}

pub struct History {
    pub session: Session,
    /// Newest update that is included.
    pub last_seq: u64,
    entries: Vec<Entry>,
    turns: Vec<Turn>,
    pub todos: Vec<Todo>,
    call: Option<ModelCall>,
    /// Tool call of the question that waits for an answer, by question.
    asked: HashMap<String, String>,
    /// Messages that were said or read aloud in a voice call.
    pub spoken: HashSet<String>,
}

pub struct Page {
    pub items: Vec<Item>,
    pub turns: Vec<Turn>,
    /// Older items exist before this position.
    pub before: Option<u64>,
}

impl History {
    pub fn new(session: Session) -> Self {
        Self {
            session,
            last_seq: 0,
            entries: Vec::new(),
            turns: Vec::new(),
            todos: Vec::new(),
            call: None,
            asked: HashMap::new(),
            spoken: HashSet::new(),
        }
    }

    pub fn page(&self, before: Option<u64>, limit: usize) -> Page {
        let end = before.map_or(self.entries.len(), |before| {
            self.entries.partition_point(|entry| entry.seq < before)
        });
        let start = end.saturating_sub(limit);
        let shown = &self.entries[start..end];
        let turns = self
            .turns
            .iter()
            .filter(|turn| {
                self.session.active_turn_id.as_ref() == Some(&turn.turn_id)
                    || shown
                        .iter()
                        .any(|entry| entry.item.turn_id.as_ref() == Some(&turn.turn_id))
            })
            .cloned()
            .collect();
        Page {
            items: shown.iter().map(|entry| entry.item.clone()).collect(),
            turns,
            before: (start > 0).then(|| shown.first().map_or(0, |entry| entry.seq)),
        }
    }

    pub fn turn(&self, id: &str) -> Option<&Turn> {
        self.turns
            .iter()
            .rev()
            .find(|turn| turn.turn_id.as_str() == id)
    }

    /// Name of the tool behind a call.
    pub fn tool(&self, call_id: &str) -> Option<&str> {
        let at = self.tool_at(call_id)?;
        match &self.entries[at].item.body {
            ItemBody::ToolCall { tool, .. } => Some(tool),
            _ => None,
        }
    }

    /// Shows a turn as stopping until the log says how it ended.
    pub fn cancelling(&mut self, turn_id: &str, events: &mut Vec<SessionEvent>) {
        if let Some(turn) = self.turn_mut(turn_id)
            && turn.state == TurnState::Running
        {
            turn.state = TurnState::Cancelling;
            events.push(SessionEvent::TurnUpdated(turn.clone()));
        }
    }

    /// Ends a compaction that was given up, which the log does not record.
    pub fn abandon_compaction(&mut self, events: &mut Vec<SessionEvent>) {
        for entry in &mut self.entries {
            if !entry.item.complete && matches!(entry.item.body, ItemBody::Compaction { .. }) {
                entry.item.complete = true;
                events.push(SessionEvent::ItemUpdated(entry.item.clone()));
            }
        }
    }

    /// Shows that an answer was read aloud.
    pub fn read_aloud(&mut self, item_id: &str, events: &mut Vec<SessionEvent>) {
        self.spoken.insert(item_id.to_owned());
        let Some(at) = self.at(item_id) else { return };
        let item = &mut self.entries[at].item;
        if let ItemBody::AssistantMessage { spoken, .. } = &mut item.body
            && !std::mem::replace(spoken, true)
        {
            events.push(SessionEvent::ItemUpdated(item.clone()));
        }
    }

    /// Adds one update of the log and reports what changed on the screen.
    pub fn apply(
        &mut self,
        seq: u64,
        at_ms: i64,
        update: SessionUpdate,
        events: &mut Vec<SessionEvent>,
    ) {
        self.last_seq = seq;
        let mut log = Change {
            history: self,
            seq,
            at: convert::time(at_ms),
            events,
        };
        match update {
            SessionUpdate::TurnStarted {
                turn_id, model_ref, ..
            } => log.turn_started(turn_id.0.into(), model_ref),
            SessionUpdate::TurnCompleted {
                turn_id,
                state,
                error,
                ..
            } => log.turn_ended(turn_id.as_str(), state, error.as_deref()),
            SessionUpdate::UserMessage {
                item_id,
                content,
                system,
                activity_title,
                activity_ok,
            } => {
                if let Some(title) = activity_title {
                    log.add(
                        item_id.0,
                        true,
                        ItemBody::Activity {
                            kind: ActivityKind::Orchestration,
                            title: title.clone(),
                            detail: None,
                            ok: activity_ok.unwrap_or(true),
                        },
                    );
                } else {
                    let spoken = log.history.spoken.contains(item_id.as_str());
                    log.add(
                        item_id.0,
                        true,
                        ItemBody::UserMessage {
                            content: convert::content(content),
                            origin: if system.unwrap_or(false) {
                                MessageOrigin::System
                            } else {
                                MessageOrigin::User
                            },
                            spoken,
                        },
                    );
                }
            }
            SessionUpdate::AgentMessageChunk { item_id, text } => {
                let spoken = log.history.spoken.contains(item_id.as_str());
                log.text(
                    item_id.0,
                    text,
                    ItemBody::AssistantMessage {
                        text: String::new(),
                        spoken,
                    },
                );
            }
            SessionUpdate::AgentReasoningChunk { item_id, text } => log.text(
                item_id.0,
                text,
                ItemBody::Reasoning {
                    text: String::new(),
                },
            ),
            SessionUpdate::ItemCompleted { item_id, .. } => {
                if let Some(at) = log.history.at(item_id.as_str())
                    && !log.history.entries[at].item.complete
                    && !matches!(log.history.entries[at].item.body, ItemBody::ToolCall { .. })
                {
                    log.edit(at, |item| item.complete = true);
                }
            }
            SessionUpdate::ToolCall {
                item_id,
                tool_call_id,
                tool,
                title,
                kind,
                args_preview,
            } => {
                let title = subject(&tool, title);
                log.add(
                    item_id.0,
                    false,
                    ItemBody::ToolCall {
                        tool_call_id: tool_call_id.0.into(),
                        tool,
                        title,
                        kind: convert::tool_kind(kind),
                        status: ToolStatus::Pending,
                        args_preview,
                        output_preview: None,
                        output: None,
                        citations: None,
                        verdict: None,
                    },
                );
            }
            SessionUpdate::ToolCallUpdate {
                tool_call_id,
                status: new,
                output_preview: preview,
                content_ref,
                citations: found,
            } => log.edit_tool(tool_call_id.as_str(), |item| {
                item.complete = !matches!(
                    new,
                    windagent_session_api::ToolStatus::Pending
                        | windagent_session_api::ToolStatus::Running
                );
                let ItemBody::ToolCall {
                    status,
                    output_preview,
                    output,
                    citations,
                    ..
                } = &mut item.body
                else {
                    return;
                };
                // The tool reports a refusal as a failure.
                if !(*status == ToolStatus::Denied
                    && new == windagent_session_api::ToolStatus::Failed)
                {
                    *status = tool_status(new);
                }
                if preview.is_some() {
                    *output_preview = preview;
                }
                if let Some(content) = content_ref {
                    *output = Some(content.0.into());
                }
                if let Some(found) = found {
                    *citations = Some(found.into_iter().map(citation).collect());
                }
            }),
            SessionUpdate::PermissionRequested {
                request_id,
                tool_call_id,
                ..
            } => {
                log.history
                    .asked
                    .insert(request_id.0, tool_call_id.0.clone());
                log.edit_tool(tool_call_id.as_str(), |item| {
                    if let ItemBody::ToolCall { status, .. } = &mut item.body {
                        *status = ToolStatus::WaitingApproval;
                    }
                });
            }
            SessionUpdate::PermissionResolved {
                request_id,
                decision,
                by,
            } => {
                let call_id = log.history.asked.remove(request_id.as_str());
                // A cancelled question ends with its turn.
                if let (Some(call_id), windagent_policy_api::PermissionResolvedBy::User) =
                    (call_id, by)
                {
                    log.edit_tool(&call_id, |item| {
                        if let ItemBody::ToolCall { status, .. } = &mut item.body {
                            *status = match decision {
                                windagent_policy_api::PermissionDecision::AllowOnce => {
                                    ToolStatus::Running
                                }
                                windagent_policy_api::PermissionDecision::Deny => {
                                    ToolStatus::Denied
                                }
                            };
                        }
                    });
                }
            }
            SessionUpdate::SafetyVerdict {
                tool_call_id,
                verdict: decision,
                category,
                reason,
                model,
                latency_ms,
                ..
            } => log.edit_tool(tool_call_id.as_str(), |item| {
                if let ItemBody::ToolCall { verdict, .. } = &mut item.body {
                    *verdict = Some(SafetyVerdict {
                        allowed: decision == windagent_gateway_api::VerdictKind::Allow,
                        category,
                        reason,
                        model,
                        latency_ms: convert::num(latency_ms),
                    });
                }
            }),
            SessionUpdate::ChangesetApplied {
                changeset_id,
                files,
                ..
            } => log.add(
                format!("change:{changeset_id}"),
                true,
                ItemBody::Change {
                    change_id: changeset_id.0.into(),
                    files: files.into_iter().map(file_change).collect(),
                },
            ),
            SessionUpdate::ModelCallStarted {
                call_id,
                provider_id,
                model_id,
                ..
            } => log.call(ModelCall {
                call_id: call_id.0.into(),
                provider_id: provider_id.0.into(),
                model_id: model_id.0.into(),
                state: ModelCallState::Running,
                attempt: 1,
                max_attempts: None,
                retry_delay_ms: None,
                reason: None,
                usage: None,
            }),
            SessionUpdate::ModelCallRetrying {
                call_id,
                provider_id,
                model_id,
                attempt,
                max_attempts,
                delay_ms,
                reason,
            } => log.call(ModelCall {
                call_id: call_id.0.into(),
                provider_id: provider_id.0.into(),
                model_id: model_id.0.into(),
                state: ModelCallState::Retrying,
                attempt: small(attempt),
                max_attempts: max_attempts.map(small),
                retry_delay_ms: Some(convert::num(delay_ms)),
                reason: Some(reason),
                usage: None,
            }),
            SessionUpdate::ModelCallFinished {
                call_id,
                usage,
                error,
                ..
            } => {
                if let Some(mut call) = log
                    .history
                    .call
                    .take()
                    .filter(|call| call.call_id.as_str() == call_id.as_str())
                {
                    call.state = if error.is_some() {
                        ModelCallState::Failed
                    } else {
                        ModelCallState::Completed
                    };
                    call.retry_delay_ms = None;
                    call.reason = error;
                    call.usage = usage.map(|usage| TokenUsage {
                        input_tokens: convert::num(usage.input_tokens),
                        output_tokens: convert::num(usage.output_tokens),
                        reasoning_tokens: convert::num(usage.reasoning_tokens),
                        cached_tokens: convert::num(usage.cache_tokens),
                    });
                    log.call(call);
                }
            }
            SessionUpdate::RoutingDecided {
                turn_id,
                chosen,
                cause,
                note,
                ..
            } => log
                .events
                .push(SessionEvent::RoutingDecided(RoutingDecision {
                    turn_id: turn_id.0.into(),
                    chosen: convert::model_ref(chosen),
                    cause: convert::routing_cause(cause),
                    note,
                })),
            SessionUpdate::ModelChanged { model_ref, .. } => {
                if model_ref.provider_id.as_str() != GUEST_GATEWAY {
                    log.history.session.model_ref = convert::model_ref(model_ref);
                    log.session_changed();
                }
            }
            SessionUpdate::ModeChanged { mode, .. } => {
                log.history.session.mode = convert::mode(mode);
                log.session_changed();
            }
            SessionUpdate::CompactionStarted { tokens_before } => {
                let id = log.id("compaction");
                log.add(
                    id,
                    false,
                    ItemBody::Compaction {
                        tokens_before: convert::num(tokens_before),
                        tokens_after: None,
                    },
                );
            }
            SessionUpdate::CompactionCompleted {
                tokens_before,
                tokens_after,
                ..
            } => {
                let body = ItemBody::Compaction {
                    tokens_before: convert::num(tokens_before),
                    tokens_after: Some(convert::num(tokens_after)),
                };
                let open = log.history.entries.iter().rposition(|entry| {
                    !entry.item.complete && matches!(entry.item.body, ItemBody::Compaction { .. })
                });
                match open {
                    Some(at) => log.edit(at, |item| {
                        item.complete = true;
                        item.body = body;
                    }),
                    None => {
                        let id = log.id("compaction");
                        log.add(id, true, body);
                    }
                }
            }
            SessionUpdate::TodoUpdated { items } => {
                let todos: Vec<_> = items
                    .into_iter()
                    .map(|item| Todo {
                        text: item.text,
                        done: item.done,
                    })
                    .collect();
                log.history.todos.clone_from(&todos);
                log.events.push(SessionEvent::TodoUpdated { todos });
            }
            SessionUpdate::PlanProposed {
                plan_id,
                path,
                title,
                text,
            } => log.add(
                format!("plan:{plan_id}"),
                true,
                ItemBody::Plan {
                    plan_id,
                    path,
                    title,
                    text,
                    executed_in: None,
                },
            ),
            SessionUpdate::PlanExecuted {
                plan_id,
                target_session_id,
                ..
            } => {
                if let Some(at) = log.history.at(&format!("plan:{plan_id}")) {
                    log.edit(at, |item| {
                        if let ItemBody::Plan { executed_in, .. } = &mut item.body {
                            *executed_in = Some(target_session_id.0.into());
                        }
                    });
                }
            }
            SessionUpdate::SpecUpdated {
                spec_id,
                requirements_path,
                design_path,
                tasks_path,
                tasks,
            } => log.events.push(SessionEvent::SpecUpdated(Spec {
                spec_id,
                requirements_path,
                design_path,
                tasks_path,
                tasks: convert::spec_tasks(tasks),
            })),
            SessionUpdate::SubagentStarted {
                child_session_id,
                agent,
                task,
                started_ms,
                ..
            } => log.add(
                format!("subagent:{child_session_id}"),
                false,
                ItemBody::Subagent {
                    session_id: child_session_id.0.into(),
                    agent,
                    task,
                    state: SubagentState::Running,
                    started_ms: started_ms.map(convert::num),
                    finished_ms: None,
                },
            ),
            SessionUpdate::SubagentFinished {
                child_session_id,
                status,
                finished_ms: ended,
                ..
            } => {
                if let Some(at) = log.history.at(&format!("subagent:{child_session_id}")) {
                    log.edit(at, |item| {
                        item.complete = true;
                        if let ItemBody::Subagent {
                            state, finished_ms, ..
                        } = &mut item.body
                        {
                            *state = subagent_state(&status);
                            *finished_ms = ended.map(convert::num);
                        }
                    });
                }
            }
            SessionUpdate::SkillActivated {
                skill_name, path, ..
            } => log.activity(ActivityKind::Skill, skill_name, Some(path), true),
            SessionUpdate::HookRan {
                event,
                hook_id,
                outcome,
                summary,
                ..
            } => log.activity(
                ActivityKind::Hook,
                format!("{event} · {hook_id}"),
                summary,
                outcome == windagent_extension_api::HookOutcome::Ran,
            ),
            SessionUpdate::MemoryUpdated {
                memory_id, action, ..
            } => log.activity(
                ActivityKind::Memory,
                memory_action(action).to_owned(),
                Some(memory_id),
                true,
            ),
            SessionUpdate::CheckpointCreated {
                checkpoint_id,
                files_changed,
                ..
            } => log.add(
                format!("checkpoint:{checkpoint_id}"),
                true,
                ItemBody::Checkpoint {
                    checkpoint_id: checkpoint_id.into(),
                    files_changed: convert::num(files_changed),
                },
            ),
            SessionUpdate::Rewound {
                checkpoint_id,
                scope,
                cutoff_seq,
                rescue_checkpoint_id,
            } => {
                if let Some(cutoff) = cutoff_seq {
                    log.remove_after(cutoff.get());
                }
                let id = log.id("rewind");
                log.add(
                    id,
                    true,
                    ItemBody::Rewind {
                        checkpoint_id: checkpoint_id.into(),
                        scope: convert::rewind_scope(scope),
                        rescue_checkpoint_id: rescue_checkpoint_id.map(Into::into),
                    },
                );
            }
            // Shown by the browser's own screen.
            SessionUpdate::BrowserStep { .. } => {}
        }
    }

    fn at(&self, item_id: &str) -> Option<usize> {
        self.entries
            .iter()
            .rposition(|entry| entry.item.item_id.as_str() == item_id)
    }

    fn tool_at(&self, call_id: &str) -> Option<usize> {
        self.entries.iter().rposition(|entry| {
            matches!(&entry.item.body, ItemBody::ToolCall { tool_call_id, .. }
                if tool_call_id.as_str() == call_id)
        })
    }

    fn turn_mut(&mut self, id: &str) -> Option<&mut Turn> {
        self.turns
            .iter_mut()
            .rev()
            .find(|turn| turn.turn_id.as_str() == id)
    }
}

/// One update while it is applied.
struct Change<'a> {
    history: &'a mut History,
    seq: u64,
    at: SafeU64,
    events: &'a mut Vec<SessionEvent>,
}

impl Change<'_> {
    /// Id of an item that the log does not name; the same every time it is read.
    fn id(&self, kind: &str) -> String {
        format!("{kind}:{}", self.seq)
    }

    fn add(&mut self, id: String, complete: bool, body: ItemBody) {
        let item = Item {
            item_id: ItemId(id),
            turn_id: self.history.session.active_turn_id.clone(),
            created_ms: Some(self.at),
            complete,
            body,
        };
        if let Some(at) = self.history.at(item.item_id.as_str()) {
            self.edit(at, |old| *old = item);
            return;
        }
        self.events.push(SessionEvent::ItemAdded(item.clone()));
        self.history.entries.push(Entry {
            seq: self.seq,
            item,
        });
    }

    fn edit(&mut self, at: usize, change: impl FnOnce(&mut Item)) {
        let item = &mut self.history.entries[at].item;
        change(item);
        self.events.push(SessionEvent::ItemUpdated(item.clone()));
    }

    fn edit_tool(&mut self, call_id: &str, change: impl FnOnce(&mut Item)) {
        if let Some(at) = self.history.tool_at(call_id) {
            self.edit(at, change);
        }
    }

    fn text(&mut self, id: String, chunk: String, empty: ItemBody) {
        if self.history.at(&id).is_none() {
            self.add(id.clone(), false, empty);
        }
        let Some(at) = self.history.at(&id) else {
            return;
        };
        if let ItemBody::AssistantMessage { text, .. } | ItemBody::Reasoning { text } =
            &mut self.history.entries[at].item.body
        {
            text.push_str(&chunk);
            self.events.push(SessionEvent::ItemText {
                item_id: ItemId(id),
                text: chunk,
            });
        }
    }

    fn activity(&mut self, kind: ActivityKind, title: String, detail: Option<String>, ok: bool) {
        let id = self.id("activity");
        self.add(
            id,
            true,
            ItemBody::Activity {
                kind,
                title,
                detail,
                ok,
            },
        );
    }

    fn call(&mut self, call: ModelCall) {
        self.history.call = Some(call.clone());
        self.events.push(SessionEvent::ModelCallUpdated(call));
    }

    fn remove_after(&mut self, cutoff: u64) {
        let from = self
            .history
            .entries
            .partition_point(|entry| entry.seq <= cutoff);
        let item_ids: Vec<_> = self
            .history
            .entries
            .drain(from..)
            .map(|entry| entry.item.item_id)
            .collect();
        if !item_ids.is_empty() {
            self.events.push(SessionEvent::ItemRemoved { item_ids });
        }
    }

    fn session_changed(&mut self) {
        self.history.session.updated_ms = self.at;
        self.events
            .push(SessionEvent::SessionUpdated(self.history.session.clone()));
    }

    fn turn_started(&mut self, turn_id: TurnId, model: windagent_types::ModelRef) {
        let session = &mut self.history.session;
        if model.provider_id.as_str() != GUEST_GATEWAY {
            session.model_ref = convert::model_ref(model);
        }
        session.active_turn_id = Some(turn_id.clone());
        session.last_turn_state = Some(TurnState::Running);
        let turn = Turn {
            turn_id,
            session_id: session.session_id.clone(),
            state: TurnState::Running,
            model_ref: session.model_ref.clone(),
            started_ms: Some(self.at),
            finished_ms: None,
            error: None,
        };
        self.history.turns.push(turn.clone());
        self.events.push(SessionEvent::TurnUpdated(turn));
        self.session_changed();
    }

    fn turn_ended(
        &mut self,
        id: &str,
        state: windagent_session_api::TurnState,
        error: Option<&str>,
    ) {
        let state = convert::turn_state(state);
        self.close_items(id);
        let at = self.at;
        if let Some(turn) = self.history.turn_mut(id) {
            turn.state = state;
            turn.finished_ms = Some(at);
            turn.error = error.map(error::from_turn);
            let turn = turn.clone();
            self.events.push(SessionEvent::TurnUpdated(turn));
        }
        let session = &mut self.history.session;
        if session
            .active_turn_id
            .as_ref()
            .is_none_or(|active| active.as_str() == id)
        {
            session.active_turn_id = None;
            session.last_turn_state = Some(state);
        }
        self.session_changed();
    }

    /// Nothing of a turn keeps running after it ended.
    fn close_items(&mut self, turn_id: &str) {
        for at in 0..self.history.entries.len() {
            let item = &self.history.entries[at].item;
            if item.complete || item.turn_id.as_ref().map(TurnId::as_str) != Some(turn_id) {
                continue;
            }
            self.edit(at, |item| {
                item.complete = true;
                match &mut item.body {
                    ItemBody::ToolCall { status, .. } => *status = ToolStatus::Cancelled,
                    ItemBody::Subagent { state, .. } => *state = SubagentState::Cancelled,
                    _ => {}
                }
            });
        }
    }
}

/// What the call works on. The screen names the action itself, by `kind`.
fn subject(tool: &str, title: String) -> String {
    match title
        .strip_prefix(tool)
        .and_then(|rest| rest.strip_prefix(": "))
    {
        Some(subject) => subject.to_owned(),
        None => title,
    }
}

fn tool_status(status: windagent_session_api::ToolStatus) -> ToolStatus {
    match status {
        windagent_session_api::ToolStatus::Pending => ToolStatus::Pending,
        windagent_session_api::ToolStatus::Running => ToolStatus::Running,
        windagent_session_api::ToolStatus::Completed => ToolStatus::Completed,
        windagent_session_api::ToolStatus::Failed => ToolStatus::Failed,
        windagent_session_api::ToolStatus::Denied => ToolStatus::Denied,
        windagent_session_api::ToolStatus::Cancelled => ToolStatus::Cancelled,
    }
}

fn subagent_state(status: &str) -> SubagentState {
    match status {
        "completed" => SubagentState::Completed,
        "cancelled" | "interrupted" => SubagentState::Cancelled,
        _ => SubagentState::Failed,
    }
}

fn citation(citation: windagent_gateway_api::SearchCitation) -> Citation {
    Citation {
        number: small(citation.n),
        title: citation.title,
        url: citation.url,
        date: citation.date,
    }
}

fn file_change(file: windagent_workspace_api::ChangeSetFileChange) -> FileChange {
    FileChange {
        path: file.path,
        kind: match file.status {
            windagent_workspace_api::FileChangeStatus::Added => FileChangeKind::Created,
            windagent_workspace_api::FileChangeStatus::Modified => FileChangeKind::Modified,
            windagent_workspace_api::FileChangeStatus::Deleted => FileChangeKind::Deleted,
            windagent_workspace_api::FileChangeStatus::Renamed => FileChangeKind::Renamed,
        },
        old_path: None,
        added_lines: convert::num(file.added),
        removed_lines: convert::num(file.removed),
    }
}

fn memory_action(action: windagent_memory_api::MemoryAction) -> &'static str {
    match action {
        windagent_memory_api::MemoryAction::Added => "Đã nhớ thêm",
        windagent_memory_api::MemoryAction::Updated => "Đã sửa ghi nhớ",
        windagent_memory_api::MemoryAction::Deleted => "Đã xóa ghi nhớ",
        windagent_memory_api::MemoryAction::Merged => "Đã gộp ghi nhớ",
        windagent_memory_api::MemoryAction::Undone => "Đã hoàn tác ghi nhớ",
    }
}

fn small(value: windagent_types::SafeU64) -> u32 {
    u32::try_from(value.get()).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use windagent_api_v4::ns::session::{Execution, Permission, SessionMode};
    use windagent_api_v4::value::ModelRef;

    use super::*;

    fn history(updates: &[serde_json::Value]) -> (History, Vec<SessionEvent>) {
        let mut history = History::new(Session {
            session_id: "s1".into(),
            workspace_id: "w1".into(),
            title: None,
            mode: SessionMode::Normal,
            model_ref: ModelRef {
                provider_id: "p".into(),
                model_id: "m".into(),
            },
            execution: Execution::Host,
            permission: Permission::AskRisky,
            max_workers: None,
            orchestration_run_id: None,
            active_turn_id: None,
            last_turn_state: None,
            parent_session_id: None,
            created_ms: SafeU64::new(1),
            updated_ms: SafeU64::new(1),
        });
        let mut events = Vec::new();
        for (at, update) in updates.iter().enumerate() {
            let update = serde_json::from_value(update.clone()).expect("a session update");
            history.apply(at as u64 + 1, at as i64 + 10, update, &mut events);
        }
        (history, events)
    }

    fn status(history: &History) -> ToolStatus {
        history
            .entries
            .iter()
            .find_map(|entry| match &entry.item.body {
                ItemBody::ToolCall { status, .. } => Some(*status),
                _ => None,
            })
            .expect("a tool call")
    }

    fn asked(decision: &str, by: &str) -> Vec<serde_json::Value> {
        vec![
            json!({ "type": "tool_call", "item_id": "i1", "tool_call_id": "c1", "tool": "exec", "kind": "exec",
                    "title": "git push", "args_preview": "{}" }),
            json!({ "type": "permission_requested", "request_id": "r1", "tool_call_id": "c1",
                    "category": "git_remote_or_reset", "summary": "git push", "paths": [],
                    "approval_token": "t", "expires": "turn_end" }),
            json!({ "type": "permission_resolved", "request_id": "r1", "decision": decision,
                    "by": by }),
        ]
    }

    #[test]
    fn a_refused_call_stays_denied() {
        let mut updates = asked("deny", "user");
        updates.push(json!({ "type": "tool_call_update", "tool_call_id": "c1",
                             "status": "failed", "output_preview": "Bị từ chối" }));
        assert_eq!(status(&history(&updates).0), ToolStatus::Denied);
    }

    #[test]
    fn an_allowed_call_runs_again() {
        assert_eq!(
            status(&history(&asked("allow_once", "user")).0),
            ToolStatus::Running
        );
        assert_eq!(
            status(&history(&asked("deny", "cancel")).0),
            ToolStatus::WaitingApproval
        );
    }
}
