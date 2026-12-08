//! Edit tools: apply_patch, edit, write_file.

use std::collections::HashMap;

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use windagent_policy::Action;
use windagent_protocol::v3::{ToolKind, VersionToken};
use windagent_workspace::changeset::{ChangeSetDraft, ChangeSetMeta, Edit};
use windagent_workspace::paths::path_string;
use windagent_workspace::read::ReadResult;
use windagent_workspace::{ChangeSet, WorkspaceError, read};

use crate::tools::{
    DefaultPolicy, FileActionKind, Tool, ToolContext, ToolManifest, ToolOutcome, file_action,
    params_schema, patch_targets,
};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplyPatchParams {
    /// Codex patch envelope: *** Begin Patch ... *** End Patch.
    pub patch: String,
}

pub struct ApplyPatch;

impl Tool for ApplyPatch {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "apply_patch".to_string(),
            description: "Apply one Codex patch envelope with Add/Update/Delete File and Move to sections. Use it for multi-hunk or multi-file edits. Read a file before updating it.".to_string(),
            parameters: params_schema::<ApplyPatchParams>(),
            kind: ToolKind::Edit,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(&self, args: &Value, ctx: &ToolContext) -> Result<Vec<Action>, String> {
        let params: ApplyPatchParams =
            serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
        let targets = patch_targets(&params.patch);
        if targets.is_empty() {
            return Ok(vec![Action::Other]);
        }
        targets
            .iter()
            .map(|(path, kind)| file_action(&ctx.workspace, path, *kind))
            .collect()
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: ApplyPatchParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => return ToolOutcome::error(format!("Tham số không hợp lệ: {error}")),
            };
            let known: HashMap<String, VersionToken> = ctx.session.version_map();
            let draft = ChangeSetDraft::new(ctx.workspace.clone()).meta(ChangeSetMeta {
                source: ctx
                    .session
                    .change_source()
                    .unwrap_or(windagent_protocol::v3::ChangeSource::Agent),
                session_id: Some(ctx.session.id().clone()),
                turn_id: Some(ctx.turn_id.clone()),
                tool_call_id: Some(ctx.tool_call_id.clone()),
            });
            let draft = match draft.apply_patch_checked(&params.patch, &known) {
                Ok(draft) => draft,
                Err(error) => return ToolOutcome::error(patch_error(error)),
            };
            let changeset = match draft.build() {
                Ok(changeset) => changeset,
                Err(error) => return ToolOutcome::error(error.to_string()),
            };
            let summary = changeset_summary(&changeset);
            let for_record = changeset.clone();
            match ctx.workspace.commit(changeset).await {
                Ok(_) => {
                    ctx.session
                        .forget_versions(summary.paths.iter().map(String::as_str));
                    ctx.record_changeset(&for_record).await;
                    refresh_versions(ctx, &summary.paths);
                    let mut text = format!(
                        "Đã áp dụng thay đổi ({} tệp):\n{}",
                        summary.paths.len(),
                        summary.text
                    );
                    if let Some(notice) = summary.notice {
                        text.push('\n');
                        text.push_str(&notice);
                    }
                    ToolOutcome::ok(text)
                }
                Err(error) => ToolOutcome::error(commit_error(error)),
            }
        })
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditParams {
    /// Workspace-relative or absolute path.
    pub path: String,
    /// Exact text to replace; must occur once unless replace_all is true.
    pub old_string: String,
    pub new_string: String,
    #[serde(default)]
    pub replace_all: Option<bool>,
}

pub struct EditTool;

impl Tool for EditTool {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "edit".to_string(),
            description: "Replace an exact string in one file. Read the file first; the edit uses the version from that read and fails if the file changed.".to_string(),
            parameters: params_schema::<EditParams>(),
            kind: ToolKind::Edit,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(&self, args: &Value, ctx: &ToolContext) -> Result<Vec<Action>, String> {
        let params: EditParams = serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
        Ok(vec![file_action(
            &ctx.workspace,
            &params.path,
            FileActionKind::Write,
        )?])
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: EditParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => return ToolOutcome::error(format!("Tham số không hợp lệ: {error}")),
            };
            let resolved = match ctx.resolve(&params.path) {
                Ok(resolved) => resolved,
                Err(error) => return ToolOutcome::error(error.to_string()),
            };
            let Some(base) = ctx.version(&resolved.display) else {
                return ToolOutcome::error(
                    "Chưa đọc tệp này trong phiên; hãy read_file trước khi sửa.".to_string(),
                );
            };
            let draft = ChangeSetDraft::new(ctx.workspace.clone()).meta(ChangeSetMeta {
                source: ctx
                    .session
                    .change_source()
                    .unwrap_or(windagent_protocol::v3::ChangeSource::Agent),
                session_id: Some(ctx.session.id().clone()),
                turn_id: Some(ctx.turn_id.clone()),
                tool_call_id: Some(ctx.tool_call_id.clone()),
            });
            let edit = Edit::StrReplace {
                old: params.old_string,
                new: params.new_string,
                replace_all: params.replace_all.unwrap_or(false),
            };
            let changeset = match draft
                .update(&params.path, &base, edit)
                .and_then(|draft| draft.build())
            {
                Ok(changeset) => changeset,
                Err(error) => return ToolOutcome::error(commit_error(error)),
            };
            let summary = changeset_summary(&changeset);
            let for_record = changeset.clone();
            match ctx.workspace.commit(changeset).await {
                Ok(_) => {
                    ctx.session
                        .forget_versions(summary.paths.iter().map(String::as_str));
                    ctx.record_changeset(&for_record).await;
                    refresh_versions(ctx, &summary.paths);
                    ToolOutcome::ok(format!("Đã sửa tệp:\n{}", summary.text))
                }
                Err(error) => ToolOutcome::error(commit_error(error)),
            }
        })
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WriteFileParams {
    /// Workspace-relative or absolute path.
    pub path: String,
    /// Full file content.
    pub content: String,
}

pub struct WriteFile;

impl Tool for WriteFile {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "write_file".to_string(),
            description: "Create a new file. Overwriting an existing file requires reading it first in this session.".to_string(),
            parameters: params_schema::<WriteFileParams>(),
            kind: ToolKind::Edit,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(&self, args: &Value, ctx: &ToolContext) -> Result<Vec<Action>, String> {
        let params: WriteFileParams =
            serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
        Ok(vec![file_action(
            &ctx.workspace,
            &params.path,
            FileActionKind::Write,
        )?])
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: WriteFileParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => return ToolOutcome::error(format!("Tham số không hợp lệ: {error}")),
            };
            let resolved = match ctx.resolve(&params.path) {
                Ok(resolved) => resolved,
                Err(error) => return ToolOutcome::error(error.to_string()),
            };
            let draft = ChangeSetDraft::new(ctx.workspace.clone()).meta(ChangeSetMeta {
                source: ctx
                    .session
                    .change_source()
                    .unwrap_or(windagent_protocol::v3::ChangeSource::Agent),
                session_id: Some(ctx.session.id().clone()),
                turn_id: Some(ctx.turn_id.clone()),
                tool_call_id: Some(ctx.tool_call_id.clone()),
            });
            let changeset = if resolved.absolute.exists() {
                let Some(base) = ctx.version(&resolved.display) else {
                    return ToolOutcome::error(
                        "Tệp đã tồn tại; hãy read_file trước khi ghi đè.".to_string(),
                    );
                };
                draft.update(&params.path, &base, Edit::Text(params.content))
            } else {
                draft.create(&params.path, params.content)
            };
            let changeset = match changeset.and_then(|draft| draft.build()) {
                Ok(changeset) => changeset,
                Err(error) => return ToolOutcome::error(commit_error(error)),
            };
            let summary = changeset_summary(&changeset);
            let for_record = changeset.clone();
            match ctx.workspace.commit(changeset).await {
                Ok(_) => {
                    ctx.session
                        .forget_versions(summary.paths.iter().map(String::as_str));
                    ctx.record_changeset(&for_record).await;
                    refresh_versions(ctx, &summary.paths);
                    ToolOutcome::ok(format!("Đã ghi tệp:\n{}", summary.text))
                }
                Err(error) => ToolOutcome::error(commit_error(error)),
            }
        })
    }
}

struct Summary {
    paths: Vec<String>,
    text: String,
    notice: Option<String>,
}

fn changeset_summary(changeset: &ChangeSet) -> Summary {
    let mut paths = Vec::new();
    let mut text = String::new();
    let mut notice = None;
    for op in &changeset.ops {
        let path = path_string(&op.path);
        paths.push(path.clone());
        if let Some(to) = &op.to {
            paths.push(path_string(to));
        }
        text.push_str(&format!(
            "- {} ({}): +{} -{}\n",
            path,
            op.kind.as_str(),
            op.added,
            op.removed
        ));
        if op.kind == windagent_workspace::OpKind::Delete {
            notice = Some("Tệp đã bị xoá theo yêu cầu.".to_string());
        }
    }
    Summary {
        paths,
        text,
        notice,
    }
}

fn refresh_versions(ctx: &ToolContext, paths: &[String]) {
    for path in paths {
        let Ok(resolved) = ctx.resolve(path) else {
            continue;
        };
        if let Ok(ReadResult::Text(read)) = read::read_text(ctx.workspace.as_ref(), &resolved) {
            ctx.remember_version(&resolved.display, &read.version);
        }
    }
}

fn patch_error(error: WorkspaceError) -> String {
    match error {
        WorkspaceError::Conflict { path, .. } => format!(
            "Xung đột: tệp {} đã thay đổi kể từ lần đọc. Hãy read_file lại rồi thử lại.",
            path.display()
        ),
        other => other.to_string(),
    }
}

fn commit_error(error: WorkspaceError) -> String {
    match error {
        WorkspaceError::Conflict { path, .. } => format!(
            "Xung đột: tệp {} đã thay đổi kể từ lần đọc. Hãy read_file lại rồi thử lại.",
            path.display()
        ),
        other => other.to_string(),
    }
}
