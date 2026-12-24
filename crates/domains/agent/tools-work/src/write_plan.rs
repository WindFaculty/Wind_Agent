//! `write_plan`: writes lightweight plans to `.windagent/plans/<plan_id>.md`
//! and full spec files (`requirements.md`, `design.md`, `tasks.md`) to
//! `.windagent/specs/<spec_id>/` atomically (DES-G5-014, DES-G5-202, DES-G5-203).

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use windagent_policy_api::Action;
use windagent_session_api::{SessionUpdate, ToolKind};

use windagent_agent_api::plan::ProposedPlanRecord;
use windagent_agent_api::tool::{
    DefaultPolicy, FileActionKind, Tool, ToolContext, ToolManifest, ToolOutcome, file_action,
    params_schema,
};
use windagent_agent_context::plan::{
    MAX_WRITE_PLAN_BYTES, PLANS_DIR_REL, SPECS_DIR_REL, SpecFile, derive_spec_id,
    resolve_plan_target, resolve_spec_target, validate_spec_id, write_plan_file, write_spec_file,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WritePlanKind {
    Plan,
    Spec,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WritePlanParams {
    /// Target kind: `"plan"` (default) or `"spec"`.
    #[serde(default)]
    pub kind: Option<WritePlanKind>,
    /// Plan title (plan form).
    #[serde(default)]
    pub title: Option<String>,
    /// Markdown body of the plan (plan form; max 128 KiB).
    #[serde(default)]
    pub body: Option<String>,
    /// Spec slug under `.windagent/specs/<spec_id>/` (spec form; omitted on
    /// first `requirements.md` write so the host derives it).
    #[serde(default)]
    pub spec_id: Option<String>,
    /// Target file name: `"plan"` for plan form, or `"requirements"`,
    /// `"design"`, `"tasks"` (with optional `.md` suffix) for spec form.
    #[serde(default)]
    pub file: Option<String>,
    /// Markdown content for spec files (or plan form when using `file: "plan"`;
    /// max 128 KiB).
    #[serde(default)]
    pub content: Option<String>,
}

enum ParsedWritePlan<'a> {
    Plan {
        title: Option<&'a str>,
        body: &'a str,
    },
    Spec {
        spec_id: Option<&'a str>,
        file: SpecFile,
        content: &'a str,
    },
}

fn parse_request(params: &WritePlanParams) -> Result<ParsedWritePlan<'_>, String> {
    let kind = params.kind.unwrap_or(WritePlanKind::Plan);
    match kind {
        WritePlanKind::Plan => {
            if params.spec_id.is_some() {
                return Err("Tham số spec_id chỉ dùng với kind = \"spec\".".to_string());
            }
            if let Some(file) = &params.file {
                let trimmed = file.trim();
                if trimmed != "plan" && trimmed != "plan.md" {
                    return Err(format!(
                        "Tên tệp không hợp lệ cho plan: `{trimmed}`. Chỉ cho phép `plan` hoặc bỏ trống."
                    ));
                }
            }
            let body = params
                .body
                .as_deref()
                .or(params.content.as_deref())
                .ok_or_else(|| "Thiếu nội dung plan (`body`).".to_string())?;
            if body.trim().is_empty() {
                return Err("Nội dung plan không được để trống.".to_string());
            }
            if body.len() > MAX_WRITE_PLAN_BYTES {
                return Err(format!(
                    "Nội dung plan vượt quá giới hạn {} byte.",
                    MAX_WRITE_PLAN_BYTES
                ));
            }
            Ok(ParsedWritePlan::Plan {
                title: params.title.as_deref(),
                body,
            })
        }
        WritePlanKind::Spec => {
            let file_raw = params.file.as_deref().ok_or_else(|| {
                "Thiếu tham số `file` cho spec (requirements|design|tasks).".to_string()
            })?;
            let file = SpecFile::parse(file_raw)?;
            let content = params
                .content
                .as_deref()
                .or(params.body.as_deref())
                .ok_or_else(|| "Thiếu tham số `content` cho spec.".to_string())?;
            if content.len() > MAX_WRITE_PLAN_BYTES {
                return Err(format!(
                    "Nội dung spec vượt quá giới hạn {} byte.",
                    MAX_WRITE_PLAN_BYTES
                ));
            }
            let spec_id = params
                .spec_id
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty());
            if let Some(id) = spec_id {
                validate_spec_id(id)?;
            } else if file != SpecFile::Requirements {
                return Err(format!(
                    "Cần cung cấp spec_id khi ghi {}.",
                    file.file_name()
                ));
            }
            Ok(ParsedWritePlan::Spec {
                spec_id,
                file,
                content,
            })
        }
    }
}

pub struct WritePlan;

impl Tool for WritePlan {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "write_plan".to_string(),
            description: "Write a lightweight plan ({title, body}) to .windagent/plans/<plan_id>.md or a spec file ({kind: \"spec\", spec_id?, file: \"requirements\"|\"design\"|\"tasks\", content}) to .windagent/specs/<spec_id>/. Max 128 KiB per call. Only writes inside the allowed plan/spec roots.".to_string(),
            parameters: params_schema::<WritePlanParams>(),
            kind: ToolKind::Edit,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(&self, args: &Value, ctx: &ToolContext) -> Result<Vec<Action>, String> {
        let params: WritePlanParams =
            serde_json::from_value(args.clone()).map_err(|error| error.to_string())?;
        let parsed = parse_request(&params)?;
        let rel_path = match parsed {
            ParsedWritePlan::Plan { .. } => {
                resolve_plan_target(&*ctx.workspace, "plan.md")?;
                format!("{PLANS_DIR_REL}/plan.md")
            }
            ParsedWritePlan::Spec {
                spec_id,
                file,
                content,
            } => {
                let id = match spec_id {
                    Some(id) => id.to_string(),
                    None => derive_spec_id(&*ctx.workspace, content),
                };
                resolve_spec_target(&*ctx.workspace, &id, file)?;
                format!("{SPECS_DIR_REL}/{id}/{}", file.file_name())
            }
        };
        Ok(vec![file_action(
            &*ctx.workspace,
            &rel_path,
            FileActionKind::Write,
        )?])
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: WritePlanParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => {
                    return ToolOutcome::error(format!("Tham số không hợp lệ: {error}"))
                        .without_untrusted();
                }
            };
            let parsed = match parse_request(&params) {
                Ok(parsed) => parsed,
                Err(error) => return ToolOutcome::error(error).without_untrusted(),
            };
            match parsed {
                ParsedWritePlan::Plan { title, body } => {
                    let written = match write_plan_file(&*ctx.workspace, title, body) {
                        Ok(written) => written,
                        Err(error) => return ToolOutcome::error(error).without_untrusted(),
                    };
                    ctx.session.record_turn_plan(
                        &ctx.turn_id,
                        ProposedPlanRecord {
                            plan_id: written.plan_id.clone(),
                            path: written.path.clone(),
                            title: written.title.clone(),
                            text: written.text.clone(),
                        },
                    );
                    let payload = json!({
                        "plan_id": written.plan_id,
                        "path": written.path,
                        "task_count": written.task_count,
                    });
                    ToolOutcome::ok(payload.to_string()).without_untrusted()
                }
                ParsedWritePlan::Spec {
                    spec_id,
                    file,
                    content,
                } => {
                    let written = match write_spec_file(&*ctx.workspace, spec_id, file, content) {
                        Ok(written) => written,
                        Err(error) => return ToolOutcome::error(error).without_untrusted(),
                    };
                    ctx.session.mark_turn_write_plan_called(&ctx.turn_id);
                    ctx.emit(SessionUpdate::SpecUpdated {
                        spec_id: written.spec_id.clone(),
                        requirements_path: written.requirements_path.clone(),
                        design_path: written.design_path.clone(),
                        tasks_path: written.tasks_path.clone(),
                        tasks: written.tasks.clone(),
                    })
                    .await;
                    let payload = if written.warnings.is_empty() {
                        json!({
                            "spec_id": written.spec_id,
                            "path": written.path,
                            "task_count": written.tasks.len(),
                        })
                    } else {
                        json!({
                            "spec_id": written.spec_id,
                            "path": written.path,
                            "task_count": written.tasks.len(),
                            "warnings": written.warnings,
                        })
                    };
                    ToolOutcome::ok(payload.to_string()).without_untrusted()
                }
            }
        })
    }
}
