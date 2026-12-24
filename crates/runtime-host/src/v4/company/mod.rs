//! `company.*`: phòng ban, nhân viên, mục tiêu, dự án, việc, đánh giá và
//! nhà cung cấp của công ty ảo.

mod convert;

use std::sync::Arc;

use serde_json::json;
use windagent_api_v4::error::{ApiError, ErrorCode, ErrorDetails};
use windagent_api_v4::ns::company as q;
use windagent_api_v4::value::{Cursor, Empty, JobAccepted, SafeU64};
use windagent_protocol::v3 as p;
use windagent_rpc::Router;

use super::{Bridge, Result, error, session};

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
    let started: p::CompanyStartResult = bridge
        .v3(
            "company/start",
            &json!({
                "goal_title": params.goal_title,
                "goal_statement": params.goal_statement,
            }),
        )
        .await?;
    let org: p::CompanyOrgGetResult = bridge.v3("company/org/get", &json!({})).await?;
    org.goals
        .into_iter()
        .find(|goal| goal.id == started.goal_id)
        .map(convert::goal)
        .ok_or_else(|| error::internal("mục tiêu vừa tạo không có trong công ty"))
}

async fn pause(bridge: &Bridge) -> Result<q::CompanyPauseResult> {
    let result: p::CompanyPauseResult = bridge.v3("company/pause", &json!({})).await?;
    Ok(q::CompanyPauseResult {
        cancelled_runs: u32::try_from(result.cancelled_runs.get()).unwrap_or(u32::MAX),
    })
}

async fn summary(bridge: &Bridge) -> Result<q::CompanySummary> {
    let result: p::CompanySummaryResult = bridge.v3("company/summary", &json!({})).await?;
    Ok(convert::summary(result.summary))
}

async fn org_get(bridge: &Bridge) -> Result<q::CompanyOrg> {
    let result: p::CompanyOrgGetResult = bridge.v3("company/org/get", &json!({})).await?;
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
    let department = convert::v3_department(params);
    let _guard = bridge.state.company_lock.lock().await;
    let org: p::CompanyOrgGetResult = bridge.v3("company/org/get", &json!({})).await?;
    let current = org
        .departments
        .into_iter()
        .find(|item| item.id == department.id)
        .map_or_else(revision_zero, |item| convert::department(item).revision);
    check_revision(expected, current)?;
    let result: p::CompanyOrgUpsertResult = bridge
        .v3("company/org/upsert", &json!({ "department": department }))
        .await?;
    Ok(convert::department(result.department))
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
    let result: p::CompanyTaskListResult = bridge
        .v3(
            "company/task/list",
            &json!({
                "goal_id": params.goal_id.map(|id| id.0),
                "state": params.state.map(convert::v3_task_state_filter),
            }),
        )
        .await?;
    let mut items: Vec<q::CompanyTask> = result.tasks.into_iter().map(convert::task).collect();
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
    let org: p::CompanyOrgGetResult = bridge.v3("company/org/get", &json!({})).await?;
    let existing = employee_id
        .as_ref()
        .and_then(|id| org.employees.iter().find(|item| item.id.0 == id.0));
    let current = existing.map_or_else(revision_zero, |item| super::convert::num(item.updated_ms));
    check_revision(expected, current)?;
    let created_ms = existing.map(|item| super::convert::num(item.created_ms));
    let employee = convert::v3_employee(employee_id, spec, created_ms, None);
    let result: p::CompanyEmployeeUpsertResult = bridge
        .v3("company/employee/upsert", &json!({ "employee": employee }))
        .await?;
    Ok(convert::employee(result.employee))
}

async fn employee_enabled(
    bridge: &Bridge,
    params: q::EmployeeEnabledSetParams,
) -> Result<q::Employee> {
    let _guard = bridge.state.company_lock.lock().await;
    let org: p::CompanyOrgGetResult = bridge.v3("company/org/get", &json!({})).await?;
    let current = org
        .employees
        .into_iter()
        .find(|item| item.id.0 == params.employee_id.0)
        .map_or_else(revision_zero, |item| super::convert::num(item.updated_ms));
    check_revision(params.expected_revision, current)?;
    let result: p::CompanyEmployeeSetEnabledResult = bridge
        .v3(
            "company/employee/set_enabled",
            &json!({ "employee_id": params.employee_id.0, "enabled": params.enabled }),
        )
        .await?;
    Ok(convert::employee(result.employee))
}

async fn doc_get(bridge: &Bridge, params: q::EmployeeDocGetParams) -> Result<q::EmployeeDoc> {
    let kind = match params.kind {
        q::EmployeeDocKind::Soul => p::EmployeeDocKind::Soul,
        q::EmployeeDocKind::Memory => p::EmployeeDocKind::Memory,
    };
    let result: p::CompanyEmployeeDocGetResult = bridge
        .v3(
            "company/employee/doc/get",
            &json!({ "employee_id": params.employee_id.0, "kind": kind }),
        )
        .await?;
    Ok(q::EmployeeDoc {
        employee_id: result.employee_id.0.into(),
        kind: params.kind,
        content: result.content,
        max_bytes: super::convert::num(result.max_bytes),
        revision: super::convert::num(result.updated_ms),
        updated_ms: super::convert::num(result.updated_ms),
    })
}

async fn doc_update(bridge: &Bridge, params: q::EmployeeDocUpdateParams) -> Result<q::EmployeeDoc> {
    let kind = match params.kind {
        q::EmployeeDocKind::Soul => p::EmployeeDocKind::Soul,
        q::EmployeeDocKind::Memory => p::EmployeeDocKind::Memory,
    };
    let result: p::CompanyEmployeeDocUpdateResult = bridge
        .v3(
            "company/employee/doc/update",
            &json!({
                "employee_id": params.employee_id.0,
                "kind": kind,
                "content": params.content,
                "expected_updated_ms": params.expected_revision.map(|v| v.get()),
            }),
        )
        .await?;
    Ok(q::EmployeeDoc {
        employee_id: result.employee_id.0.into(),
        kind: params.kind,
        content: result.content,
        max_bytes: super::convert::num(result.max_bytes),
        revision: super::convert::num(result.updated_ms),
        updated_ms: super::convert::num(result.updated_ms),
    })
}

async fn project_upsert(bridge: &Bridge, params: q::ProjectUpsertParams) -> Result<q::Project> {
    let expected = params.expected_revision;
    let project = convert::v3_project(params);
    let _guard = bridge.state.company_lock.lock().await;
    let list: p::CompanyProjectListResult = bridge.v3("company/project/list", &json!({})).await?;
    let current = list
        .projects
        .into_iter()
        .find(|item| item.id == project.id)
        .map_or_else(revision_zero, |item| convert::project(item).revision);
    check_revision(expected, current)?;
    let result: p::CompanyProjectUpsertResult = bridge
        .v3("company/project/upsert", &json!({ "project": project }))
        .await?;
    Ok(convert::project(result.project))
}

async fn project_list(
    bridge: &Bridge,
    params: q::ProjectListParams,
) -> Result<q::ProjectListResult> {
    let result: p::CompanyProjectListResult = bridge
        .v3(
            "company/project/list",
            &json!({ "goal_id": params.goal_id.map(|id| id.0) }),
        )
        .await?;
    Ok(q::ProjectListResult {
        items: result.projects.into_iter().map(convert::project).collect(),
    })
}

async fn eval_suite_upsert(
    bridge: &Bridge,
    params: q::EvalSuiteUpsertParams,
) -> Result<q::EvalSuite> {
    let expected = params.expected_revision;
    let suite = convert::v3_eval_suite(params);
    let _guard = bridge.state.company_lock.lock().await;
    let current = bridge
        .state
        .scheduler
        .company
        .suite(&suite.id)
        .map_err(|error| error::internal(format!("{error:?}")))?
        .map_or_else(revision_zero, |item| convert::eval_suite(item).revision);
    check_revision(expected, current)?;
    let result: p::CompanyEvalSuiteUpsertResult = bridge
        .v3("company/eval/suite/upsert", &json!({ "suite": suite }))
        .await?;
    Ok(convert::eval_suite(result.suite))
}

async fn eval_run(bridge: &Arc<Bridge>, params: q::EvalRunParams) -> Result<JobAccepted> {
    let worker = Arc::clone(bridge);
    let jobs = Arc::clone(&bridge.jobs);
    Ok(
        jobs.start::<q::CompanyEvalRun, _, _>("Chạy bộ đánh giá", move |_handle| async move {
            let result: p::CompanyEvalRunResult = worker
                .v3(
                    "company/eval/run",
                    &json!({
                        "suite_id": params.suite_id.0,
                        "employee_id": params.employee_id.0,
                        "skill_version": params.skill_version,
                    }),
                )
                .await?;
            Ok(q::CompanyEvalRunResult {
                eval_run_id: result.run.id.into(),
            })
        }),
    )
}

async fn eval_get(bridge: &Bridge, params: q::EvalGetParams) -> Result<q::EvalRun> {
    let result: p::CompanyEvalGetResult = bridge
        .v3(
            "company/eval/get",
            &json!({ "run_id": params.eval_run_id.0 }),
        )
        .await?;
    Ok(convert::eval_run(result.run))
}

async fn team_list(bridge: &Bridge, params: q::TeamListParams) -> Result<q::TeamListResult> {
    let result: p::CompanyTeamListResult = bridge
        .v3("company/team/list", &json!({ "dir": params.dir }))
        .await?;
    Ok(q::TeamListResult {
        items: result.teams.into_iter().map(convert::team).collect(),
    })
}

async fn team_install(
    bridge: &Bridge,
    params: q::TeamInstallParams,
) -> Result<q::TeamInstallResult> {
    let result: p::CompanyTeamInstallResult = bridge
        .v3(
            "company/team/install",
            &json!({ "key": params.key, "version": params.version }),
        )
        .await?;
    Ok(q::TeamInstallResult {
        installed_employees: u32::try_from(result.installed_employees.get()).unwrap_or(u32::MAX),
        departments: u32::try_from(result.departments.get()).unwrap_or(u32::MAX),
    })
}

async fn team_uninstall(bridge: &Bridge, params: q::TeamUninstallParams) -> Result<Empty> {
    bridge
        .v3::<_, p::CompanyTeamUninstallResult>(
            "company/team/uninstall",
            &json!({ "key": params.key }),
        )
        .await?;
    Ok(Empty {})
}

async fn connector_upsert(
    bridge: &Bridge,
    params: q::ConnectorUpsertParams,
) -> Result<q::ConnectorAccount> {
    let expected = params.expected_revision;
    let account = convert::v3_connector(params);
    let _guard = bridge.state.company_lock.lock().await;
    let list: p::CompanyConnectorListResult =
        bridge.v3("company/connector/list", &json!({})).await?;
    let current = list
        .accounts
        .into_iter()
        .find(|item| item.id == account.id)
        .map_or_else(revision_zero, |item| convert::connector(item).revision);
    check_revision(expected, current)?;
    let result: p::CompanyConnectorUpsertResult = bridge
        .v3("company/connector/upsert", &json!({ "account": account }))
        .await?;
    Ok(convert::connector(result.account))
}

async fn connector_list(bridge: &Bridge) -> Result<q::ConnectorListResult> {
    let result: p::CompanyConnectorListResult =
        bridge.v3("company/connector/list", &json!({})).await?;
    Ok(q::ConnectorListResult {
        items: result
            .accounts
            .into_iter()
            .map(convert::connector)
            .collect(),
    })
}
