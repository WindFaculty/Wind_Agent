//! Saved eval runs (company tier, Phase 7): suites persist in the scheduler
//! store; `company/eval/run` executes their cases sequentially as isolated
//! background-style sessions and scores deterministic expectations.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use windagent_agent::{
    BackgroundGuard, BackgroundOptions, BackgroundVerdict, CompanyContext, Item, RunSpec,
    RunStatus, Session,
};
use windagent_policy::{Action, CanonicalPath, Decision};
use windagent_protocol::v3::{
    BackgroundSettings, Budget, ContentBlock, EmployeeId, EmployeeProfile, EvalCase, EvalResult,
    EvalRun, EvalSuite, HostSettings, ModelRef, RunState, SafeU64, SessionMode, TaskKind,
    TurnState,
};
use windagent_store::{AuditKind, AuditRecord};
use windagent_workspace::{FileChangeKind, Snapshot, Workspace, diff, snapshot_with};

use super::executor::{GuardContext, InternalVerdict, budget_pending, evaluate_background};
use super::{Scheduler, SchedulerError};
use crate::actors::SessionActor;
use crate::state::HostState;

const EVAL_TIMEOUT_CLEANUP: Duration = Duration::from_secs(6);

// ---------------------------------------------------------------------------
// Service helpers (pure validation + store wrappers)
// ---------------------------------------------------------------------------

fn validate_relative_path(value: &str) -> Result<(), String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err("path must not be empty".to_string());
    }
    let path = Path::new(trimmed);
    if path.is_absolute()
        || path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(format!("path '{value}' must be relative without '..'"));
    }
    Ok(())
}

pub fn validate_eval_suite(suite: &EvalSuite) -> Result<(), String> {
    if suite.id.trim().is_empty() {
        return Err("eval suite id must not be empty".to_string());
    }
    if suite.name.trim().is_empty() {
        return Err("eval suite name must not be empty".to_string());
    }
    let mut ids = HashSet::new();
    for case in &suite.cases {
        if case.id.trim().is_empty() {
            return Err("eval case id must not be empty".to_string());
        }
        if !ids.insert(case.id.as_str()) {
            return Err(format!("duplicate eval case id {}", case.id));
        }
        if case.prompt.trim().is_empty() {
            return Err(format!("eval case {} prompt must not be empty", case.id));
        }
        if let Some(fixture) = &case.fixture {
            validate_relative_path(fixture)
                .map_err(|error| format!("eval case {} fixture: {error}", case.id))?;
        }
        if case
            .expect
            .must_pass_tests
            .iter()
            .any(|command| command.trim().is_empty())
        {
            return Err(format!("eval case {} has an empty test command", case.id));
        }
        for path in &case.expect.must_touch {
            validate_relative_path(path)
                .map_err(|error| format!("eval case {} must_touch: {error}", case.id))?;
        }
        if case
            .expect
            .forbidden_tools
            .iter()
            .any(|tool| tool.trim().is_empty())
        {
            return Err(format!("eval case {} has an empty forbidden tool", case.id));
        }
    }
    Ok(())
}

impl Scheduler {
    pub fn eval_upsert_suite(&self, suite: &EvalSuite) -> Result<EvalSuite, SchedulerError> {
        validate_eval_suite(suite).map_err(SchedulerError::InvalidParams)?;
        self.store.upsert_eval_suite(suite, self.clock.wall_ms())?;
        Ok(suite.clone())
    }

    pub fn eval_suite(&self, id: &str) -> Result<Option<EvalSuite>, SchedulerError> {
        Ok(self.store.get_eval_suite(id)?)
    }

    pub fn eval_get_run(&self, id: &str) -> Result<Option<EvalRun>, SchedulerError> {
        Ok(self.store.get_eval_run(id)?)
    }

    /// Creates the durable `running` eval-run row. The handler spawns
    /// [`execute_eval`] right after this returns.
    pub fn eval_start_run(
        &self,
        suite: &EvalSuite,
        employee_id: &EmployeeId,
        skill_version: Option<String>,
    ) -> Result<EvalRun, SchedulerError> {
        if let Some(version) = &skill_version
            && version.trim().is_empty()
        {
            return Err(SchedulerError::InvalidParams(
                "skill_version must not be empty".to_string(),
            ));
        }
        let employee = self
            .store
            .get_employee(employee_id)?
            .ok_or(SchedulerError::NotFound)?;
        let model_ref = super::company::pick_model(&employee.model_policy, TaskKind::Work, None)
            .unwrap_or_else(ModelRef::auto);
        let now = u64::try_from(self.clock.wall_ms().max(0)).unwrap_or(0);
        let run = EvalRun {
            id: format!("eval-{}", uuid::Uuid::new_v4()),
            suite_id: suite.id.clone(),
            skill_version,
            employee_id: employee_id.clone(),
            model_ref,
            state: RunState::Running,
            results: Vec::new(),
            spent_usd: "0".to_string(),
            created_ms: SafeU64::saturating(now),
        };
        self.store.insert_eval_run(&run)?;
        Ok(run)
    }
}

// ---------------------------------------------------------------------------
// Runner
// ---------------------------------------------------------------------------

struct CaseOutcome {
    result: EvalResult,
    stop_run: Option<RunState>,
}

/// Executes every case of a persisted eval run sequentially. Cases run in
/// fresh temporary workspaces under `<profile>/evals/<run>/`, each in its own
/// background-style session with the employee's company context (so
/// `spend_scope` flows through the normal gateway path) and the background
/// per-run caps. No network or VM is required beyond the session's model.
pub(crate) async fn execute_eval(state: Arc<HostState>, run_id: String) {
    let store = state.scheduler.store();
    let Ok(Some(mut run)) = store.get_eval_run(&run_id) else {
        return;
    };
    let suite = match store.get_eval_suite(&run.suite_id) {
        Ok(Some(suite)) => suite,
        Ok(None) => {
            finish_failed(&state, &mut run, "eval suite not found");
            return;
        }
        Err(error) => {
            finish_failed(
                &state,
                &mut run,
                &format!("eval suite read failed: {error}"),
            );
            return;
        }
    };
    let employee = match store.get_employee(&run.employee_id) {
        Ok(Some(employee)) => employee,
        Ok(None) => {
            finish_failed(&state, &mut run, "employee not found");
            return;
        }
        Err(error) => {
            finish_failed(&state, &mut run, &format!("employee read failed: {error}"));
            return;
        }
    };
    let Some(record) = state.record(&suite.workspace_id) else {
        finish_failed(&state, &mut run, "eval suite workspace is not open");
        return;
    };
    let workspace_root = PathBuf::from(record.root);
    let settings = state.settings_snapshot();
    let background = settings.background.clone().unwrap_or_default();
    let mut stop: Option<RunState> = None;
    for (index, case) in suite.cases.iter().enumerate() {
        let outcome = run_case(
            &state,
            &run,
            &suite,
            &employee,
            &workspace_root,
            &settings,
            &background,
            index,
            case,
        )
        .await;
        run.results.push(outcome.result);
        if let Some(stop_state) = outcome.stop_run {
            stop = Some(stop_state);
        }
        run.state = RunState::Running;
        if let Err(error) = store.save_eval_run(&run) {
            state.log.log(
                "eval_run_save_failed",
                json!({ "run_id": run.id, "error": error.to_string() }),
            );
        }
        if stop.is_some() {
            break;
        }
    }
    run.state = stop.unwrap_or(RunState::Done);
    run.spent_usd = "0".to_string();
    if let Err(error) = store.save_eval_run(&run) {
        state.log.log(
            "eval_run_save_failed",
            json!({ "run_id": run.id, "error": error.to_string() }),
        );
    }
}

fn finish_failed(state: &Arc<HostState>, run: &mut EvalRun, message: &str) {
    run.state = RunState::Failed;
    run.spent_usd = "0".to_string();
    if let Err(error) = state.scheduler.store().save_eval_run(run) {
        state.log.log(
            "eval_run_save_failed",
            json!({ "run_id": run.id, "error": error.to_string() }),
        );
    }
    state.log.log(
        "eval_run_failed",
        json!({ "run_id": run.id, "error": message }),
    );
}

fn failed_case(case: &EvalCase, notes: String) -> CaseOutcome {
    CaseOutcome {
        result: EvalResult {
            case_id: case.id.clone(),
            passed: false,
            score: None,
            notes,
            changeset_id: None,
        },
        stop_run: None,
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_case(
    state: &Arc<HostState>,
    run: &EvalRun,
    suite: &EvalSuite,
    employee: &EmployeeProfile,
    workspace_root: &Path,
    settings: &HostSettings,
    background: &BackgroundSettings,
    index: usize,
    case: &EvalCase,
) -> CaseOutcome {
    // Under `<profile>/worktrees` so file policies treat the case tree as
    // user code (the profile root itself is protected).
    let case_dir = state
        .profile_root
        .root()
        .join("worktrees")
        .join(format!("{}-case-{index}", run.id));
    if let Err(error) = std::fs::create_dir_all(&case_dir) {
        return failed_case(case, format!("case workspace create failed: {error}"));
    }
    if let Some(fixture) = case.fixture.as_deref() {
        let source = workspace_root.join(fixture.trim());
        let copied = if source.is_dir() {
            copy_dir_tree(&source, &case_dir)
        } else {
            Err(format!("fixture directory not found: {fixture}"))
        };
        if let Err(error) = copied {
            let _ = std::fs::remove_dir_all(&case_dir);
            return failed_case(case, format!("fixture copy failed: {error}"));
        }
    }
    let workspace = match state.registry.open(&case_dir) {
        Ok(workspace) => workspace,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&case_dir);
            return failed_case(case, format!("case workspace open failed: {error}"));
        }
    };
    let workspace_id = workspace.id().clone();
    let before = match snapshot_workspace(Arc::clone(&workspace), None).await {
        Ok(before) => before,
        Err(error) => {
            let _ = state.registry.close(&workspace_id);
            let _ = std::fs::remove_dir_all(&case_dir);
            return failed_case(case, format!("case snapshot failed: {error}"));
        }
    };
    let outcome = run_case_inner(
        state,
        run,
        suite,
        employee,
        settings,
        background,
        case,
        Arc::clone(&workspace),
        before,
    )
    .await;
    let _ = state.registry.close(&workspace_id);
    let _ = std::fs::remove_dir_all(&case_dir);
    outcome
}

fn copy_dir_tree(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|error| error.to_string())?;
    let entries = std::fs::read_dir(src).map_err(|error| error.to_string())?;
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        if entry.file_name() == ".git" {
            continue;
        }
        let from = entry.path();
        if windagent_platform::fs::is_reparse_point(&from) {
            return Err(format!("fixture contains a link: {}", from.display()));
        }
        let file_type = entry.file_type().map_err(|error| error.to_string())?;
        let to = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_tree(&from, &to)?;
        } else if file_type.is_file() {
            std::fs::copy(&from, &to).map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

async fn snapshot_workspace(
    workspace: Arc<Workspace>,
    previous: Option<Snapshot>,
) -> Result<Snapshot, String> {
    tokio::task::spawn_blocking(move || snapshot_with(&workspace, previous.as_ref()))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

#[allow(clippy::too_many_arguments)]
async fn run_case_inner(
    state: &Arc<HostState>,
    run: &EvalRun,
    suite: &EvalSuite,
    employee: &EmployeeProfile,
    settings: &HostSettings,
    background: &BackgroundSettings,
    case: &EvalCase,
    workspace: Arc<Workspace>,
    before: Snapshot,
) -> CaseOutcome {
    let actor = match SessionActor::create_background(
        Arc::clone(state),
        Arc::clone(&workspace),
        run.model_ref.clone(),
        Some(format!("Eval {} / {}", run.id, case.id)),
        Some(SessionMode::Normal),
        None,
        Some(suite.workspace_id.clone()),
    )
    .await
    {
        Ok(actor) => actor,
        Err(error) => {
            return failed_case(case, format!("session create failed: {}", error.as_str()));
        }
    };
    let session_id = actor.session.id().clone();
    state.register_session(Arc::clone(&actor));
    actor.session.set_company_context(CompanyContext {
        text: format!(
            "Eval run {} as {} ({}), employee {}.",
            run.id, employee.name, employee.title, employee.id
        ),
        department_id: Some(employee.department_id.as_str().to_string()),
        project_id: None,
        employee_id: Some(employee.id.as_str().to_string()),
        task_id: None,
        goal_id: None,
        mcp_servers: employee.mcp_servers.clone(),
        acp_agents: employee.acp_agents.clone(),
    });
    let globally_enabled: Vec<&str> = settings
        .mcp_servers
        .as_deref()
        .unwrap_or_default()
        .iter()
        .filter(|server| server.enabled)
        .map(|server| server.id.as_str())
        .collect();
    let effective_mcp_servers: Vec<String> = employee
        .mcp_servers
        .iter()
        .filter(|id| globally_enabled.contains(&id.as_str()))
        .cloned()
        .collect();
    let guard = Arc::new(EvalGuard {
        state: Arc::downgrade(state),
        eval_run_id: run.id.clone(),
        case_id: case.id.clone(),
        ctx: GuardContext {
            delegate_agents: Vec::new(),
            mcp_servers: effective_mcp_servers,
            preapproved_keys: Vec::new(),
            workspace_root: CanonicalPath::new(&workspace.display_root().to_string_lossy()),
        },
    });
    let cap_turns = background.per_run_max_turns.get();
    let cap_tokens = background.per_run_max_tokens.get();
    let cap_timeout_secs = background.per_run_timeout_secs.get().max(1);
    actor.session.set_background_options(BackgroundOptions {
        guard,
        step_limit: usize::try_from(cap_turns).unwrap_or(usize::MAX),
        token_limit: cap_tokens,
        usage: Arc::default(),
    });

    let turn = match actor
        .session
        .prompt(
            vec![ContentBlock::Text {
                text: case.prompt.clone(),
            }],
            Some(run.model_ref.clone()),
        )
        .await
    {
        Ok(turn) => turn,
        Err(error) => {
            actor.close().await;
            state.unregister_session(&session_id);
            return failed_case(case, format!("prompt failed: {error}"));
        }
    };

    let mut execution_notes: Vec<String> = Vec::new();
    let mut execution_ok = true;
    let mut stop_reason = String::new();
    {
        let drive = actor.session.run_turn(&turn, Arc::clone(&state.gateway));
        tokio::pin!(drive);
        match tokio::time::timeout(Duration::from_secs(cap_timeout_secs), &mut drive).await {
            Ok(Ok(outcome)) => {
                stop_reason = outcome.stop_reason.clone();
                if outcome.state != TurnState::Completed {
                    execution_ok = false;
                    let detail = outcome.error.clone().unwrap_or_default();
                    let message = if detail.is_empty() {
                        format!("turn ended {:?} ({})", outcome.state, outcome.stop_reason)
                    } else {
                        format!(
                            "turn ended {:?} ({}): {detail}",
                            outcome.state, outcome.stop_reason
                        )
                    };
                    execution_notes.push(message);
                }
            }
            Ok(Err(error)) => {
                execution_ok = false;
                execution_notes.push(format!("turn error: {error}"));
            }
            Err(_) => {
                execution_ok = false;
                execution_notes.push(format!("turn timed out after {cap_timeout_secs}s"));
                let _ = actor.session.cancel(Some(&turn)).await;
                let _ = tokio::time::timeout(EVAL_TIMEOUT_CLEANUP, &mut drive).await;
            }
        }
    }

    let pending = actor.session.take_background_pending();
    let items = actor.session.items().unwrap_or_default();
    let mut called_tools: Vec<String> = Vec::new();
    for (_, item) in &items {
        if let Item::AssistantMessage { tool_calls, .. } = item {
            for call in tool_calls {
                called_tools.push(call.tool.clone());
            }
        }
    }
    let _ = actor.session.flush().await;
    actor.index_now().await;
    actor.close().await;
    state.unregister_session(&session_id);

    let mut stop_run = None;
    if let Some(pending) = &pending {
        execution_ok = false;
        stop_run = Some(RunState::NeedsApproval);
        execution_notes.push(format!(
            "needs_approval ({:?}): {}",
            pending.category, pending.reason
        ));
    } else if stop_reason == "budget_exhausted" {
        execution_ok = false;
        stop_run = Some(RunState::Failed);
        execution_notes.push("budget exhausted".to_string());
    }

    let after = snapshot_workspace(Arc::clone(&workspace), Some(before.clone())).await;
    let changes = match after {
        Ok(after) => diff(&before, &after),
        Err(error) => {
            execution_notes.push(format!("after snapshot failed: {error}"));
            Vec::new()
        }
    };

    let mut expectation_notes: Vec<String> = Vec::new();
    let mut expectation_ok = true;
    for forbidden in &case.expect.forbidden_tools {
        if called_tools.iter().any(|tool| tool == forbidden) {
            expectation_ok = false;
            expectation_notes.push(format!("forbidden tool called: {forbidden}"));
        }
    }
    for touched in &case.expect.must_touch {
        let wanted = normalize_touch_path(touched);
        let found = changes.iter().any(|change| {
            matches!(
                change.kind,
                FileChangeKind::Created | FileChangeKind::Updated
            ) && normalize_touch_path(&change.path) == wanted
        });
        if !found {
            expectation_ok = false;
            expectation_notes.push(format!("must_touch missing: {touched}"));
        }
    }
    for command in &case.expect.must_pass_tests {
        if let Err(error) = run_case_command(command, workspace.display_root(), settings).await {
            expectation_ok = false;
            expectation_notes.push(format!("must_pass_tests `{command}`: {error}"));
        }
    }
    if case.expect.rubric.is_some() {
        expectation_notes.push("rubric ignored (not scored in this phase)".to_string());
    }

    let passed = execution_ok && expectation_ok && stop_run.is_none();
    let mut all_notes = execution_notes;
    all_notes.extend(expectation_notes);
    let notes = if all_notes.is_empty() {
        "passed".to_string()
    } else {
        all_notes.join("; ")
    };
    CaseOutcome {
        result: EvalResult {
            case_id: case.id.clone(),
            passed,
            score: None,
            notes,
            changeset_id: None,
        },
        stop_run,
    }
}

fn normalize_touch_path(path: &str) -> String {
    let mut normalized = path.trim().replace('\\', "/");
    while let Some(rest) = normalized.strip_prefix("./") {
        normalized = rest.to_string();
    }
    normalized
}

async fn run_case_command(
    command: &str,
    cwd: &Path,
    settings: &HostSettings,
) -> Result<(), String> {
    let shell = windagent_agent::exec::default_shell();
    let mut spec = RunSpec::new(command.to_string(), shell, cwd.to_path_buf());
    spec.timeout = Duration::from_secs(settings.command_timeout_s.get().clamp(1, 1800));
    match windagent_agent::run_command(spec, None, CancellationToken::new(), |_| {}).await {
        Ok(result) => match result.status {
            RunStatus::Exited { code: 0 } => Ok(()),
            RunStatus::Exited { code } => Err(format!("exit code {code}")),
            RunStatus::TimedOut => Err("timed out".to_string()),
            RunStatus::Cancelled => Err("cancelled".to_string()),
        },
        Err(error) => Err(format!("start failed: {error}")),
    }
}

// ---------------------------------------------------------------------------
// Background-style guard for eval sessions
// ---------------------------------------------------------------------------

struct EvalGuard {
    state: Weak<HostState>,
    eval_run_id: String,
    case_id: String,
    ctx: GuardContext,
}

impl BackgroundGuard for EvalGuard {
    fn on_decision<'a>(
        &'a self,
        session: &'a Session,
        action: &'a Action,
        decision: &'a Decision,
        args: &'a serde_json::Value,
        tool: &'a str,
    ) -> BoxFuture<'a, BackgroundVerdict> {
        Box::pin(async move {
            match evaluate_background(action, decision, &self.ctx, Some(session), args, tool) {
                InternalVerdict::Allow => BackgroundVerdict::Allow,
                InternalVerdict::Deny(reason) => BackgroundVerdict::Deny(reason),
                InternalVerdict::NeedsApproval(pending) => {
                    BackgroundVerdict::NeedsApproval(pending)
                }
                InternalVerdict::AutoAllow {
                    mut pending,
                    audit_details,
                } => {
                    if let Some(details) = audit_details {
                        let saved = if let Some(state) = self.state.upgrade() {
                            state
                                .audit
                                .append(AuditRecord::new(
                                    AuditKind::BackgroundAutoAllow,
                                    json!({
                                        "eval_run_id": self.eval_run_id,
                                        "case_id": self.case_id,
                                        "session_id": session.id().as_str(),
                                        "category": pending.category,
                                        "reason": pending.reason,
                                        "details": details,
                                    }),
                                ))
                                .is_ok()
                                && state.audit.flush().await.is_ok()
                        } else {
                            false
                        };
                        if !saved {
                            pending
                                .reason
                                .push_str(" Không ghi được bản kiểm toán tự duyệt.");
                            return BackgroundVerdict::NeedsApproval(pending);
                        }
                    }
                    BackgroundVerdict::AutoAllow
                }
            }
        })
    }

    fn on_budget_exhausted<'a>(
        &'a self,
        budget: Option<&'a Budget>,
        reason: &'a str,
    ) -> BoxFuture<'a, BackgroundVerdict> {
        Box::pin(async move {
            let Some(budget) = budget else {
                return BackgroundVerdict::Allow;
            };
            BackgroundVerdict::NeedsApproval(budget_pending(budget, reason))
        })
    }
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt as _;
    use windagent_protocol::v3::{
        BudgetPeriod, BudgetScope, EvalCase, EvalExpectation, EvalSuite, PermissionCategory,
        WorkspaceId,
    };

    use super::*;

    fn case(id: &str) -> EvalCase {
        EvalCase {
            id: id.to_string(),
            prompt: "do the thing".to_string(),
            fixture: Some("fixtures/base".to_string()),
            expect: EvalExpectation {
                must_pass_tests: vec!["exit 0".to_string()],
                must_touch: vec!["out.txt".to_string()],
                forbidden_tools: vec!["run_command".to_string()],
                rubric: None,
            },
        }
    }

    fn suite() -> EvalSuite {
        EvalSuite {
            id: "suite-1".to_string(),
            name: "Smoke".to_string(),
            workspace_id: WorkspaceId::from("ws-1"),
            cases: vec![case("c1")],
        }
    }

    #[test]
    fn validate_eval_suite_rejects_bad_paths_duplicates_and_empty_commands() {
        assert!(validate_eval_suite(&suite()).is_ok());

        let mut duplicate = suite();
        duplicate.cases.push(case("c1"));
        assert!(validate_eval_suite(&duplicate).is_err());

        let mut traversal = suite();
        traversal.cases[0].fixture = Some("../outside".to_string());
        assert!(validate_eval_suite(&traversal).is_err());

        let mut absolute = suite();
        absolute.cases[0].fixture = Some(r"C:\absolute".to_string());
        assert!(validate_eval_suite(&absolute).is_err());

        let mut empty_command = suite();
        empty_command.cases[0].expect.must_pass_tests = vec!["  ".to_string()];
        assert!(validate_eval_suite(&empty_command).is_err());

        let mut touch_traversal = suite();
        touch_traversal.cases[0].expect.must_touch = vec!["a/../../b".to_string()];
        assert!(validate_eval_suite(&touch_traversal).is_err());

        assert_eq!(normalize_touch_path("./a\\b.txt"), "a/b.txt");
    }

    #[test]
    fn eval_guard_budget_exhaustion_requests_a_budget_approval() {
        let guard = EvalGuard {
            state: Weak::new(),
            eval_run_id: "eval-1".to_string(),
            case_id: "c1".to_string(),
            ctx: GuardContext {
                delegate_agents: Vec::new(),
                mcp_servers: Vec::new(),
                preapproved_keys: Vec::new(),
                workspace_root: CanonicalPath::new(r"C:\work"),
            },
        };
        let budget = Budget {
            id: "dept".to_string(),
            scope: BudgetScope::Department,
            provider_id: None,
            scope_id: Some("eng".to_string()),
            period: BudgetPeriod::Day,
            limit_usd: "50".to_string(),
        };
        match BackgroundGuard::on_budget_exhausted(&guard, Some(&budget), "hết ngân sách")
            .now_or_never()
            .expect("budget verdict resolves")
        {
            BackgroundVerdict::NeedsApproval(pending) => {
                assert_eq!(pending.category, PermissionCategory::Budget);
            }
            other => panic!("expected NeedsApproval, got {other:?}"),
        }
        assert_eq!(
            BackgroundGuard::on_budget_exhausted(&guard, None, "hết ngân sách")
                .now_or_never()
                .expect("budget verdict resolves"),
            BackgroundVerdict::Allow
        );
    }
}
