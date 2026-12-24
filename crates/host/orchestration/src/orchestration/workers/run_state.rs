//! Trạng thái một lần chạy worker và các bước kế tiếp của `run_worker_inner`.

use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::mpsc::UnboundedReceiver;
use windagent_agent::session::CompanyContext;
use windagent_orchestration_api::{OrchDispatch, OrchRun, OrchTask};
use windagent_policy_api::PermissionCategory;
use windagent_session_api::SessionMode;
use windagent_toolset::worker_kind::WorkerKind;
use windagent_types::{SessionId, TurnId, WorkspaceId};
use windagent_workspace::registry::Workspace;

use super::super::company::CompanyWorkerProfile;
use windagent_company::store::tasks::CompanyTaskMeta;
use windagent_host_machines::vm::session::VmSessionProxy;
use windagent_host_sessions::sessions::SessionActor;

use super::{WorkerExecutor, WorkerWakeItem};
use crate::orchestration::limits::WorkerFailure;

/// Bước kế tiếp của lần chạy worker; `run_worker_inner` là mục lục các bước.
pub(super) enum WorkerStep {
    Load,
    Worktree,
    Session,
    Configure,
    Prompt,
    RunTurn,
    WaitReady,
    AwaitWake,
    ExitCompany,
    ExitLegacy,
    Finish,
}

#[derive(Clone)]
pub(super) enum WaitingKind {
    Answer,
    Helpers,
    Approval {
        action_key: String,
        category: PermissionCategory,
    },
}

pub(super) struct WorkerRun {
    /// Load ghi; Session/Prompt/Exit đọc.
    pub(super) resumed_session: Option<SessionId>,
    pub(super) dispatch: Option<OrchDispatch>,
    pub(super) task: Option<OrchTask>,
    pub(super) run: Option<OrchRun>,
    pub(super) coordinator: Option<Arc<SessionActor>>,
    pub(super) main_workspace: Option<Arc<Workspace>>,
    pub(super) main_workspace_id: Option<WorkspaceId>,
    pub(super) log_dir: Option<PathBuf>,
    pub(super) depth: u32,
    pub(super) max_depth: u32,
    pub(super) cap_turns: u64,
    pub(super) cap_tokens: u64,
    pub(super) cap_timeout_secs: u64,
    pub(super) deadline: Option<tokio::time::Instant>,
    pub(super) company_meta: Option<CompanyTaskMeta>,
    pub(super) company_profile: Option<CompanyWorkerProfile>,
    pub(super) company_context: Option<CompanyContext>,
    pub(super) company_before_task_id: Option<String>,
    /// Worktree ghi; Session ghi/đọc.
    pub(super) base_behind: Option<windagent_scm::worktree::base::BaseBehind>,
    pub(super) worker_workspace: Option<Arc<Workspace>>,
    /// Session ghi; Configure/Prompt/Exit đọc.
    pub(super) session_mode: Option<SessionMode>,
    pub(super) actor: Option<Arc<SessionActor>>,
    pub(super) session_id: Option<SessionId>,
    /// Máy ảo dùng chung worker chạy trong đó; `None` là chạy trên host.
    pub(super) vm_name: Option<String>,
    pub(super) guest: Option<Arc<VmSessionProxy>>,
    /// Configure ghi; Prompt đọc.
    pub(super) kind: Option<WorkerKind>,
    /// Prompt khởi tạo; RunTurn/AwaitWake cập nhật; Exit đọc.
    pub(super) turn: Option<TurnId>,
    pub(super) outcome: Option<Result<windagent_agent::turn::TurnOutcome, String>>,
    pub(super) wake_rx: Option<UnboundedReceiver<WorkerWakeItem>>,
    pub(super) wake_prompt_error: Option<String>,
    pub(super) forced_failure: Option<WorkerFailure>,
    /// RunTurn ghi khi vào chờ; WaitReady/AwaitWake đọc.
    pub(super) waiting: Option<WaitingKind>,
}

pub(super) fn missing(what: &str) -> String {
    format!("internal: worker run state: {what} missing")
}

pub(super) fn require<'a, T>(value: &'a Option<T>, what: &str) -> Result<&'a T, String> {
    value.as_ref().ok_or_else(|| missing(what))
}

impl WorkerRun {
    pub(super) fn new(executor: &WorkerExecutor) -> Self {
        Self {
            resumed_session: executor.resume_session(),
            dispatch: None,
            task: None,
            run: None,
            coordinator: None,
            main_workspace: None,
            main_workspace_id: None,
            log_dir: None,
            depth: 0,
            max_depth: 0,
            cap_turns: 0,
            cap_tokens: 0,
            cap_timeout_secs: 0,
            deadline: None,
            company_meta: None,
            company_profile: None,
            company_context: None,
            company_before_task_id: None,
            base_behind: None,
            worker_workspace: None,
            session_mode: None,
            actor: None,
            session_id: None,
            vm_name: None,
            guest: None,
            kind: None,
            turn: None,
            outcome: None,
            wake_rx: None,
            wake_prompt_error: None,
            forced_failure: None,
            waiting: None,
        }
    }

    pub(super) fn exit_step(&self) -> WorkerStep {
        if self.company_meta.is_some() {
            WorkerStep::ExitCompany
        } else {
            WorkerStep::ExitLegacy
        }
    }
}
