//! Edit tools: apply_patch, edit, write_file.

use std::collections::HashMap;

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use windagent_policy_api::Action;
use windagent_session_api::{SessionMode, ToolKind};
use windagent_types::VersionToken;
use windagent_workspace::changeset::{ChangeSetDraft, ChangeSetMeta, Edit};
use windagent_workspace::paths::path_string;
use windagent_workspace::read::ReadResult;
use windagent_workspace::{ChangeSet, WorkspaceError, read};

use crate::tool_api::{
    DefaultPolicy, FileActionKind, Tool, ToolContext, ToolManifest, ToolOutcome, file_action,
    is_guest_absolute_path, no_vm_absolute_path_error, params_schema, patch_targets,
    run_vm_scratch_command, vm_invalid_absolute_path_error, vm_scratch_edit_error, vm_scratch_path,
    vm_scratch_write_command,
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
            description: "Apply one Codex patch envelope (`*** Begin Patch` ... `*** End Patch`) with Add/Update/Delete File and Move to sections. Use it for multi-hunk or multi-file edits; use `edit` for one exact replacement. Read every file before updating it. A hunk that does not match the current file is rejected with the nearest matching lines; fix the hunk, do not force it. The result lists each file with `+added -removed` and the changed hunks, plus any new LSP errors. Never edit source through shell commands.".to_string(),
            parameters: params_schema::<ApplyPatchParams>(),
            kind: ToolKind::Edit,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(&self, args: &Value, ctx: &ToolContext) -> Result<Vec<Action>, String> {
        let params: ApplyPatchParams =
            serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
        for (target, _) in patch_targets(&params.patch) {
            check_edit_target(ctx, &target)?;
        }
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
            let added_lines: Vec<&str> = params
                .patch
                .lines()
                .filter_map(|line| line.strip_prefix('+'))
                .collect();
            if contains_omission_placeholder(&added_lines.join("\n")) {
                return ToolOutcome::error(omission_error("patch added lines"));
            }
            for (target, _) in patch_targets(&params.patch) {
                if let Err(error) = check_edit_target(ctx, &target) {
                    return ToolOutcome::error(error);
                }
            }
            let known: HashMap<String, VersionToken> = ctx.session.version_map();
            let draft = ChangeSetDraft::new(ctx.workspace.clone()).meta(ChangeSetMeta {
                source: ctx
                    .session
                    .change_source()
                    .unwrap_or(windagent_workspace_api::ChangeSource::Agent),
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
            let mut text = format!(
                "Đã áp dụng thay đổi ({} tệp):\n{}",
                summary.paths.len(),
                summary.text
            );
            if let Some(notice) = summary.notice {
                text.push('\n');
                text.push_str(&notice);
            }
            match commit_edit(ctx, changeset, &summary.paths, &mut text).await {
                Ok(()) => ToolOutcome::ok(text),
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
            description: "Replace an exact string in one file. Read the file first in this session: the edit applies to the version you read and fails if the file changed on disk. `old_string` must match exactly once unless `replace_all` is true. On zero matches the error shows the closest actual lines; on several it lists every matching line. Fix the anchor from that feedback instead of re-sending the same call. Do not use ellipses or placeholders (\"... existing code ...\") in `new_string`; the call is rejected. The result shows a numbered diff of the changed region, a warning above 30% removed lines, and any new LSP errors. Use `apply_patch` for several hunks or files; use `write_file` for a new file. Never edit source through shell `sed`/`python`.".to_string(),
            parameters: params_schema::<EditParams>(),
            kind: ToolKind::Edit,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(&self, args: &Value, ctx: &ToolContext) -> Result<Vec<Action>, String> {
        let params: EditParams = serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
        check_edit_target(ctx, &params.path)?;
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
            if let Err(error) = check_edit_target(ctx, &params.path) {
                return ToolOutcome::error(error);
            }
            if contains_omission_placeholder(&params.new_string) {
                return ToolOutcome::error(omission_error("new_string"));
            }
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
                    .unwrap_or(windagent_workspace_api::ChangeSource::Agent),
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
            let mut text = format!("Đã sửa tệp:\n{}", summary.text);
            match commit_edit(ctx, changeset, &summary.paths, &mut text).await {
                Ok(()) => ToolOutcome::ok(text),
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
    fn description_in(&self, profile: crate::tool_api::ToolProfile, vm: bool) -> String {
        let full = &self.manifest_for(profile).description;
        if vm {
            return full.clone();
        }
        crate::tool_api::host_description(
            full,
            &[(
                " In a VM session, absolute paths under /tmp (outside /tmp/work) or /var/tmp are scratch files inside the VM, never part of the change; use them for probes and reproduction scripts.",
                "",
            )],
        )
    }

    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "write_file".to_string(),
            description: "Create a new file or replace an existing file's content. Overwriting an existing file requires reading it first in this session. Parent directories are created. For a small change to a large file use `edit` or `apply_patch` instead of rewriting it. In a VM session, absolute paths under /tmp (outside /tmp/work) or /var/tmp are scratch files inside the VM, never part of the change; use them for probes and reproduction scripts.".to_string(),
            parameters: params_schema::<WriteFileParams>(),
            kind: ToolKind::Edit,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(&self, args: &Value, ctx: &ToolContext) -> Result<Vec<Action>, String> {
        let params: WriteFileParams =
            serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
        if vm_scratch_path(&params.path).is_some() {
            // Trong VM hoặc guest-runtime, guest là ranh giới cô lập: giống
            // run_command (Action::Other), không hỏi quyền từng tệp.
            return if ctx.vm.is_some() || ctx.session.is_guest_mode() {
                Ok(vec![Action::Other])
            } else {
                Err(no_vm_absolute_path_error(&params.path))
            };
        }
        if ctx.vm.is_none() && !ctx.session.is_guest_mode() && is_guest_absolute_path(&params.path)
        {
            return Err(no_vm_absolute_path_error(&params.path));
        }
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
            if contains_omission_placeholder(&params.content) {
                return ToolOutcome::error(omission_error("content"));
            }
            if let Some(scratch) = vm_scratch_path(&params.path) {
                if ctx.session.is_guest_mode() && ctx.vm.is_none() {
                    return write_local_guest_scratch(&scratch, &params.content);
                }
                if ctx.vm.is_none() {
                    return ToolOutcome::error(no_vm_absolute_path_error(&params.path));
                }
                return write_vm_scratch(ctx, &scratch, &params.content).await;
            }
            if ctx.vm.is_none()
                && !ctx.session.is_guest_mode()
                && is_guest_absolute_path(&params.path)
            {
                return ToolOutcome::error(no_vm_absolute_path_error(&params.path));
            }
            if ctx.vm.is_some() && params.path.trim().starts_with('/') {
                return ToolOutcome::error(vm_invalid_absolute_path_error(params.path.trim()));
            }
            let resolved = match ctx.resolve(&params.path) {
                Ok(resolved) => resolved,
                Err(error) => return ToolOutcome::error(error.to_string()),
            };
            let draft = ChangeSetDraft::new(ctx.workspace.clone()).meta(ChangeSetMeta {
                source: ctx
                    .session
                    .change_source()
                    .unwrap_or(windagent_workspace_api::ChangeSource::Agent),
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
            let mut text = format!("Đã ghi tệp:\n{}", summary.text);
            match commit_edit(ctx, changeset, &summary.paths, &mut text).await {
                Ok(()) => ToolOutcome::ok(text),
                Err(error) => ToolOutcome::error(commit_error(error)),
            }
        })
    }
}

/// Chặn `edit`/`apply_patch` trên tệp scratch (và đường guest khi không có VM);
/// trong VM, tệp scratch chỉ ghi lại toàn bộ bằng `write_file`.
fn check_edit_target(ctx: &ToolContext, path: &str) -> Result<(), String> {
    if vm_scratch_path(path).is_some() {
        return if ctx.vm.is_some() || ctx.session.is_guest_mode() {
            Err(vm_scratch_edit_error(path))
        } else {
            Err(no_vm_absolute_path_error(path))
        };
    }
    if ctx.vm.is_none() && !ctx.session.is_guest_mode() && is_guest_absolute_path(path) {
        return Err(no_vm_absolute_path_error(path));
    }
    if ctx.vm.is_some() && path.trim().starts_with('/') && !path.trim().starts_with("/tmp/work") {
        return Err(vm_invalid_absolute_path_error(path.trim()));
    }
    Ok(())
}

/// Ghi tệp scratch trực tiếp trên đĩa Linux khi chạy trong guest-runtime.
fn write_local_guest_scratch(path: &str, content: &str) -> ToolOutcome {
    let target = std::path::Path::new(path);
    if let Some(parent) = target.parent()
        && let Err(error) = std::fs::create_dir_all(parent)
    {
        return ToolOutcome::error(format!(
            "Không tạo được thư mục cho tệp scratch {path}: {error}"
        ));
    }
    match std::fs::write(target, content) {
        Ok(()) => ToolOutcome::ok(format!(
            "Đã ghi tệp scratch trong máy ảo: {path} ({} byte).",
            content.len()
        )),
        Err(error) => ToolOutcome::error(format!("Không ghi được tệp scratch {path}: {error}")),
    }
}

/// Ghi tệp scratch trong guest qua backend VM; không chạm workspace/changeset.
async fn write_vm_scratch(ctx: &ToolContext, path: &str, content: &str) -> ToolOutcome {
    let outcome = match run_vm_scratch_command(ctx, vm_scratch_write_command(path, content)).await {
        Ok(outcome) => outcome,
        Err(outcome) => return outcome,
    };
    if outcome.exit_code != Some(0) {
        let stderr = String::from_utf8_lossy(&outcome.stderr).trim().to_string();
        return ToolOutcome::error(if stderr.is_empty() {
            format!(
                "Không ghi được tệp scratch {path} trong máy ảo (exit {:?}).",
                outcome.exit_code
            )
        } else {
            format!("Không ghi được tệp scratch {path} trong máy ảo: {stderr}")
        });
    }
    ToolOutcome::ok(format!(
        "Đã ghi tệp:\n- {path} (scratch VM, không thuộc thay đổi): {} byte\n",
        content.len()
    ))
}

struct Summary {
    paths: Vec<String>,
    text: String,
    notice: Option<String>,
}

/// Chính sách lỗi LSP mới khi sửa tệp (`WINDAGENT_EDIT_NEW_ERRORS`):
/// `block` từ chối commit, `warn` commit rồi báo lỗi, `off` bỏ qua kiểm tra.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditNewErrors {
    Block,
    Warn,
    Off,
}

const EDIT_NEW_ERRORS_ENV: &str = "WINDAGENT_EDIT_NEW_ERRORS";

fn parse_edit_new_errors(value: &str) -> Option<EditNewErrors> {
    match value.trim().to_ascii_lowercase().as_str() {
        "block" => Some(EditNewErrors::Block),
        "warn" => Some(EditNewErrors::Warn),
        "off" => Some(EditNewErrors::Off),
        _ => None,
    }
}

fn edit_new_errors_policy(ctx: &ToolContext) -> EditNewErrors {
    // Ghi chú cho lead: `session/mod.rs` do P1.2 sửa song song nên P2.4 không
    // đặt field/policy ở đó; đọc env + mode của phiên ngay tại đường sửa này.
    // Hành vi mặc định: `block` ở Autonomous, `warn` ở mode tương tác.
    if let Ok(value) = std::env::var(EDIT_NEW_ERRORS_ENV)
        && let Some(policy) = parse_edit_new_errors(&value)
    {
        return policy;
    }
    if ctx.session.mode().unwrap_or_default() == SessionMode::Autonomous {
        EditNewErrors::Block
    } else {
        EditNewErrors::Warn
    }
}

pub(super) async fn commit_edit(
    ctx: &ToolContext,
    changeset: ChangeSet,
    paths: &[String],
    text: &mut String,
) -> Result<(), WorkspaceError> {
    let diagnostics = super::lsp_diagnostics::prepare(ctx, &changeset).await;
    if ctx.cancel.is_cancelled() {
        return Err(WorkspaceError::InvalidParams("Edit cancelled".into()));
    }
    let policy = edit_new_errors_policy(ctx);
    let proposed_errors = if policy == EditNewErrors::Off {
        Vec::new()
    } else {
        match &diagnostics {
            Some(pending) => super::lsp_diagnostics::check_proposed(ctx, pending, &changeset).await,
            None => Vec::new(),
        }
    };
    if policy == EditNewErrors::Block && !proposed_errors.is_empty() {
        // Chưa commit: tệp trên đĩa giữ nguyên từng byte.
        return Err(WorkspaceError::InvalidParams(format!(
            "Edit not applied: it would introduce {} new LSP error(s):\n{}\nFix the root cause or re-read the file and make a smaller edit.",
            proposed_errors.len(),
            proposed_errors.join("\n")
        )));
    }
    let for_record = changeset.clone();
    ctx.workspace.commit(changeset).await?;
    ctx.session.forget_versions(paths);
    let (new_errors, ()) = tokio::join!(
        super::lsp_diagnostics::after_commit(ctx, diagnostics, Some(proposed_errors)),
        ctx.record_changeset(&for_record),
    );
    refresh_versions(ctx, paths);
    if !new_errors.is_empty() {
        text.push_str("\n\nNew LSP errors:\n");
        text.push_str(&new_errors.join("\n"));
    }
    Ok(())
}

fn omission_error(field: &str) -> String {
    format!(
        "{field} contains an omission placeholder (\"... existing code ...\"). Provide the exact literal replacement text."
    )
}

/// True khi một dòng là placeholder lược bớt thay vì mã thật, ví dụ
/// `// ... existing code ...` hay `(rest of methods ...)`. Spread hợp lệ như
/// `{...existing}` không bị chặn: cụm lược bớt cần dấu cách sau `...` hoặc
/// nằm trong dòng chú thích.
fn contains_omission_placeholder(text: &str) -> bool {
    const PHRASES: &[&str] = &[
        "... existing",
        "existing code ...",
        "... unchanged",
        "unchanged ...",
        "... omitted",
        "omitted for brevity",
        "... (rest",
        "(rest of",
        "rest of the file",
        "rest of the code",
        "... previous implementation",
        "same as before",
    ];
    const KEYWORDS: &[&str] = &[
        "existing",
        "rest of",
        "unchanged",
        "omitted",
        "remaining code",
        "same as before",
    ];
    text.lines().any(|raw| {
        let lower = raw.trim().to_ascii_lowercase();
        let is_comment = ["//", "#", "/*", "*", "<!--"]
            .iter()
            .any(|marker| lower.starts_with(marker));
        let mut body = lower.as_str();
        for marker in ["//", "/*", "<!--", "#", "*"] {
            if let Some(rest) = body.strip_prefix(marker) {
                body = rest.trim_start();
                break;
            }
        }
        let body = body.trim_end_matches("*/").trim_end_matches("-->").trim();
        let has_ellipsis = body.contains("...") || body.contains('…');
        let has_keyword = KEYWORDS.iter().any(|keyword| body.contains(keyword));
        if is_comment {
            // `// ...`, `# … rest of the file …`, `/* existing code unchanged */`.
            return body == "..."
                || body == "…"
                || (has_ellipsis && has_keyword)
                || PHRASES.iter().any(|phrase| body.contains(phrase));
        }
        // Mã thật: một dòng `...` trần là Ellipsis hợp lệ (Python stub,
        // Protocol). Chỉ chặn dòng không phải comment khi nó là placeholder
        // bọc dấu ba chấm có từ khóa, ví dụ `(rest of methods ...)` hoặc
        // `... existing code ...`.
        has_ellipsis
            && has_keyword
            && (body.starts_with("...")
                || body.starts_with('…')
                || body.starts_with('(')
                || body.starts_with('['))
    })
}

const MAX_DIFF_LINES: usize = 60;
const MAX_DIFF_HUNKS_PER_OP: usize = 3;
const MAX_DIFF_LINE_CHARS: usize = 240;

fn changeset_summary(changeset: &ChangeSet) -> Summary {
    let mut paths = Vec::new();
    let mut text = String::new();
    let mut notice = None;
    let mut diff_budget = MAX_DIFF_LINES;
    let mut any_diff = false;
    let mut truncated = false;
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
        let (diff, op_truncated) = render_op_diff(op, &path, &mut diff_budget);
        if !diff.is_empty() {
            any_diff = true;
        }
        truncated |= op_truncated;
        text.push_str(&diff);
        if let Some(warning) = removal_warning(op, &path) {
            text.push_str(&warning);
            text.push('\n');
        }
    }
    if any_diff {
        if truncated {
            text.push_str("[diff truncated: showing only the first hunks up to the 60-line cap; run `git diff` to see the full change]\n");
        }
        text.push_str(
            "\nReview the diff above. If it is not the change you intended, edit again now; do not re-read the whole file.\n",
        );
    }
    Summary {
        paths,
        text,
        notice,
    }
}

fn removal_warning(op: &windagent_workspace::ChangeSetOp, path: &str) -> Option<String> {
    if op.kind == windagent_workspace::OpKind::Delete || op.removed == 0 {
        return None;
    }
    let post_lines = op.new_bytes.as_ref().map_or(0, |bytes| {
        String::from_utf8_lossy(bytes).lines().count() as u64
    });
    // Số dòng trước sửa = dòng sau sửa - dòng thêm + dòng xoá (theo hunks).
    let old_total = post_lines
        .saturating_sub(op.added)
        .saturating_add(op.removed);
    if old_total == 0 {
        return None;
    }
    let percent = op.removed * 100 / old_total;
    if percent > 30 {
        Some(format!(
            "Warning: this edit removed {percent}% of {path}; if that was not intended, revert and make a smaller edit."
        ))
    } else {
        None
    }
}

/// Render numbered diff cho một op: tối đa 3 hunks/op và tổng
/// [`MAX_DIFF_LINES`] dòng toàn ChangeSet (`budget` dùng chung, trừ dần).
/// Trả `(text, truncated)` — `truncated` khi còn hunk/dòng chưa hiển thị.
fn render_op_diff(
    op: &windagent_workspace::ChangeSetOp,
    path: &str,
    budget: &mut usize,
) -> (String, bool) {
    let mut out = String::new();
    let mut truncated = false;
    for (hunk_index, hunk) in op.hunks.iter().enumerate() {
        if hunk_index >= MAX_DIFF_HUNKS_PER_OP || *budget == 0 {
            truncated = true;
            break;
        }
        if !push_diff_line(
            &mut out,
            budget,
            None,
            None,
            &format!(
                "@@ -{},{} +{},{} @@ ({path})",
                hunk.old_start, hunk.old_lines, hunk.new_start, hunk.new_lines
            ),
        ) {
            truncated = true;
            break;
        }
        let before_lines: Vec<&str> = hunk.match_before.lines().collect();
        let before_start = hunk.new_start.saturating_sub(before_lines.len() as u64);
        for (offset, line) in before_lines.iter().enumerate() {
            if !push_diff_line(
                &mut out,
                budget,
                Some(before_start + offset as u64),
                Some(' '),
                line,
            ) {
                truncated = true;
                break;
            }
        }
        if truncated {
            break;
        }
        for (offset, line) in hunk.old_text.lines().enumerate() {
            if !push_diff_line(
                &mut out,
                budget,
                Some(hunk.old_start + offset as u64),
                Some('-'),
                line,
            ) {
                truncated = true;
                break;
            }
        }
        if truncated {
            break;
        }
        for (offset, line) in hunk.new_text.lines().enumerate() {
            if !push_diff_line(
                &mut out,
                budget,
                Some(hunk.new_start + offset as u64),
                Some('+'),
                line,
            ) {
                truncated = true;
                break;
            }
        }
        if truncated {
            break;
        }
        let after_start = hunk.new_start + hunk.new_lines;
        for (offset, line) in hunk.match_after.lines().enumerate() {
            if !push_diff_line(
                &mut out,
                budget,
                Some(after_start + offset as u64),
                Some(' '),
                line,
            ) {
                truncated = true;
                break;
            }
        }
        if truncated {
            break;
        }
    }
    (out, truncated)
}

/// Thêm một dòng diff nếu còn ngân sách; `false` khi đã hết 60 dòng.
fn push_diff_line(
    out: &mut String,
    budget: &mut usize,
    number: Option<u64>,
    sign: Option<char>,
    text: &str,
) -> bool {
    if *budget == 0 {
        return false;
    }
    *budget -= 1;
    let text = clip_diff_line(text.trim_end_matches('\r'));
    match (number, sign) {
        (Some(number), Some(sign)) => {
            out.push_str(&format!("{number:>4} {sign} {text}\n"));
        }
        _ => out.push_str(&format!("{text}\n")),
    }
    true
}

fn clip_diff_line(text: &str) -> String {
    if text.chars().count() <= MAX_DIFF_LINE_CHARS {
        text.to_string()
    } else {
        let clipped: String = text.chars().take(MAX_DIFF_LINE_CHARS).collect();
        format!("{clipped}…")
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_api::Tool;

    #[test]
    fn omission_placeholders_are_detected_without_flagging_spread() {
        assert!(contains_omission_placeholder(
            "fn a() {}\n// ... existing code ..."
        ));
        assert!(contains_omission_placeholder("# ... rest of the file ..."));
        assert!(contains_omission_placeholder("(rest of methods ...)"));
        assert!(contains_omission_placeholder("// ...\n"));
        // Python Ellipsis / stub bodies are real code.
        assert!(!contains_omission_placeholder("...\n"));
        assert!(!contains_omission_placeholder(
            "    def f(self) -> int: ...\n"
        ));
        assert!(!contains_omission_placeholder(
            "doc = \"read the rest of the file\"\n"
        ));
        assert!(!contains_omission_placeholder(
            "const x = { ...existing, id: 1 };"
        ));
        assert!(!contains_omission_placeholder(
            "fn a() { let b = foo(...args); }"
        ));
        assert!(!contains_omission_placeholder(
            "let label = \"waiting...\";"
        ));
    }

    #[test]
    fn edit_new_errors_env_parsing() {
        assert_eq!(parse_edit_new_errors("block"), Some(EditNewErrors::Block));
        assert_eq!(parse_edit_new_errors(" WARN "), Some(EditNewErrors::Warn));
        assert_eq!(parse_edit_new_errors("off"), Some(EditNewErrors::Off));
        assert_eq!(parse_edit_new_errors("bogus"), None);
        assert_eq!(parse_edit_new_errors(""), None);
    }

    #[test]
    fn edit_descriptions_forbid_shell_editing_and_name_the_next_step() {
        let edit = EditTool.manifest().description.clone();
        assert!(edit.contains("Never edit source through shell"), "{edit}");
        assert!(
            edit.contains("read_file") || edit.contains("Read the file first"),
            "{edit}"
        );
        let patch = ApplyPatch.manifest().description.clone();
        assert!(patch.contains("Never edit source through shell"), "{patch}");
        assert!(
            patch.contains("use `edit` for one exact replacement"),
            "{patch}"
        );
        let write = WriteFile.manifest().description.clone();
        assert!(write.contains("instead of rewriting it"), "{write}");
    }
}
