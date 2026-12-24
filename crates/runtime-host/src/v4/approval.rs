//! `approval.*`: one inbox for the questions of chat turns and of background
//! work, which v3 keeps in two places.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde_json::Value;
use windagent_api_v4::error::{ApiError, ErrorCode};
use windagent_api_v4::ns::approval::{
    Approval, ApprovalCategory, ApprovalDecide, ApprovalDecideParams, ApprovalDecision,
    ApprovalEvent, ApprovalList, ApprovalListParams, ApprovalListResult, ApprovalSource,
    ApprovalState, ApprovalTopic,
};
use windagent_api_v4::value::{Cursor, Empty};
use windagent_protocol::v3::{
    self, PermissionCategory, PermissionDecision, PermissionResolvedBy, SessionUpdate,
};
use windagent_rpc::Router;

use super::{Bridge, Result, convert, error, notification, session, turn};
use crate::base::notify::HostEvent;

/// Answered approvals that stay in the list. They are not kept over a restart.
const MAX_ANSWERED: usize = 500;

/// Where the answer goes.
#[derive(Clone)]
enum Asker {
    Turn {
        request_id: v3::RequestId,
        token: String,
    },
    /// A background run, a worker or the review of a company task.
    Run(v3::ApprovalsDecideParams),
}

struct Entry {
    approval: Approval,
    asker: Asker,
}

#[derive(Default)]
pub struct Approvals {
    /// Approvals are published while this is held, so a list agrees with its
    /// watermark.
    entries: Mutex<HashMap<String, Entry>>,
    /// Held while the questions of background work are read or answered, so a
    /// list from before an answer cannot bring the question back.
    background: tokio::sync::Mutex<()>,
}

pub fn register(router: &mut Router<Bridge>) {
    router
        .handle::<ApprovalList, _, _>(|bridge, params| async move { list(&bridge, params).await });
    router.handle::<ApprovalDecide, _, _>(
        |bridge, params| async move { decide(&bridge, params).await },
    );
}

pub async fn project(bridge: &Arc<Bridge>, event: &HostEvent) {
    match event {
        HostEvent::Session(notification) => {
            let session_id = notification.session_id.as_str();
            match &notification.update {
                SessionUpdate::PermissionRequested { .. } => {
                    ask(bridge, session_id, &notification.update).await;
                }
                SessionUpdate::PermissionResolved {
                    request_id,
                    decision,
                    by,
                } => {
                    let state = match (by, decision) {
                        (PermissionResolvedBy::Cancel, _) => ApprovalState::Cancelled,
                        (_, PermissionDecision::AllowOnce) => ApprovalState::Allowed,
                        (_, PermissionDecision::Deny) => ApprovalState::Denied,
                    };
                    bridge
                        .approvals
                        .lock()
                        .resolve(bridge, state, |id, _| id == request_id.as_str());
                }
                SessionUpdate::TurnCompleted { turn_id, .. } => {
                    bridge.approvals.lock().resolve(
                        bridge,
                        ApprovalState::Cancelled,
                        |_, entry| {
                            let source = &entry.approval.source;
                            matches!(entry.asker, Asker::Turn { .. })
                                && source
                                    .session_id
                                    .as_ref()
                                    .is_some_and(|id| id.as_str() == session_id)
                                && source
                                    .turn_id
                                    .as_ref()
                                    .is_some_and(|id| id.as_str() == turn_id.as_str())
                        },
                    );
                }
                _ => {}
            }
        }
        HostEvent::Approvals => {
            // Not here: an answer in progress would hold up every event.
            let bridge = Arc::clone(bridge);
            tokio::spawn(async move {
                if let Err(error) = refresh(&bridge).await {
                    eprintln!("windagent-runtime-host: api v4: {}", error.message);
                }
            });
        }
        _ => {}
    }
}

impl Approvals {
    fn lock(&self) -> Entries<'_> {
        Entries(self.entries.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// Approvals waiting for an answer right now, for the overview.
pub(super) fn pending_count(bridge: &Bridge) -> u32 {
    let entries = bridge.approvals.lock();
    u32::try_from(
        entries
            .0
            .values()
            .filter(|entry| entry.approval.state == ApprovalState::Pending)
            .count(),
    )
    .unwrap_or(u32::MAX)
}

struct Entries<'a>(MutexGuard<'a, HashMap<String, Entry>>);

impl Entries<'_> {
    fn add(&mut self, bridge: &Bridge, entry: Entry) {
        let event = ApprovalEvent::Requested(entry.approval.clone());
        notification::approval_requested(bridge, &entry.approval);
        self.0.insert(entry.approval.approval_id.0.clone(), entry);
        bridge.hub.publish::<ApprovalTopic>(None, &event);
    }

    /// Ends the waiting approvals that `which` picks.
    fn resolve(
        &mut self,
        bridge: &Bridge,
        state: ApprovalState,
        which: impl Fn(&str, &Entry) -> bool,
    ) {
        for (id, entry) in self.0.iter_mut() {
            if entry.approval.state != ApprovalState::Pending || !which(id, entry) {
                continue;
            }
            entry.approval.state = state;
            entry.approval.decided_ms = Some(convert::time(convert::now_ms()));
            bridge
                .hub
                .publish::<ApprovalTopic>(None, &ApprovalEvent::Resolved(entry.approval.clone()));
            notification::approval_resolved(bridge, id);
        }
        self.forget_old();
    }

    fn forget_old(&mut self) {
        let mut answered: Vec<_> = self
            .0
            .iter()
            .filter_map(|(id, entry)| Some((entry.approval.decided_ms?, id.clone())))
            .collect();
        if answered.len() > MAX_ANSWERED {
            answered.sort_unstable();
            for (_, id) in &answered[..answered.len() - MAX_ANSWERED] {
                self.0.remove(id);
            }
        }
    }
}

async fn ask(bridge: &Bridge, session_id: &str, update: &SessionUpdate) {
    let SessionUpdate::PermissionRequested {
        request_id,
        tool_call_id,
        category,
        summary,
        paths,
        command,
        approval_token,
        ..
    } = update
    else {
        return;
    };
    let actor = bridge.state.session(&session_id.into());
    let (turn_id, tool) = session::asking(bridge, session_id, tool_call_id.as_str()).await;
    bridge.approvals.lock().add(
        bridge,
        Entry {
            approval: Approval {
                approval_id: request_id.as_str().into(),
                state: ApprovalState::Pending,
                category: self::category(*category),
                source: ApprovalSource {
                    workspace_id: actor.map(|actor| actor.workspace_id.as_str().into()),
                    session_id: Some(session_id.into()),
                    turn_id,
                    tool_call_id: Some(tool_call_id.as_str().into()),
                    ..ApprovalSource::default()
                },
                summary: summary.clone(),
                paths: paths.clone(),
                command: command.clone(),
                // Only the calls of an MCP server can be remembered.
                can_remember: tool.is_some_and(|tool| tool.starts_with("mcp__")),
                created_ms: convert::time(convert::now_ms()),
                expires_ms: None,
                decided_ms: None,
            },
            asker: Asker::Turn {
                request_id: request_id.clone(),
                token: approval_token.clone(),
            },
        },
    );
}

/// Takes over the questions of background work that came or went.
pub async fn refresh(bridge: &Bridge) -> Result<()> {
    let _background = bridge.approvals.background.lock().await;
    let waiting: v3::ApprovalsListResult = bridge
        .v3(
            "approvals/list",
            &v3::ApprovalsListParams { workspace_id: None },
        )
        .await?;
    let waiting: HashMap<_, _> = waiting
        .approvals
        .into_iter()
        .map(|entry| (background_id(&entry), entry))
        .collect();
    let mut entries = bridge.approvals.lock();
    entries.resolve(bridge, ApprovalState::Expired, |id, entry| {
        matches!(entry.asker, Asker::Run(_)) && !waiting.contains_key(id)
    });
    for (id, entry) in waiting {
        let known = entries
            .0
            .get(&id)
            .is_some_and(|known| known.approval.state == ApprovalState::Pending);
        if !known {
            entries.add(bridge, background(bridge, id, entry));
        }
    }
    notification::keep_approvals(bridge, |id| {
        let entry = entries.0.get(id);
        entry.is_some_and(|entry| entry.approval.state == ApprovalState::Pending)
    });
    Ok(())
}

/// The same question keeps its id between two lists.
fn background_id(entry: &v3::ApprovalEntry) -> String {
    crate::orchestration::approvals::background_approval_id(
        entry.run_id.as_str(),
        entry.dispatch_id.as_ref().map(|id| id.as_str()),
        &entry.action_key,
    )
}

/// First sentence of a policy reason, for the short approval summary.
fn short_sentence(reason: &str) -> String {
    let trimmed = reason.trim();
    match trimmed.find(". ") {
        Some(at) => trimmed[..=at].to_string(),
        None => trimmed.to_string(),
    }
}

/// Command lines of a shell approval: the executor appends one detail of the
/// shape `Git Bash (job_only) · cwd = .\n<command>`; the header is internal.
fn shell_command(details: &str) -> Option<String> {
    const MARKER: &str = "Git Bash (job_only) · cwd = ";
    let lines: Vec<&str> = details.lines().collect();
    let at = lines.iter().rposition(|line| line.starts_with(MARKER))?;
    let command = lines[at + 1..].join("\n").trim().to_string();
    (!command.is_empty()).then_some(command)
}

fn background(bridge: &Bridge, id: String, entry: v3::ApprovalEntry) -> Entry {
    let category = if entry.review_of.is_some() {
        ApprovalCategory::Merge
    } else {
        self::category(entry.category)
    };
    let details = Some(entry.details).filter(|details| !details.trim().is_empty());
    let shell = details.as_deref().and_then(shell_command);
    let short = short_sentence(&entry.reason);
    let (summary, command) = match (category, details) {
        (ApprovalCategory::Command | ApprovalCategory::GitRemoteOrReset, details) => {
            (short, shell.or(details))
        }
        (_, _) if shell.is_some() => (short, shell),
        (_, Some(details)) => (format!("{}\n{details}", entry.reason), None),
        (_, None) => (entry.reason, None),
    };
    let worker = entry.dispatch_id.as_ref().map(|dispatch_id| {
        let store = bridge.state.scheduler.store();
        let run = store
            .get_orch_run(&v3::OrchRunId::from(entry.run_id.as_str()))
            .ok()
            .flatten();
        let label = store
            .get_orch_dispatch(dispatch_id)
            .ok()
            .flatten()
            .and_then(|dispatch| store.get_orch_task(&dispatch.task_id).ok().flatten())
            .map(|task| task.title);
        (run.map(|run| run.coordinator_session_id), label)
    });
    let actor = entry
        .session_id
        .as_ref()
        .and_then(|session_id| bridge.state.session(session_id));
    let mut source = ApprovalSource {
        workspace_id: actor.map(|actor| actor.workspace_id.as_str().into()),
        session_id: entry.session_id.map(|id| id.0.into()),
        ..ApprovalSource::default()
    };
    if let Some(dispatch_id) = &entry.dispatch_id {
        source.orchestration_run_id = Some(entry.run_id.as_str().into());
        source.worker_id = Some(dispatch_id.as_str().into());
        if let Some((coordinator, label)) = worker {
            source.label = label;
            if let Some(coordinator) = coordinator {
                if let Some(actor) = bridge.state.session(&coordinator) {
                    source.workspace_id = Some(actor.workspace_id.as_str().into());
                }
                source.session_id = Some(coordinator.0.into());
            }
        }
    } else {
        source.run_id = Some(entry.run_id.as_str().into());
    }
    Entry {
        approval: Approval {
            approval_id: id.into(),
            state: ApprovalState::Pending,
            category,
            source,
            summary,
            paths: Vec::new(),
            command,
            can_remember: false,
            created_ms: convert::num(entry.since_at_ms),
            expires_ms: None,
            decided_ms: None,
        },
        asker: Asker::Run(v3::ApprovalsDecideParams {
            run_id: entry.run_id,
            action_key: entry.action_key,
            decision: v3::RunApprovalDecision::Deny,
            dispatch_id: entry.dispatch_id,
        }),
    }
}

fn category(category: PermissionCategory) -> ApprovalCategory {
    match category {
        PermissionCategory::BashJobOnly => ApprovalCategory::Command,
        PermissionCategory::Delete => ApprovalCategory::Delete,
        PermissionCategory::InstallOrDownload => ApprovalCategory::InstallOrDownload,
        PermissionCategory::OutsideWorkspace => ApprovalCategory::OutsideWorkspace,
        PermissionCategory::GitRemoteOrReset => ApprovalCategory::GitRemoteOrReset,
        PermissionCategory::SecretFile => ApprovalCategory::SecretFile,
        PermissionCategory::ExternalAgent => ApprovalCategory::ExternalAgent,
        PermissionCategory::PrivateNetwork => ApprovalCategory::PrivateNetwork,
        PermissionCategory::BrowserSubmit => ApprovalCategory::BrowserSubmit,
        PermissionCategory::BrowserCredential => ApprovalCategory::BrowserCredential,
        PermissionCategory::BrowserDownload => ApprovalCategory::BrowserDownload,
        PermissionCategory::Budget => ApprovalCategory::Budget,
        PermissionCategory::DesktopControl => ApprovalCategory::DesktopControl,
    }
}

async fn list(bridge: &Bridge, params: ApprovalListParams) -> Result<ApprovalListResult> {
    let after = params
        .cursor
        .as_ref()
        .map(|cursor| {
            let (created, id) = cursor
                .as_str()
                .split_once(':')
                .ok_or_else(session::bad_cursor)?;
            let created: u64 = created.parse().map_err(|_| session::bad_cursor())?;
            Ok((created, id.to_owned()))
        })
        .transpose()?;
    refresh(bridge).await?;
    bridge.settled().await;
    let entries = bridge.approvals.lock();
    let watermark = bridge.hub.watermark::<ApprovalTopic>(None);
    let mut items: Vec<_> = entries
        .0
        .values()
        .map(|entry| &entry.approval)
        .filter(|approval| params.state.is_none_or(|state| approval.state == state))
        .filter(|approval| {
            params.session_id.is_none() || approval.source.session_id == params.session_id
        })
        .filter(|approval| {
            after.as_ref().is_none_or(|(created, id)| {
                let at = approval.created_ms.get();
                at < *created || (at == *created && approval.approval_id.as_str() > id.as_str())
            })
        })
        .cloned()
        .collect();
    drop(entries);
    items.sort_unstable_by(|a, b| {
        (b.created_ms, a.approval_id.as_str()).cmp(&(a.created_ms, b.approval_id.as_str()))
    });
    let limit = session::page_size(params.limit);
    let more = items.len() > limit;
    items.truncate(limit);
    let next_cursor = items.last().filter(|_| more).map(|last| {
        Cursor::from(format!(
            "{}:{}",
            last.created_ms.get(),
            last.approval_id.as_str()
        ))
    });
    Ok(ApprovalListResult {
        items,
        next_cursor,
        watermark,
    })
}

async fn decide(bridge: &Bridge, params: ApprovalDecideParams) -> Result<Empty> {
    let id = params.approval_id.as_str();
    let (approval, asker) = {
        let entries = bridge.approvals.lock();
        let entry = entries.0.get(id).ok_or_else(|| {
            ApiError::new(ErrorCode::NotFound, "Không tìm thấy yêu cầu duyệt này.")
        })?;
        (entry.approval.clone(), entry.asker.clone())
    };
    if approval.state != ApprovalState::Pending {
        return Err(ApiError::new(
            ErrorCode::ApprovalExpired,
            "Yêu cầu duyệt này không còn chờ trả lời.",
        ));
    }
    let remember = params.remember.unwrap_or(false);
    if remember && !approval.can_remember {
        return Err(error::invalid(
            "remember",
            "Không ghi nhớ được câu trả lời này.",
        ));
    }
    let comment = params.comment.filter(|text| !text.trim().is_empty());
    let allow = params.decision == ApprovalDecision::Allow;
    match asker {
        Asker::Turn { request_id, token } => {
            bridge
                .v3::<_, Value>(
                    "permission/respond",
                    &v3::PermissionRespondParams {
                        request_id,
                        approval_token: token,
                        decision: if allow {
                            PermissionDecision::AllowOnce
                        } else {
                            PermissionDecision::Deny
                        },
                        remember: remember.then_some(true),
                    },
                )
                .await?;
            if let (Some(text), Some(session_id), Some(turn_id)) = (
                comment,
                &approval.source.session_id,
                &approval.source.turn_id,
            ) {
                // The answer counts even when the turn ends before it reads this.
                let content = vec![v3::ContentBlock::Text { text }];
                let _ =
                    turn::steer_with(bridge, session_id.as_str(), turn_id.as_str(), content).await;
            }
            bridge.settled().await;
        }
        Asker::Run(mut answer) => {
            if comment.is_some() {
                return Err(error::unsupported(
                    "comment",
                    "Việc chạy nền chưa nhận lời nhắn kèm câu trả lời.",
                ));
            }
            let (decision, state) = if allow {
                (v3::RunApprovalDecision::Allow, ApprovalState::Allowed)
            } else {
                (v3::RunApprovalDecision::Deny, ApprovalState::Denied)
            };
            answer.decision = decision;
            let _background = bridge.approvals.background.lock().await;
            bridge.v3::<_, Value>("approvals/decide", &answer).await?;
            bridge
                .approvals
                .lock()
                .resolve(bridge, state, |other, _| other == id);
        }
    }
    Ok(Empty {})
}
