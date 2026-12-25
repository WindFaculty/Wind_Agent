//! `company.*`: phòng ban, nhân viên, mục tiêu, dự án, việc, đánh giá và
//! nhà cung cấp của công ty ảo.

mod convert;

use std::path::PathBuf;
use std::sync::Arc;

use windagent_api_v4::error::{ApiError, ErrorCode, ErrorDetails};
use windagent_api_v4::ns::company as q;
use windagent_api_v4::value::{Cursor, Empty, JobAccepted, SafeU64};
use windagent_company::{Company, Org};
use windagent_rpc::Router;

use super::{Bridge, Result, error, session};
use windagent_host_schedules::scheduler::company_orch;
use windagent_host_schedules::scheduler::company_orch::ops;

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<q::CompanyStart, _, _>(
        |bridge, params| async move { start(&bridge, params).await },
    );
    router.handle::<q::CompanyPause, _, _>(|bridge, _| async move { pause(&bridge).await });
    router.handle::<q::CompanySummaryGet, _, _>(|bridge, _| async move { summary(&bridge).await });
    router.handle::<q::CompanyOrgGet, _, _>(|bridge, _| async move { org_get(&bridge).await });
    router.handle::<q::CompanyOrgUpsert, _, _>(|bridge, params| async move {
        org_upsert(&bridge, params).await
    });
    router.handle::<q::CompanyTaskList, _, _>(|bridge, params| async move {
        task_list(&bridge, params).await
    });
    router.handle::<q::CompanyEmployeeUpsert, _, _>(|bridge, params| async move {
        employee_upsert(&bridge, params).await
    });
    router.handle::<q::CompanyEmployeeEnabledSet, _, _>(|bridge, params| async move {
        employee_enabled(&bridge, params).await
    });
    router.handle::<q::CompanyEmployeeDocGet, _, _>(|bridge, params| async move {
        doc_get(&bridge, params).await
    });
    router.handle::<q::CompanyEmployeeDocUpdate, _, _>(|bridge, params| async move {
        doc_update(&bridge, params).await
    });
    router.handle::<q::CompanyProjectUpsert, _, _>(|bridge, params| async move {
        project_upsert(&bridge, params).await
    });
    router.handle::<q::CompanyProjectList, _, _>(|bridge, params| async move {
        project_list(&bridge, params).await
    });
    router.handle::<q::CompanyEvalSuiteUpsert, _, _>(|bridge, params| async move {
        eval_suite_upsert(&bridge, params).await
    });
    router.handle::<q::CompanyEvalRun, _, _>(|bridge, params| async move {
        eval_run(&bridge, params).await
    });
    router.handle::<q::CompanyEvalGet, _, _>(|bridge, params| async move {
        eval_get(&bridge, params).await
    });
    router.handle::<q::CompanyTeamList, _, _>(|bridge, params| async move {
        team_list(&bridge, params).await
    });
    router.handle::<q::CompanyTeamInstall, _, _>(|bridge, params| async move {
        team_install(&bridge, params).await
    });
    router.handle::<q::CompanyTeamUninstall, _, _>(|bridge, params| async move {
        team_uninstall(&bridge, params).await
    });
    router.handle::<q::CompanyConnectorUpsert, _, _>(|bridge, params| async move {
        connector_upsert(&bridge, params).await
    });
    router.handle::<q::CompanyConnectorList, _, _>(|bridge, _| async move {
        connector_list(&bridge).await
    });
}

fn conflict(current: SafeU64) -> ApiError {
    ApiError::new(
        ErrorCode::Conflict,
        "Dữ liệu đã đổi ở nơi khác. Hãy đọc lại rồi thử lại.",
    )
    .with_details(ErrorDetails {
        current_revision: Some(current),
        ..ErrorDetails::default()
    })
}

/// So revision người gọi giữ với bản ghi hiện có ngay trước khi ghi.
fn check_revision(expected: Option<SafeU64>, current: SafeU64) -> Result<()> {
    match expected {
        Some(value) if value != current => Err(conflict(current)),
        _ => Ok(()),
    }
}

fn revision_zero() -> SafeU64 {
    SafeU64::new(0)
}

async fn start(bridge: &Bridge, params: q::CompanyStartParams) -> Result<q::Goal> {
    let request = windagent_company_api::CompanyStartParams {
        goal_title: params.goal_title,
        goal_statement: params.goal_statement,
    };
    let goal_id = ops::start(&bridge.state, &request)
        .await
        .map_err(error::from_failure)?;
    org(bridge)?
        .goals
        .into_iter()
        .find(|goal| goal.id == goal_id)
        .map(convert::goal)
        .ok_or_else(|| error::internal("mục tiêu vừa tạo không có trong công ty"))
}

async fn pause(bridge: &Bridge) -> Result<q::CompanyPauseResult> {
    let cancelled = ops::pause(&bridge.state)
        .await
        .map_err(error::from_failure)?;
    Ok(q::CompanyPauseResult {
        cancelled_runs: u32::try_from(cancelled).unwrap_or(u32::MAX),
    })
}

fn company(bridge: &Bridge) -> &Company {
    &bridge.state.scheduler.company
}

fn org(bridge: &Bridge) -> Result<Org> {
    company(bridge).org().map_err(error::from_failure)
}

async fn summary(bridge: &Bridge) -> Result<q::CompanySummary> {
    let summary = company(bridge)
        .summary(
            bridge
                .state
                .gateway
                .budget_status()
                .await
                .map_err(error::from_failure)?,
        )
        .map_err(error::from_failure)?;
    Ok(convert::summary(summary))
}

async fn org_get(bridge: &Bridge) -> Result<q::CompanyOrg> {
    let result = org(bridge)?;
    Ok(q::CompanyOrg {
        departments: result
            .departments
            .into_iter()
            .map(convert::department)
            .collect(),
        employees: result
            .employees
            .into_iter()
            .map(convert::employee)
            .collect(),
        goals: result.goals.into_iter().map(convert::goal).collect(),
        projects: result.projects.into_iter().map(convert::project).collect(),
    })
}

async fn org_upsert(bridge: &Bridge, params: q::CompanyOrgUpsertParams) -> Result<q::Department> {
    let expected = params.expected_revision;
    let department = convert::domain_department(params);
    let _guard = bridge.state.company_lock.lock().await;
    let org = org(bridge)?;
    let current = org
        .departments
        .into_iter()
        .find(|item| item.id == department.id)
        .map_or_else(revision_zero, |item| convert::department(item).revision);
    check_revision(expected, current)?;
    let department = company(bridge)
        .upsert_department(&department)
        .map_err(error::from_failure)?;
    Ok(convert::department(department))
}

async fn task_list(
    bridge: &Bridge,
    params: q::CompanyTaskListParams,
) -> Result<q::CompanyTaskListResult> {
    let cursor = params
        .cursor
        .as_ref()
        .map(|cursor| parse_cursor(cursor.as_str()))
        .transpose()?;
    let tasks = company_orch::list_company_tasks(
        &bridge.state.work,
        params.goal_id.map(|id| id.0.into()).as_ref(),
        params.state.map(convert::domain_task_state_filter),
    )
    .map_err(error::internal)?;
    let mut items: Vec<q::CompanyTask> = tasks.into_iter().map(convert::task).collect();
    items.sort_by(|a, b| {
        b.created_ms
            .get()
            .cmp(&a.created_ms.get())
            .then_with(|| b.task_id.as_str().cmp(a.task_id.as_str()))
    });
    if let Some((at, id)) = cursor {
        items.retain(|task| {
            task.created_ms.get() < at
                || (task.created_ms.get() == at && task.task_id.as_str() < id.as_str())
        });
    }
    let limit = session::page_size(params.limit);
    let has_more = items.len() > limit;
    items.truncate(limit);
    let next_cursor = if has_more {
        items.last().map(|task| {
            Cursor::from(format!(
                "{}|{}",
                task.created_ms.get(),
                task.task_id.as_str()
            ))
        })
    } else {
        None
    };
    Ok(q::CompanyTaskListResult { items, next_cursor })
}

fn parse_cursor(cursor: &str) -> Result<(u64, String)> {
    let (at, id) = cursor.split_once('|').ok_or_else(session::bad_cursor)?;
    let at = at.parse::<u64>().map_err(|_| session::bad_cursor())?;
    Ok((at, id.to_owned()))
}

async fn employee_upsert(bridge: &Bridge, params: q::EmployeeUpsertParams) -> Result<q::Employee> {
    let expected = params.expected_revision;
    let employee_id = params.employee_id;
    let spec = params.spec;
    let _guard = bridge.state.company_lock.lock().await;
    let org = org(bridge)?;
    let existing = employee_id
        .as_ref()
        .and_then(|id| org.employees.iter().find(|item| item.id.0 == id.0));
    let current = existing.map_or_else(revision_zero, |item| super::convert::num(item.updated_ms));
    check_revision(expected, current)?;
    let created_ms = existing.map(|item| super::convert::num(item.created_ms));
    let employee = convert::domain_employee(employee_id, spec, created_ms, None);
    let employee = ops::upsert_employee(&bridge.state, &employee).map_err(error::from_failure)?;
    Ok(convert::employee(employee))
}

async fn employee_enabled(
    bridge: &Bridge,
    params: q::EmployeeEnabledSetParams,
) -> Result<q::Employee> {
    let _guard = bridge.state.company_lock.lock().await;
    let org = org(bridge)?;
    let current = org
        .employees
        .into_iter()
        .find(|item| item.id.0 == params.employee_id.0)
        .map_or_else(revision_zero, |item| super::convert::num(item.updated_ms));
    check_revision(params.expected_revision, current)?;
    let employee =
        ops::enable_employee(&bridge.state, &params.employee_id.0.into(), params.enabled)
            .map_err(error::from_failure)?;
    Ok(convert::employee(employee))
}

async fn doc_get(bridge: &Bridge, params: q::EmployeeDocGetParams) -> Result<q::EmployeeDoc> {
    let kind = match params.kind {
        q::EmployeeDocKind::Soul => windagent_company_api::EmployeeDocKind::Soul,
        q::EmployeeDocKind::Memory => windagent_company_api::EmployeeDocKind::Memory,
    };
    let doc = ops::read_doc(&bridge.state, &params.employee_id.0.clone().into(), kind)
        .map_err(error::from_failure)?;
    Ok(q::EmployeeDoc {
        employee_id: params.employee_id,
        kind: params.kind,
        content: doc.content,
        max_bytes: super::convert::num(doc.max_bytes),
        revision: super::convert::num(doc.updated_ms),
        updated_ms: super::convert::num(doc.updated_ms),
    })
}

async fn doc_update(bridge: &Bridge, params: q::EmployeeDocUpdateParams) -> Result<q::EmployeeDoc> {
    let kind = match params.kind {
        q::EmployeeDocKind::Soul => windagent_company_api::EmployeeDocKind::Soul,
        q::EmployeeDocKind::Memory => windagent_company_api::EmployeeDocKind::Memory,
    };
    let doc = ops::update_doc(
        &bridge.state,
        &params.employee_id.0.clone().into(),
        kind,
        &params.content,
        params.expected_revision.map(super::convert::domain_num),
    )
    .map_err(error::from_failure)?;
    Ok(q::EmployeeDoc {
        employee_id: params.employee_id,
        kind: params.kind,
        content: doc.content,
        max_bytes: super::convert::num(doc.max_bytes),
        revision: super::convert::num(doc.updated_ms),
        updated_ms: super::convert::num(doc.updated_ms),
    })
}

async fn project_upsert(bridge: &Bridge, params: q::ProjectUpsertParams) -> Result<q::Project> {
    let expected = params.expected_revision;
    let project = convert::domain_project(params);
    let _guard = bridge.state.company_lock.lock().await;
    let projects = company(bridge)
        .projects(None)
        .map_err(error::from_failure)?;
    let current = projects
        .into_iter()
        .find(|item| item.id == project.id)
        .map_or_else(revision_zero, |item| convert::project(item).revision);
    check_revision(expected, current)?;
    let project = company(bridge)
        .upsert_project(&project)
        .map_err(error::from_failure)?;
    Ok(convert::project(project))
}

async fn project_list(
    bridge: &Bridge,
    params: q::ProjectListParams,
) -> Result<q::ProjectListResult> {
    let projects = company(bridge)
        .projects(params.goal_id.map(|id| id.0.into()).as_ref())
        .map_err(error::from_failure)?;
    Ok(q::ProjectListResult {
        items: projects.into_iter().map(convert::project).collect(),
    })
}

async fn eval_suite_upsert(
    bridge: &Bridge,
    params: q::EvalSuiteUpsertParams,
) -> Result<q::EvalSuite> {
    let expected = params.expected_revision;
    let suite = convert::domain_eval_suite(params);
    let _guard = bridge.state.company_lock.lock().await;
    let current = company(bridge)
        .suite(&suite.id)
        .map_err(error::from_failure)?
        .map_or_else(revision_zero, |item| convert::eval_suite(item).revision);
    check_revision(expected, current)?;
    let suite = company(bridge)
        .upsert_suite(&suite)
        .map_err(error::from_failure)?;
    Ok(convert::eval_suite(suite))
}

async fn eval_run(bridge: &Arc<Bridge>, params: q::EvalRunParams) -> Result<JobAccepted> {
    let worker = Arc::clone(bridge);
    let jobs = Arc::clone(&bridge.jobs);
    Ok(
        jobs.start::<q::CompanyEvalRun, _, _>("Chạy bộ đánh giá", move |_handle| async move {
            let run = ops::run_eval(
                &worker.state,
                &params.suite_id.0,
                &params.employee_id.0.into(),
                params.skill_version,
            )
            .map_err(error::from_failure)?;
            Ok(q::CompanyEvalRunResult {
                eval_run_id: run.id.into(),
            })
        }),
    )
}

async fn eval_get(bridge: &Bridge, params: q::EvalGetParams) -> Result<q::EvalRun> {
    let run = company(bridge)
        .eval_run(&params.eval_run_id.0)
        .map_err(error::from_failure)?
        .ok_or_else(|| error::from_code(windagent_types::ErrorCode::NotFound))?;
    Ok(convert::eval_run(run))
}

async fn team_list(bridge: &Bridge, params: q::TeamListParams) -> Result<q::TeamListResult> {
    let teams = company(bridge).teams(&match params.dir {
        Some(dir) if dir.trim().is_empty() => {
            return Err(error::from_code(windagent_types::ErrorCode::InvalidParams));
        }
        Some(dir) => PathBuf::from(dir),
        None => bridge.state.profile_root.catalog_dir(),
    });
    Ok(q::TeamListResult {
        items: teams.into_iter().map(convert::team).collect(),
    })
}

async fn team_install(
    bridge: &Bridge,
    params: q::TeamInstallParams,
) -> Result<q::TeamInstallResult> {
    let (employees, departments) = ops::install_team(&bridge.state, &params.key, &params.version)
        .map_err(error::from_failure)?;
    Ok(q::TeamInstallResult {
        installed_employees: u32::try_from(employees).unwrap_or(u32::MAX),
        departments: u32::try_from(departments).unwrap_or(u32::MAX),
    })
}

async fn team_uninstall(bridge: &Bridge, params: q::TeamUninstallParams) -> Result<Empty> {
    ops::uninstall_team(&bridge.state, &params.key).map_err(error::from_failure)?;
    Ok(Empty {})
}

async fn connector_upsert(
    bridge: &Bridge,
    params: q::ConnectorUpsertParams,
) -> Result<q::ConnectorAccount> {
    let expected = params.expected_revision;
    let account = convert::domain_connector(params);
    let _guard = bridge.state.company_lock.lock().await;
    let accounts = company(bridge).connectors().map_err(error::from_failure)?;
    let current = accounts
        .into_iter()
        .find(|item| item.id == account.id)
        .map_or_else(revision_zero, |item| convert::connector(item).revision);
    check_revision(expected, current)?;
    let account = company(bridge)
        .upsert_connector(&account)
        .map_err(error::from_failure)?;
    Ok(convert::connector(account))
}

async fn connector_list(bridge: &Bridge) -> Result<q::ConnectorListResult> {
    let accounts = company(bridge).connectors().map_err(error::from_failure)?;
    Ok(q::ConnectorListResult {
        items: accounts.into_iter().map(convert::connector).collect(),
    })
}
