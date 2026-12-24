//! Saved eval runs (company tier, Phase 7): suites persist in the scheduler
//! store; `company/eval/run` executes their cases sequentially as isolated
//! background-style sessions and scores deterministic expectations.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::json;
use windagent_agent::exec::SandboxSpec;
use windagent_agent::{
    BackgroundGuard, BackgroundOptions, BackgroundVerdict, CompanyContext, Item, RunSpec,
    RunStatus, Session,
};
use windagent_company_api::{EmployeeProfile, EvalCase, EvalResult, EvalRun, EvalSuite, TaskKind};
use windagent_gateway_api::Budget;
use windagent_policy::{
    Action, CanonicalPath, CommandContext, Decision, PathFacts, Rules, Shell, classify, evaluate,
    is_protected_path, sandbox_backend,
};
use windagent_policy_api::SandboxMode;
use windagent_run_api::PendingApproval;
use windagent_session_api::{ContentBlock, SessionMode, TurnState};
use windagent_setting_api::{BackgroundSettings, HostSettings};
use windagent_store::{AuditKind, AuditRecord, ProfileRoot};
use windagent_types::{EmployeeId, ModelRef, RunState, SafeU64, WorkspaceId};
use windagent_workspace::{
    FileChangeKind, Snapshot, Workspace, WorkspaceRegistry, diff, snapshot_with,
};

use super::executor::{
    GuardContext, InternalVerdict, budget_pending, delegate_contains, evaluate_background,
};
use super::{Scheduler, SchedulerError};
use crate::base::Base;
use crate::models::Models;
use crate::scheduler::Schedules;
use crate::sessions::SessionActor;

const EVAL_TIMEOUT_CLEANUP: Duration = Duration::from_secs(6);

// ---------------------------------------------------------------------------
// Service helpers (pure validation + store wrappers)
// ---------------------------------------------------------------------------

fn validate_relative_path(value: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        return Err("path must not be empty".to_string());
    }
    if value.trim() != value {
        return Err(format!(
            "path '{value}' must not have surrounding whitespace"
        ));
    }
    let path = Path::new(value);
    if path.is_absolute() {
        return Err(format!("path '{value}' must be relative without '..'"));
    }
    for component in path.components() {
        let Component::Normal(name) = component else {
            return Err(format!("path '{value}' must be relative without '..'"));
        };
        let name = name
            .to_str()
            .ok_or_else(|| format!("path '{value}' is not valid UTF-8"))?;
        // Win32 strips trailing dots/spaces, treats `:` as an alternate data
        // stream separator and resolves device names; refuse all of them.
        if name.is_empty()
            || name.ends_with(['.', ' '])
            || name.contains(':')
            || name.chars().any(|ch| {
                ch.is_control() || matches!(ch, '<' | '>' | '"' | '|' | '?' | '*' | '/' | '\\')
            })
            || windagent_platform::fs::is_device_name(name)
        {
            return Err(format!(
                "path '{value}' contains an unsafe path component '{name}'"
            ));
        }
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
        for tool in &case.expect.forbidden_tools {
            let trimmed = tool.trim();
            if trimmed.is_empty() {
                return Err(format!("eval case {} has an empty forbidden tool", case.id));
            }
            if trimmed.chars().any(char::is_whitespace) {
                return Err(format!(
                    "eval case {} forbidden tool '{tool}' must not contain whitespace",
                    case.id
                ));
            }
        }
    }
    Ok(())
}

fn normalize_eval_suite(suite: &EvalSuite) -> EvalSuite {
    let mut normalized = suite.clone();
    for case in &mut normalized.cases {
        for tool in &mut case.expect.forbidden_tools {
            *tool = tool.trim().to_string();
        }
    }
    normalized
}

impl Scheduler {
    pub fn eval_upsert_suite(&self, suite: &EvalSuite) -> Result<EvalSuite, SchedulerError> {
        let normalized = normalize_eval_suite(suite);
        validate_eval_suite(&normalized).map_err(SchedulerError::InvalidParams)?;
        self.store
            .upsert_eval_suite(&normalized, self.clock.wall_ms())?;
        Ok(normalized)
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
            case_ids: suite.cases.iter().map(|case| case.id.clone()).collect(),
            results: Vec::new(),
            spent_usd: "0".to_string(),
            notes: String::new(),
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
pub(crate) async fn execute_eval(state: Arc<Schedules>, run_id: String) {
    let store = &state.work;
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
        // Stop between cases when the host is shutting down; the startup pass
        // also reconciles rows left running by a hard stop.
        if state.shutdown.is_cancelled() {
            finish_failed(&state, &mut run, "host stopped");
            return;
        }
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
    if state.shutdown.is_cancelled() {
        finish_failed(&state, &mut run, "host stopped");
        return;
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

fn finish_failed(state: &crate::sessions::Sessions, run: &mut EvalRun, message: &str) {
    run.state = RunState::Failed;
    run.notes = message.to_string();
    run.spent_usd = "0".to_string();
    if let Err(error) = state.work.save_eval_run(run) {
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

/// Removes the case workspace and closes it in the registry on every exit
/// path, including early returns, cancellation and unwinding.
struct CaseCleanup {
    registry: Arc<WorkspaceRegistry>,
    workspace_id: Option<WorkspaceId>,
    case_dir: PathBuf,
}

impl Drop for CaseCleanup {
    fn drop(&mut self) {
        if let Some(id) = self.workspace_id.take() {
            let _ = self.registry.close(&id);
        }
        let _ = std::fs::remove_dir_all(&self.case_dir);
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_case(
    state: &Arc<Schedules>,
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
    let mut cleanup = CaseCleanup {
        registry: Arc::clone(&state.registry),
        workspace_id: None,
        case_dir: case_dir.clone(),
    };
    if let Some(fixture) = case.fixture.as_deref() {
        let source = match resolve_fixture(workspace_root, fixture) {
            Ok(source) => source,
            Err(error) => return failed_case(case, format!("fixture copy failed: {error}")),
        };
        if let Err(error) = copy_dir_tree(&source, &case_dir) {
            return failed_case(case, format!("fixture copy failed: {error}"));
        }
    }
    let workspace = match state.registry.open(&case_dir) {
        Ok(workspace) => workspace,
        Err(error) => return failed_case(case, format!("case workspace open failed: {error}")),
    };
    cleanup.workspace_id = Some(workspace.id().clone());
    let before = match snapshot_workspace(Arc::clone(&workspace), None).await {
        Ok(before) => before,
        Err(error) => return failed_case(case, format!("case snapshot failed: {error}")),
    };
    run_case_inner(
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
    .await
}

/// Rejects reparse points (symlink or NTFS junction) on every component of
/// `relative` below `root`.
fn ensure_no_reparse_components(root: &Path, relative: &Path) -> Result<(), String> {
    let mut current = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err("path must be relative without '..'".to_string());
        };
        current.push(name);
        let metadata = std::fs::symlink_metadata(&current)
            .map_err(|error| format!("{}: {error}", current.display()))?;
        if metadata.file_type().is_symlink() || windagent_platform::fs::is_reparse_point(&current) {
            return Err(format!("path contains a link: {}", current.display()));
        }
    }
    Ok(())
}

/// Resolves a fixture relative to the canonical workspace root: no `..`,
/// Win32-normalized or link components, and the canonical source must stay
/// under the canonical root.
fn resolve_fixture(workspace_root: &Path, fixture: &str) -> Result<PathBuf, String> {
    validate_relative_path(fixture)?;
    let root = std::fs::canonicalize(workspace_root)
        .map_err(|error| format!("workspace root {}: {error}", workspace_root.display()))?;
    let relative = Path::new(fixture);
    ensure_no_reparse_components(&root, relative)?;
    let source = root.join(relative);
    let metadata = std::fs::metadata(&source)
        .map_err(|error| format!("fixture directory not found: {fixture} ({error})"))?;
    if !metadata.is_dir() {
        return Err(format!("fixture directory not found: {fixture}"));
    }
    let canonical = std::fs::canonicalize(&source)
        .map_err(|error| format!("fixture {}: {error}", source.display()))?;
    if canonical == root || !canonical.starts_with(&root) {
        return Err(format!("fixture path escapes the workspace: {fixture}"));
    }
    Ok(canonical)
}

fn is_eval_case_dir_name(name: &str) -> bool {
    let Some((run_id, case)) = name.rsplit_once("-case-") else {
        return false;
    };
    run_id.starts_with("eval-")
        && run_id.len() > "eval-".len()
        && !case.is_empty()
        && case.chars().all(|ch| ch.is_ascii_digit())
}

/// Removes leftover `<profile>/worktrees/<eval-run-id>-case-*` directories
/// from a previous host run. Returns the number removed.
pub(crate) fn cleanup_leftover_case_dirs(profile_root: &ProfileRoot) -> usize {
    let root = profile_root.root().join("worktrees");
    let Ok(entries) = std::fs::read_dir(&root) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !is_eval_case_dir_name(name) {
            continue;
        }
        let path = entry.path();
        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !metadata.is_dir()
            || metadata.file_type().is_symlink()
            || windagent_platform::fs::is_reparse_point(&path)
        {
            continue;
        }
        if std::fs::remove_dir_all(&path).is_ok() {
            removed += 1;
        }
    }
    removed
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
    state: &Arc<Schedules>,
    run: &EvalRun,
    suite: &EvalSuite,
    employee: &EmployeeProfile,
    settings: &HostSettings,
    background: &BackgroundSettings,
    case: &EvalCase,
    workspace: Arc<Workspace>,
    before: Snapshot,
) -> CaseOutcome {
    let company_context = CompanyContext {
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
    };
    let actor = match SessionActor::create_background_with_context(
        Arc::clone(state),
        Arc::clone(&workspace),
        run.model_ref.clone(),
        Some(format!("Eval {} / {}", run.id, case.id)),
        Some(SessionMode::Normal),
        None,
        Some(suite.workspace_id.clone()),
        company_context,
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
    let effective_mcp_servers =
        super::company::effective_company_mcp_servers(&employee.mcp_servers, settings);
    let guard_ctx = GuardContext {
        delegate_agents: Vec::new(),
        mcp_servers: effective_mcp_servers,
        preapproved_keys: Vec::new(),
        workspace_root: CanonicalPath::new(&workspace.display_root().to_string_lossy()),
    };
    let guard = Arc::new(EvalGuard {
        state: Arc::downgrade(state),
        eval_run_id: run.id.clone(),
        case_id: case.id.clone(),
        ctx: guard_ctx.clone(),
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
                let session = &actor.session;
                let _ = session
                    .cancel_driven(&turn, drive, EVAL_TIMEOUT_CLEANUP)
                    .await;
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
    let rules = actor.session.rules().unwrap_or_default();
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
        if forbidden_tool_called(&called_tools, forbidden) {
            expectation_ok = false;
            expectation_notes.push(format!("forbidden tool called: {}", forbidden.trim()));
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
        match run_case_command(
            state,
            &run.id,
            &case.id,
            session_id.as_str(),
            command,
            &workspace,
            settings,
            &rules,
            &guard_ctx,
        )
        .await
        {
            CaseCommandResult::Passed => {}
            CaseCommandResult::Failed(message) => {
                expectation_ok = false;
                expectation_notes.push(format!("must_pass_tests `{command}`: {message}"));
            }
            CaseCommandResult::NeedsApproval(pending) => {
                expectation_ok = false;
                if stop_run.is_none() {
                    stop_run = Some(RunState::NeedsApproval);
                }
                expectation_notes.push(format!(
                    "must_pass_tests `{command}`: needs_approval ({:?}): {}",
                    pending.category, pending.reason
                ));
                break;
            }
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

fn forbidden_tool_called(called_tools: &[String], forbidden: &str) -> bool {
    let forbidden = forbidden.trim();
    called_tools.iter().any(|tool| tool.trim() == forbidden)
}

enum CaseCommandResult {
    Passed,
    Failed(String),
    NeedsApproval(PendingApproval),
}

/// Evaluates a suite-authored test command through the background command
/// policy and runs it under the same sandbox spec background commands get,
/// rooted at the case workspace.
#[allow(clippy::too_many_arguments)]
async fn run_case_command(
    state: &Models,
    run_id: &str,
    case_id: &str,
    session_id: &str,
    command: &str,
    workspace: &Arc<Workspace>,
    settings: &HostSettings,
    rules: &Rules,
    ctx: &GuardContext,
) -> CaseCommandResult {
    // Suite commands run in PowerShell (the host-configured command shell,
    // like worktree_check_command), not Git Bash whose job_only downgrade
    // would require an interactive approval for every test command.
    let shell = Shell::Pwsh;
    let root_display = workspace.display_root().to_path_buf();
    let root_string = root_display.to_string_lossy().into_owned();
    let profile_string = state.profile_root.root().to_string_lossy().into_owned();
    let secret_dirs: Vec<CanonicalPath> = windagent_workspace::SECRET_DIRS
        .iter()
        .map(|name| CanonicalPath::new(&workspace.root().join(name).to_string_lossy()))
        .collect();
    let action = Action::RunCommand {
        command_line: command.to_string(),
        shell,
        cwd: PathFacts {
            inside_workspace: true,
            is_secret: false,
            is_protected: is_protected_path(&root_string, &profile_string, &root_string),
        },
        workspace_root: CanonicalPath::new(&root_string),
        secret_dirs: secret_dirs.clone(),
        network: false,
        checked_read: false,
    };
    let decision = evaluate(&action, rules);
    let args = json!({ "command": command, "cwd": "." });
    match evaluate_background(&action, &decision, ctx, None, &args, "run_command") {
        InternalVerdict::Allow => {}
        InternalVerdict::Deny(reason) => {
            return CaseCommandResult::Failed(format!("blocked by host policy: {reason}"));
        }
        InternalVerdict::NeedsApproval(pending) => {
            return CaseCommandResult::NeedsApproval(pending);
        }
        InternalVerdict::AutoAllow {
            mut pending,
            audit_details,
        } => {
            if let Some(details) = audit_details {
                let saved = audit_eval_auto_allow(
                    Some(state),
                    run_id,
                    case_id,
                    session_id,
                    &pending,
                    &details,
                )
                .await;
                if !saved {
                    pending
                        .reason
                        .push_str(" Không ghi được bản kiểm toán tự duyệt.");
                    return CaseCommandResult::NeedsApproval(pending);
                }
            }
        }
    }
    let mode = eval_sandbox_mode(settings, workspace, command, shell, &secret_dirs);
    let mut spec = RunSpec::new(command.to_string(), shell, root_display.clone());
    spec.timeout = Duration::from_secs(settings.command_timeout_s.get().clamp(1, 1800));
    spec.sandbox = Some(SandboxSpec {
        profile_root: state.profile_root.root().to_path_buf(),
        workspace_root: root_display,
        mode,
        network: false,
        fail_restricted_for_test: false,
    });
    let result =
        windagent_agent::run_command(spec, None, state.shutdown.child_token(), |_| {}).await;
    let (exit_code, status) = match &result {
        Ok(result) => (
            result.exit_code,
            match result.status {
                RunStatus::Exited { .. } => "exited",
                RunStatus::TimedOut => "timed_out",
                RunStatus::Cancelled => "cancelled",
            },
        ),
        Err(_) => (None, "spawn_failed"),
    };
    let duration_ms = result
        .as_ref()
        .map(|result| u64::try_from(result.duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0);
    let sandbox = result
        .as_ref()
        .map(|result| result.backend.as_str())
        .unwrap_or("none");
    let sandbox_note = result
        .as_ref()
        .ok()
        .and_then(|result| result.sandbox_note.clone());
    let _ = state.audit.append(AuditRecord::new(
        AuditKind::Command,
        json!({
            "eval_run_id": run_id,
            "case_id": case_id,
            "command": command,
            "shell": result.as_ref().ok().map(|result| result.shell.as_str()),
            "cwd": root_string,
            "exit_code": exit_code,
            "duration_ms": duration_ms,
            "status": status,
            "sandbox": sandbox,
            "sandbox_note": sandbox_note,
        }),
    ));
    let _ = state.audit.flush().await;
    match result {
        Ok(result) => match result.status {
            RunStatus::Exited { code: 0 } => CaseCommandResult::Passed,
            RunStatus::Exited { code } => CaseCommandResult::Failed(format!("exit code {code}")),
            RunStatus::TimedOut => CaseCommandResult::Failed("timed out".to_string()),
            RunStatus::Cancelled => CaseCommandResult::Failed("cancelled".to_string()),
        },
        Err(error) => CaseCommandResult::Failed(format!("start failed: {error}")),
    }
}

fn eval_sandbox_mode(
    settings: &HostSettings,
    workspace: &Workspace,
    command: &str,
    shell: Shell,
    secret_dirs: &[CanonicalPath],
) -> SandboxMode {
    if shell == Shell::Bash {
        return SandboxMode::JobOnly;
    }
    let mode = settings
        .sandbox
        .as_ref()
        .map(|sandbox| sandbox.mode)
        .unwrap_or(SandboxMode::Restricted);
    if mode == SandboxMode::Restricted
        && windagent_platform::sandbox::is_workspace_write_revoked(
            workspace.profile().root(),
            workspace.display_root(),
        )
        .unwrap_or(true)
    {
        return SandboxMode::Restricted;
    }
    let classification = classify(
        command,
        shell,
        &CommandContext {
            workspace_root: &CanonicalPath::new(&workspace.display_root().to_string_lossy()),
            secret_dirs,
        },
    );
    match sandbox_backend(mode, &classification, false) {
        windagent_policy::SandboxBackend::Restricted => SandboxMode::Restricted,
        windagent_policy::SandboxBackend::JobOnly => SandboxMode::JobOnly,
    }
}

async fn audit_eval_auto_allow(
    state: Option<&Base>,
    eval_run_id: &str,
    case_id: &str,
    session_id: &str,
    pending: &PendingApproval,
    details: &[String],
) -> bool {
    let Some(state) = state else {
        return false;
    };
    state
        .audit
        .append(AuditRecord::new(
            AuditKind::BackgroundAutoAllow,
            json!({
                "eval_run_id": eval_run_id,
                "case_id": case_id,
                "session_id": session_id,
                "category": pending.category,
                "reason": pending.reason,
                "details": details,
            }),
        ))
        .is_ok()
        && state.audit.flush().await.is_ok()
}

// ---------------------------------------------------------------------------
// Background-style guard for eval sessions
// ---------------------------------------------------------------------------

struct EvalGuard {
    state: Weak<Schedules>,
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
                        let state = self.state.upgrade();
                        let saved = audit_eval_auto_allow(
                            state.as_deref().map(|state| -> &Base { state }),
                            &self.eval_run_id,
                            &self.case_id,
                            session.id().as_str(),
                            &pending,
                            &details,
                        )
                        .await;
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

    fn delegate_declared(&self, agent: &str) -> bool {
        delegate_contains(&self.ctx.delegate_agents, agent)
    }
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt as _;
    use windagent_company_api::{EvalCase, EvalExpectation, EvalSuite};
    use windagent_gateway_api::{BudgetPeriod, BudgetScope};
    use windagent_policy_api::PermissionCategory;
    use windagent_types::WorkspaceId;

    use super::*;
    use crate::work::WorkStore;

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

    #[test]
    fn validate_relative_path_rejects_win32_normalized_forms() {
        for bad in [
            "a/..",
            "../outside",
            "foo.",
            "dir/foo.",
            "foo ",
            "dir/foo ",
            "c:x",
            "a:b",
            r"\\?\C:\x",
            r"\\?\x",
            "CON",
            "dir/NUL.txt",
        ] {
            assert!(validate_relative_path(bad).is_err(), "{bad}");
        }
        for good in ["fixtures/base", "a/b.txt", ".hidden"] {
            assert!(validate_relative_path(good).is_ok(), "{good}");
        }
    }

    #[test]
    fn forbidden_tools_are_trimmed_reject_inner_whitespace_and_compared_trimmed() {
        let mut spaced = suite();
        spaced.cases[0].expect.forbidden_tools = vec!["  run_command  ".to_string()];
        validate_eval_suite(&spaced).unwrap();

        let dir = tempfile::tempdir().unwrap();
        let scheduler = Scheduler::open(
            Arc::new(crate::work::WorkStore::open(&dir.path().join("schedules.sqlite")).unwrap()),
            Arc::new(crate::base::clock::SystemClock::new()),
            windagent_events::Events::default(),
        )
        .unwrap();
        let saved = scheduler.eval_upsert_suite(&spaced).unwrap();
        assert_eq!(
            saved.cases[0].expect.forbidden_tools,
            vec!["run_command".to_string()]
        );
        let stored = scheduler.eval_suite("suite-1").unwrap().unwrap();
        assert_eq!(
            stored.cases[0].expect.forbidden_tools,
            vec!["run_command".to_string()]
        );

        let mut inner = suite();
        inner.cases[0].expect.forbidden_tools = vec!["run command".to_string()];
        assert!(validate_eval_suite(&inner).is_err());

        assert!(forbidden_tool_called(
            &[" run_command ".to_string()],
            "  run_command  "
        ));
        assert!(!forbidden_tool_called(
            &["read_file".to_string()],
            "run_command"
        ));
    }

    #[test]
    fn case_cleanup_guard_closes_workspace_and_removes_directory() {
        let dir = tempfile::tempdir().unwrap();
        let registry = Arc::new(WorkspaceRegistry::new(ProfileRoot::new(
            dir.path().join("profile"),
        )));
        let case_dir = dir.path().join("worktrees").join("eval-x-case-0");
        std::fs::create_dir_all(&case_dir).unwrap();
        std::fs::write(case_dir.join("a.txt"), "x").unwrap();
        let workspace = registry.open(&case_dir).unwrap();
        let workspace_id = workspace.id().clone();
        let cleanup = CaseCleanup {
            registry: Arc::clone(&registry),
            workspace_id: Some(workspace_id.clone()),
            case_dir: case_dir.clone(),
        };
        drop(cleanup);
        assert!(!case_dir.exists());
        assert!(registry.get(&workspace_id).is_none());
    }

    #[test]
    fn startup_reconciles_running_eval_runs_and_removes_case_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let store_path = dir.path().join("schedules.sqlite");
        let run = EvalRun {
            id: "eval-left".to_string(),
            suite_id: "suite-1".to_string(),
            skill_version: None,
            employee_id: EmployeeId::from("emp-1"),
            model_ref: ModelRef::auto(),
            state: RunState::Running,
            case_ids: vec!["c1".to_string()],
            results: Vec::new(),
            spent_usd: "0".to_string(),
            notes: String::new(),
            created_ms: SafeU64::new(1),
        };
        {
            let store = WorkStore::open(&store_path).unwrap();
            store.insert_eval_run(&run).unwrap();
        }
        let scheduler = Scheduler::open(
            Arc::new(crate::work::WorkStore::open(&store_path).unwrap()),
            Arc::new(crate::base::clock::SystemClock::new()),
            windagent_events::Events::default(),
        )
        .unwrap();
        let loaded = scheduler.eval_get_run("eval-left").unwrap().unwrap();
        assert_eq!(loaded.state, RunState::Failed);
        assert_eq!(loaded.notes, "host stopped");

        let profile_root = ProfileRoot::new(dir.path().join("profile"));
        let worktrees = profile_root.root().join("worktrees");
        let case_dir = worktrees.join("eval-left-case-0");
        let unrelated = worktrees.join("other-dir");
        std::fs::create_dir_all(&case_dir).unwrap();
        std::fs::write(case_dir.join("f.txt"), "x").unwrap();
        std::fs::create_dir_all(&unrelated).unwrap();
        assert_eq!(cleanup_leftover_case_dirs(&profile_root), 1);
        assert!(!case_dir.exists());
        assert!(unrelated.exists());
    }

    #[test]
    fn resolve_fixture_accepts_regular_directory_and_rejects_bad_paths() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("ws");
        let fixture = workspace.join("fixtures").join("base");
        std::fs::create_dir_all(&fixture).unwrap();
        std::fs::write(fixture.join("README.md"), "x").unwrap();
        assert!(resolve_fixture(&workspace, "fixtures/base").is_ok());
        assert!(resolve_fixture(&workspace, "../outside").is_err());
        assert!(resolve_fixture(&workspace, "fixtures/../fixtures/base").is_err());
        assert!(ensure_no_reparse_components(&workspace, Path::new("fixtures")).is_ok());
    }

    #[cfg(windows)]
    fn create_junction(link: &Path, target: &Path) -> bool {
        use std::os::windows::process::CommandExt as _;
        std::process::Command::new("cmd")
            .creation_flags(0x0800_0000)
            .args(["/c", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }

    #[cfg(windows)]
    #[test]
    fn fixture_checker_and_resolver_reject_junction_components() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let outside = root.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "x").unwrap();
        let link = workspace.join("linked");
        if !create_junction(&link, &outside) {
            eprintln!("skipping junction assertions: mklink /J is unavailable");
            return;
        }
        assert!(ensure_no_reparse_components(&workspace, Path::new("linked")).is_err());
        assert!(resolve_fixture(&workspace, "linked").is_err());
        let _ = std::fs::remove_dir(&link);
    }

    #[tokio::test]
    async fn denied_must_pass_command_fails_and_never_executes() {
        let dir = tempfile::tempdir().unwrap();
        let paths = crate::memory::HostPaths::new(
            windagent_protocol::Profile::Dev,
            dir.path().join("config"),
            dir.path().join("data"),
            dir.path().join("logs"),
        )
        .unwrap();
        let state = crate::state::HostState::new(paths).unwrap();
        let case_dir = state
            .profile_root
            .root()
            .join("worktrees")
            .join("eval-deny-case-0");
        std::fs::create_dir_all(&case_dir).unwrap();
        let workspace = state.registry.open(&case_dir).unwrap();
        let guard_ctx = GuardContext {
            delegate_agents: Vec::new(),
            mcp_servers: Vec::new(),
            preapproved_keys: Vec::new(),
            workspace_root: CanonicalPath::new(&workspace.display_root().to_string_lossy()),
        };
        let rules = Rules {
            deny_command_prefixes: vec!["New-Item".to_string()],
            ..Rules::default()
        };
        let settings = state.settings_snapshot();
        let outcome = run_case_command(
            &state,
            "eval-deny",
            "case-1",
            "session-1",
            "New-Item -ItemType File -Path marker.txt -Force",
            &workspace,
            &settings,
            &rules,
            &guard_ctx,
        )
        .await;
        match outcome {
            CaseCommandResult::Failed(message) => {
                assert!(message.contains("blocked by host policy"), "{message}");
            }
            _ => panic!("expected the denied command to fail the case"),
        }
        assert!(
            !case_dir.join("marker.txt").exists(),
            "denied command must not execute"
        );
        let _ = state.registry.close(workspace.id());
        state.shutdown().await;
    }
}
