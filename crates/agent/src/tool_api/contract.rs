//! Tool contract types shared by the agent loop and concrete tools.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use windagent_gateway_api::SearchCitation;
use windagent_policy_api::PermissionCategory;
use windagent_policy_api::{Action, CanonicalPath};
use windagent_session_api::{SessionMode, ToolKind};
use windagent_types::{ContentRef, ToolCallId, TurnId, VersionToken};
use windagent_workspace_api::ResolvedPath;
use windagent_workspace_api::Workspace;
use windagent_workspace_api::WorkspaceError;

use super::helpers::{vm_relative_id, vm_relative_path, vm_scratch_edit_error, vm_scratch_path};
use super::session::ToolSession;

/// Hồ sơ công cụ của một phiên (M4 CT-1): suy từ `SessionMode`, riêng phiên
/// con reviewer dùng `Review`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolProfile {
    #[default]
    Interactive,
    Autonomous,
    Review,
    /// PH21: host-forced read-only profile for Look around sessions.
    ReadOnly,
    /// PH21: host-forced zero-tool profile for memory upkeep sessions.
    None,
}

/// Tools exposed to a host-forced `ToolProfile::ReadOnly` session.
pub const READ_ONLY_TOOL_NAMES: &[&str] = &[
    "read_file",
    "read_many",
    "list_dir",
    "glob",
    "grep",
    "search_symbol",
];

/// Biến môi trường ghi đè hồ sơ công cụ (chỉ dùng cho test/ablation, M4 CT-1);
/// giá trị hợp lệ: `interactive`, `autonomous`, `review`. Khi không đặt, hồ sơ
/// suy từ `SessionMode` qua [`ToolProfile::from_mode`].
pub const TOOL_PROFILE_ENV: &str = "WINDAGENT_TOOL_PROFILE";

/// Danh sách chính xác các công cụ của hồ sơ `Autonomous` (M4, bảng quyết định
/// overlap). Một số tên chưa tồn tại (tool của các phase sau); allowlist theo
/// tên nên công cụ chưa có được hiểu là vắng mặt trong registry.
pub const AUTONOMOUS_TOOL_NAMES: &[&str] = &[
    "read_file",
    "read_many",
    "list_dir",
    "glob",
    "grep",
    "search_symbol",
    "edit",
    "apply_patch",
    "write_file",
    "run_command",
    "run_tests",
    "run_probe",
    "read_artifact",
    "repo_map",
    "scratchpad_write",
    "spec_write",
    "todo_write",
    "activate_skill",
    "spawn_agent",
    "submit",
    "request_review",
    "candidate_select",
];

/// Danh sách lõi của hồ sơ `Review` (chỉ đọc). `lsp` được phép thêm khi một
/// dịch vụ LSP gắn kèm phiên (tối đa 7 công cụ); [`ToolProfile::allows`] tính
/// cả `lsp`, còn bước capability (đã gắn LSP hay chưa) quyết định ở nơi dựng
/// registry.
pub const REVIEW_TOOL_NAMES: &[&str] = &[
    "read_file",
    "read_many",
    "list_dir",
    "glob",
    "grep",
    "search_symbol",
];

impl ToolProfile {
    /// Phân tích giá trị của [`TOOL_PROFILE_ENV`]; `None` khi không hợp lệ.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "interactive" => Some(Self::Interactive),
            "autonomous" => Some(Self::Autonomous),
            "review" => Some(Self::Review),
            "read_only" => Some(Self::ReadOnly),
            "none" => Some(Self::None),
            _ => None,
        }
    }

    /// Ghi đè từ môi trường ([`TOOL_PROFILE_ENV`]); `None` khi không đặt hoặc
    /// không hợp lệ. Override tường minh thắng suy từ mode (M4 CT-1).
    #[must_use]
    pub fn from_env() -> Option<Self> {
        std::env::var(TOOL_PROFILE_ENV)
            .ok()
            .as_deref()
            .and_then(Self::parse)
    }

    /// Suy hồ sơ từ mode của phiên (M4 CT-1): reviewer con (Plan mode + có cha)
    /// dùng `Review`, `Autonomous` dùng `Autonomous`, còn lại là `Interactive`
    /// (toàn bộ registry, lọc bởi mode gate như cũ).
    #[must_use]
    pub fn from_mode(mode: SessionMode, is_reviewer: bool) -> Self {
        if is_reviewer {
            Self::Review
        } else if mode == SessionMode::Autonomous {
            Self::Autonomous
        } else {
            Self::Interactive
        }
    }

    /// Hồ sơ có đưa công cụ `name` ra cho model hay không. `Interactive` cho
    /// phép mọi công cụ đã đăng ký trừ công cụ chỉ dành cho chế độ tự động
    /// ([`AUTONOMOUS_ONLY_TOOL_NAMES`]); hai hồ sơ còn lại là allowlist theo tên.
    #[must_use]
    pub fn allows(&self, name: &str) -> bool {
        match self {
            Self::Interactive => !AUTONOMOUS_ONLY_TOOL_NAMES.contains(&name),
            Self::Autonomous => {
                AUTONOMOUS_TOOL_NAMES.contains(&name) || OPT_IN_TOOL_NAMES.contains(&name)
            }
            Self::Review => {
                REVIEW_TOOL_NAMES.contains(&name) || matches!(name, "lsp" | "code_graph")
            }
            Self::ReadOnly => READ_ONLY_TOOL_NAMES.contains(&name),
            Self::None => false,
        }
    }
}

/// Công cụ không nằm trong registry mặc định: host đăng ký theo loại việc,
/// khi đã đăng ký thì hồ sơ `Autonomous` cũng cho dùng.
pub const OPT_IN_TOOL_NAMES: &[&str] = &["text_check", "code_graph"];

/// Công cụ chỉ có nghĩa trong phiên Autonomous (kết thúc bằng `submit`,
/// ghi chú ghim, chọn ứng viên, bản đồ repo): phiên tương tác không quảng bá chúng.
pub const AUTONOMOUS_ONLY_TOOL_NAMES: &[&str] = &[
    "submit",
    "scratchpad_write",
    "spec_write",
    "candidate_select",
    "repo_map",
];

/// Tóm tắt cấu trúc của một kết quả tool (M4 CT-6): đích nhắm, exit code và
/// dung lượng bị lược, kèm ref nội dung đầy đủ khi đã spill ra CAS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ToolSummary {
    pub target: String,
    pub exit_code: Option<i64>,
    pub total_bytes: u64,
    pub omitted_bytes: u64,
    pub artifact: Option<ContentRef>,
}

/// Static default policy of a tool before per-argument facts are considered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultPolicy {
    Auto,
    Ask(PermissionCategory),
}

#[derive(Debug, Clone)]
pub struct ToolManifest {
    pub name: String,
    /// English, written for the model.
    pub description: String,
    /// JSON Schema of the args struct (deny_unknown_fields).
    pub parameters: Value,
    pub kind: ToolKind,
    pub default_policy: DefaultPolicy,
}

/// Result of executing one tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutcome {
    pub text: String,
    pub is_error: bool,
    pub cancelled: bool,
    pub content_ref: Option<ContentRef>,
    /// Untrusted block source (`web`, `agent:codex`, ...); defaults to the tool
    /// name when absent.
    pub untrusted_source: Option<String>,
    /// URL attribute for `<untrusted source="web" url="...">`.
    pub untrusted_url: Option<String>,
    /// Structured citations returned by search tools.
    pub citations: Option<Vec<SearchCitation>>,
    /// Per-outcome inline byte cap override (defaults to `INLINE_TOOL_LIMIT`).
    pub inline_limit: Option<usize>,
    /// Skip `<untrusted>` wrapping for host-owned confirmations such as
    /// `write_plan` (DES-G5-014).
    pub skip_untrusted: bool,
    /// Tóm tắt cấu trúc (M4 CT-6); `None` cho tới khi tool/tầng ghi kết quả
    /// điền (P3.2), không suy đoán ở đây.
    pub summary: Option<ToolSummary>,
}

impl ToolOutcome {
    #[must_use]
    pub fn ok(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: false,
            cancelled: false,
            content_ref: None,
            untrusted_source: None,
            untrusted_url: None,
            citations: None,
            inline_limit: None,
            skip_untrusted: false,
            summary: None,
        }
    }

    #[must_use]
    pub fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: true,
            cancelled: false,
            content_ref: None,
            untrusted_source: None,
            untrusted_url: None,
            citations: None,
            inline_limit: None,
            skip_untrusted: false,
            summary: None,
        }
    }

    #[must_use]
    pub fn cancelled() -> Self {
        Self {
            text: "Đã hủy.".to_string(),
            is_error: false,
            cancelled: true,
            content_ref: None,
            untrusted_source: None,
            untrusted_url: None,
            citations: None,
            inline_limit: None,
            skip_untrusted: false,
            summary: None,
        }
    }

    #[must_use]
    pub fn with_content_ref(mut self, content_ref: Option<ContentRef>) -> Self {
        self.content_ref = content_ref;
        self
    }

    #[must_use]
    pub fn with_untrusted(mut self, source: impl Into<String>) -> Self {
        self.untrusted_source = Some(source.into());
        self
    }

    #[must_use]
    pub fn with_untrusted_url(mut self, url: impl Into<String>) -> Self {
        self.untrusted_url = Some(url.into());
        self
    }

    #[must_use]
    pub fn with_citations(mut self, citations: Vec<SearchCitation>) -> Self {
        self.citations = Some(citations);
        self
    }

    #[must_use]
    pub fn with_inline_limit(mut self, limit: usize) -> Self {
        self.inline_limit = Some(limit);
        self
    }

    #[must_use]
    pub fn without_untrusted(mut self) -> Self {
        self.skip_untrusted = true;
        self
    }
}

/// Everything a tool may touch. Cancellation is the turn's child token.
pub struct ToolContext {
    pub session: Arc<dyn ToolSession>,
    pub workspace: Arc<dyn Workspace>,
    pub turn_id: TurnId,
    pub tool_call_id: ToolCallId,
    pub cancel: CancellationToken,
    /// Canonical path the user approved for this call, if any.
    pub outside_approved: Option<String>,
    pub secret_approved: bool,
    /// The user approved a private/loopback address for this exact fetch.
    pub network_approved: bool,
    /// A one-time policy decision for this Bash command, never a session grant.
    pub bash_job_only_approved: bool,
    /// Backend máy ảo của phiên (G6); `Some` thì `run_command` chạy trong
    /// microVM với toàn quyền trong guest, bỏ qua phân loại lệnh phía host.
    pub vm: Option<std::sync::Arc<dyn crate::vm_exec::VmExec>>,
}

impl ToolContext {
    /// Normalize before both policy evaluation and execution, including patch headers.
    pub(crate) fn workspace_args<'a>(
        &self,
        tool: &str,
        args: &'a Value,
    ) -> Result<std::borrow::Cow<'a, Value>, String> {
        use std::borrow::Cow;
        let mut args = Cow::Borrowed(args);
        if self.vm.is_none() {
            return Ok(args);
        }
        match tool {
            "read_file" | "write_file" => {
                if let Some(path) = args.get("path").and_then(Value::as_str) {
                    // Tệp scratch trong guest giữ nguyên đường dẫn tuyệt đối;
                    // phần còn lại vẫn ánh xạ /tmp/work -> workspace như cũ.
                    if vm_scratch_path(path).is_none() {
                        args.to_mut()["path"] = Value::from(vm_relative_path(path)?);
                    }
                }
            }
            "edit" => {
                if let Some(path) = args.get("path").and_then(Value::as_str) {
                    if vm_scratch_path(path).is_some() {
                        return Err(vm_scratch_edit_error(path));
                    }
                    args.to_mut()["path"] = Value::from(vm_relative_path(path)?);
                }
            }
            "list_dir" | "grep" | "glob" | "lsp" | "lsp_rename" => {
                if let Some(path) = args.get("path").and_then(Value::as_str) {
                    args.to_mut()["path"] = Value::from(vm_relative_path(path)?);
                }
            }
            "code_graph" => {
                for key in ["id", "goal"] {
                    if let Some(id) = args.get(key).and_then(Value::as_str) {
                        let mapped = vm_relative_id(id)?;
                        args.to_mut()[key] = Value::from(mapped);
                    }
                }
            }
            "read_many" => {
                if let Some(Value::Array(paths)) = args.to_mut().get_mut("paths") {
                    for path in paths {
                        if let Value::String(input) = path {
                            *input = vm_relative_path(input)?.to_owned();
                        }
                    }
                }
            }
            "apply_patch" => {
                if let Some(Value::String(patch)) = args.to_mut().get_mut("patch") {
                    let mut mapped = String::with_capacity(patch.len());
                    for line in patch.split_inclusive('\n') {
                        if let Some(header) = [
                            "*** Add File: ",
                            "*** Update File: ",
                            "*** Delete File: ",
                            "*** Move to: ",
                        ]
                        .into_iter()
                        .find(|header| line.starts_with(header))
                        {
                            let target = &line[header.len()..];
                            if vm_scratch_path(target).is_some() {
                                return Err(vm_scratch_edit_error(target));
                            }
                            mapped.push_str(header);
                            mapped.push_str(vm_relative_path(target)?);
                            mapped.push('\n');
                        } else {
                            mapped.push_str(line);
                        }
                    }
                    *patch = mapped;
                }
            }
            _ => {}
        }
        Ok(args)
    }

    /// Resolves a tool path through the workspace engine, using the one-time
    /// outside approval only for the exact path the policy approved.
    pub fn resolve(&self, input: &str) -> Result<ResolvedPath, WorkspaceError> {
        let approval = match &self.outside_approved {
            Some(approved) => Some(
                self.workspace
                    .approve_outside(std::path::Path::new(approved))?,
            ),
            None => None,
        };
        let resolved = self
            .workspace
            .resolve(input, approval.as_ref())
            .map_err(WorkspaceError::from)?;
        if resolved.secret && !self.secret_approved {
            return Err(WorkspaceError::InvalidParams(format!(
                "tệp bí mật cần được phê duyệt: {}",
                resolved.display
            )));
        }
        Ok(resolved)
    }

    pub fn remember_version(&self, display: &str, version: &VersionToken) {
        self.session.remember_version(display, version);
    }

    #[must_use]
    pub fn version(&self, display: &str) -> Option<VersionToken> {
        self.session.version(display)
    }

    pub fn emit(&self, update: windagent_session_api::SessionUpdate) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let _ = self
                .session
                .emit_internal(update, Some(&self.turn_id))
                .await;
        })
    }

    /// Records the committed ChangeSet in the session log and emits
    /// `changeset_applied` plus a workspace update.
    pub fn record_changeset<'a>(
        &'a self,
        changeset: &'a windagent_workspace_api::ChangeSet,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let _ = self.session.record_changeset(changeset).await;
        })
    }

    #[must_use]
    pub fn secret_dirs(&self) -> Vec<CanonicalPath> {
        windagent_workspace_api::SECRET_DIRS
            .iter()
            .map(|name| CanonicalPath::new(&self.workspace.root().join(name).to_string_lossy()))
            .collect()
    }
}

/// One tool implementation.
pub trait Tool: Send + Sync {
    fn manifest(&self) -> &ToolManifest;

    /// Manifest quảng bá cho model ở `profile` (cùng `name`); mặc định là
    /// [`Self::manifest`]. `todo_write` dùng nó để Autonomous thấy schema
    /// checklist ngắn còn Interactive giữ nguyên schema cũ.
    fn manifest_for(&self, _profile: ToolProfile) -> &ToolManifest {
        self.manifest()
    }

    /// Mô tả quảng bá cho model. `vm` là phiên chạy lệnh trong máy ảo; phiên
    /// host không được thấy đoạn nói về VM (model sẽ đi tìm `/tmp/work`).
    /// Chỉ phụ thuộc loại phiên nên ổn định suốt phiên (không phá cache).
    fn description_in(&self, profile: ToolProfile, _vm: bool) -> String {
        self.manifest_for(profile).description.clone()
    }

    /// Lệnh nội bộ mà tool này nhận thay cho một tool riêng; skill
    /// `requires-tools` coi nó như có tool đó.
    fn provides(&self, _name: &str) -> bool {
        false
    }

    /// Policy actions for this call. The default is `Other` (auto-allow).
    fn actions(&self, _args: &Value, _ctx: &ToolContext) -> Result<Vec<Action>, String> {
        Ok(vec![Action::Other])
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome>;
}
