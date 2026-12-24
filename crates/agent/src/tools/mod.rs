//! Tool registry and the M1 tool contract (API-G3-010).
//!
//! Every manifest carries the model-facing English description and a JSON
//! Schema generated from a `deny_unknown_fields` params struct. Execution is
//! async; policy is evaluated by the agent loop before a tool runs.

pub mod activate_skill;
pub mod artifact;
pub mod browser;
pub mod candidate_select;
pub mod code_graph;
pub mod desktop;
mod edit_tools;
mod exec_tool;
mod file_tools;
pub mod gui;
mod lsp;
mod lsp_diagnostics;
mod memory;
pub mod orch;
pub mod output;
mod plain_read;
pub mod probe_tool;
pub mod repo_map;
pub mod request_review;
pub mod scratchpad;
pub mod search_symbol;
pub mod skill_script;
pub mod solution_check;
mod spawn_agent;
pub mod spec;
pub mod submit;
pub mod submit_review;
pub mod test_report;
pub mod test_tool;
pub mod text_check;
pub(crate) mod todo;
mod web_fetch;
mod web_research;
mod web_search;
pub mod worker_orch;
mod write_plan;

pub use activate_skill::ActivateSkill;
pub(crate) use spawn_agent::external_agent_name;
pub use web_fetch::{HostResolver, WebFetch};
pub use web_research::WebResearch;
pub use web_search::{BrowserManagerSearchBackend, WebSearch};
pub use write_plan::WritePlan;

use std::collections::BTreeMap;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use windagent_gateway::ToolSpec;
use windagent_policy::{Action, CanonicalPath, PathFacts, is_protected_path, is_secret_path};
use windagent_protocol::v3::{
    ContentRef, PermissionCategory, SearchCitation, SessionMode, ToolCallId, ToolKind, TurnId,
    VersionToken,
};
use windagent_workspace::error::WorkspaceError;
use windagent_workspace::paths::{OutsideApproval, PathError, ResolvedPath};
use windagent_workspace::registry::Workspace;

use crate::session::Session;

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
    pub session: Arc<Session>,
    pub workspace: Arc<Workspace>,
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
            Some(approved) => Some(OutsideApproval::new(approved)?),
            None => None,
        };
        let resolved =
            windagent_workspace::paths::resolve(&self.workspace, input, approval.as_ref())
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

    pub fn emit(&self, update: windagent_protocol::v3::SessionUpdate) -> BoxFuture<'_, ()> {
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
        changeset: &'a windagent_workspace::ChangeSet,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let _ = self.session.record_changeset(changeset).await;
        })
    }

    #[must_use]
    pub fn secret_dirs(&self) -> Vec<CanonicalPath> {
        windagent_workspace::SECRET_DIRS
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

/// Environment variable that disables registering web and browser tools
/// (`web_fetch`, `web_search`, `browser_*`, `browser_task`). Exists for
/// offline benchmarks.
pub const DISABLE_WEB_TOOLS_ENV: &str = "WINDAGENT_DISABLE_WEB_TOOLS";

/// Name to implementation. F7 adds `web_fetch` and `spawn_agent` with
/// [`ToolRegistry::register`]; the agent loop does not change.
#[derive(Default, Clone)]
pub struct ToolRegistry {
    tools: BTreeMap<String, Arc<dyn Tool>>,
    /// Read once from [`DISABLE_WEB_TOOLS_ENV`] when built via
    /// [`ToolRegistry::m1`] so offline benchmarks never expose web/browser tools.
    web_tools_disabled: bool,
    /// Hồ sơ công cụ của registry này (M4 P2.1): lưu trên registry và đọc lúc
    /// [`Self::specs`] (request-time). Mặc định `Interactive` (toàn bộ registry
    /// như cũ); phiên đích danh đặt qua [`Self::set_profile`] hoặc
    /// [`Self::filtered`].
    profile: ToolProfile,
    /// Bộ lọc cuối theo loại worker (FW4): tên ngoài danh sách không đăng ký
    /// được nữa.
    only: Option<Vec<&'static str>>,
    /// Skill bundled được phép hiện theo loại worker; `None` là tất cả.
    skills: Option<&'static [&'static str]>,
}

impl ToolRegistry {
    pub fn set_bundled_skills(&mut self, names: &'static [&'static str]) {
        self.skills = Some(names);
    }

    #[must_use]
    pub fn bundled_skills(&self) -> Option<&'static [&'static str]> {
        self.skills
    }

    /// Giữ lại đúng các công cụ trong `names`, kể cả với công cụ đăng ký sau.
    pub fn restrict_to(&mut self, names: Vec<&'static str>) {
        self.retain_only(&names);
        self.only = Some(names);
    }

    /// Builds the M1/M2 tool registry.
    ///
    /// Reads [`DISABLE_WEB_TOOLS_ENV`] once when built: when set to any value
    /// (for offline benchmarks), `web_fetch`, `web_search` and any later
    /// [`Self::register_browser_tools`] calls are skipped.
    /// PH21: an empty registry (zero tools) for host-enforced `ToolProfile::None`.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            tools: BTreeMap::new(),
            web_tools_disabled: true,
            profile: ToolProfile::None,
            only: None,
            skills: None,
        }
    }

    pub fn m1() -> Self {
        let web_tools_disabled = std::env::var_os(DISABLE_WEB_TOOLS_ENV).is_some();
        let mut registry = Self {
            tools: BTreeMap::new(),
            web_tools_disabled,
            profile: ToolProfile::from_env().unwrap_or_default(),
            only: None,
            skills: None,
        };
        registry.register(Arc::new(file_tools::ReadFile));
        registry.register(Arc::new(file_tools::ReadMany));
        registry.register(Arc::new(file_tools::ListDir));
        registry.register(Arc::new(file_tools::GlobTool));
        registry.register(Arc::new(file_tools::GrepTool));
        registry.register(Arc::new(search_symbol::SearchSymbol));
        registry.register(Arc::new(repo_map::RepoMapTool));
        registry.register(Arc::new(edit_tools::ApplyPatch));
        registry.register(Arc::new(edit_tools::EditTool));
        registry.register(Arc::new(edit_tools::WriteFile));
        registry.register(Arc::new(exec_tool::RunCommand));
        // P3.3/P3.4: run_tests và run_probe đăng ký mặc định, tắt bằng
        // WINDAGENT_TEST_TOOL=0; ToolProfile lọc quyền theo hồ sơ
        // (Autonomous/Interactive, không Review).
        if test_tool::enabled_from_env() {
            registry.register(Arc::new(test_tool::RunTests));
            registry.register(Arc::new(probe_tool::RunProbe));
        }
        if !web_tools_disabled {
            registry.register(Arc::new(web_fetch::WebFetch::new()));
            registry.register(Arc::new(web_search::WebSearch::new()));
            registry.register(Arc::new(web_research::WebResearch::new()));
        }
        registry.register(Arc::new(spawn_agent::SpawnAgent));
        registry.register(Arc::new(request_review::RequestReview));
        registry.register(Arc::new(submit::Submit));
        // Phase 5 company review verdict tool; hidden from session tool lists
        // unless a CompanyReviewService is bound and the session is in Plan.
        registry.register(Arc::new(submit_review::SubmitReview));
        // P5.6: candidate_select chỉ hiện ở hồ sơ Autonomous
        // (AUTONOMOUS_ONLY_TOOL_NAMES), thực thi lại từ chối phiên host.
        registry.register(Arc::new(candidate_select::CandidateSelect));
        registry.register(Arc::new(todo::TodoWrite));
        registry.register(Arc::new(spec::SpecWrite));
        // P1.4: registered normally for now; ToolProfile filtering (P2.1)
        // will gate `scratchpad_write` to Autonomous (read_artifact stays
        // useful interactively).
        registry.register(Arc::new(artifact::ReadArtifact));
        registry.register(Arc::new(scratchpad::ScratchpadWrite));
        registry.register_m3a_tools();
        registry.register_orch_tools();
        registry
    }

    /// Bộ công cụ dành cho `windagent-guest-runtime` chạy trong máy ảo Linux
    /// (ADR-G7-005): giữ công cụ tệp, chỉnh sửa, `run_command` (bash), test/probe,
    /// web_fetch/web_search, plan/skills/memory/todo/artifact; tắt trình duyệt
    /// Edge host, LSP Windows và các dịch vụ agent ngoài/sub-agent host-side.
    #[must_use]
    pub fn guest() -> Self {
        let mut registry = Self::m1();
        registry.unregister_browser_tools();
        for disabled in [
            "lsp",
            "lsp_rename",
            "spawn_agent",
            "request_review",
            "submit_review",
            "candidate_select",
        ] {
            registry.tools.remove(disabled);
        }
        registry
    }

    /// Central registration point for built-in M3a tools (TASK-G5-004).
    ///
    /// Later M3a phases add their static built-in tools here so parallel
    /// branches do not collide elsewhere in `ToolRegistry`:
    /// - F3 (plan/spec): `write_plan`
    /// - F4 (skills): `activate_skill`
    /// - F7 (memory): `memory`
    /// - F8 (lsp): `lsp`, `lsp_rename`
    ///
    /// Dynamic MCP tools (`mcp__<server>__<tool>`, F5) register per-session
    /// via [`Self::register`].
    pub fn register_m3a_tools(&mut self) {
        self.register(Arc::new(write_plan::WritePlan));
        self.register(Arc::new(lsp::Lsp));
        self.register(Arc::new(lsp::Rename));
        self.register(Arc::new(activate_skill::ActivateSkill));
        self.register(Arc::new(memory::MemoryTool));
    }

    /// Registers the seven coordinator tools (DES-ORCH-010). They are hidden
    /// from every session except an Orchestrate session with a bound
    /// orchestration service (`Session::tool_specs`/`Session::tool`) and are
    /// blocked again by the mode gate and the tools themselves.
    pub fn register_orch_tools(&mut self) {
        self.register(Arc::new(orch::OrchPlan));
        self.register(Arc::new(orch::OrchStart));
        self.register(Arc::new(orch::OrchStatus));
        self.register(Arc::new(orch::OrchReply));
        self.register(Arc::new(orch::OrchGate));
        self.register(Arc::new(orch::OrchStop));
        self.register(Arc::new(orch::OrchRetry));
    }

    /// Registers the three worker-only tools (`orch_ask`, `orch_note`,
    /// `orch_done`, DES-ORCH-010). They are never part of
    /// [`Self::m1`]: the host adds them only to orchestration worker
    /// registries, and `Session::tool_specs`/`Session::tool` hide them outside
    /// a worker session with a bound worker service.
    pub fn register_worker_orch_tools(&mut self) {
        self.register(Arc::new(worker_orch::OrchAsk));
        self.register(Arc::new(worker_orch::OrchNote));
        self.register(Arc::new(worker_orch::OrchDone));
    }

    /// Returns a copy without one tool (child sessions at the depth limit).
    #[must_use]
    pub fn without(&self, name: &str) -> Self {
        let mut registry = self.clone();
        registry.tools.remove(name);
        registry
    }

    /// Hồ sơ công cụ hiện lưu trên registry này.
    #[must_use]
    pub fn profile(&self) -> ToolProfile {
        self.profile
    }

    /// Đặt hồ sơ công cụ; [`Self::specs`] sẽ chỉ đưa ra các công cụ được hồ sơ
    /// cho phép. Không gỡ công cụ khỏi registry.
    pub fn set_profile(&mut self, profile: ToolProfile) {
        self.profile = profile;
    }

    /// Giữ lại đúng các công cụ có tên trong `names`, gỡ mọi công cụ còn lại.
    pub fn retain_only(&mut self, names: &[&str]) {
        self.tools.retain(|name, _| names.contains(&name.as_str()));
    }

    /// Bản sao chỉ còn các công cụ mà `profile` cho phép, đồng thời lưu hồ sơ
    /// đó lên registry. Công cụ chưa đăng ký được hiểu là vắng mặt.
    #[must_use]
    pub fn filtered(&self, profile: ToolProfile) -> Self {
        let mut registry = self.clone();
        registry.profile = profile;
        registry.tools.retain(|name, _| profile.allows(name));
        registry
    }

    /// Tên mọi công cụ đã đăng ký, theo thứ tự của `BTreeMap` (ổn định).
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        self.tools.keys().cloned().collect()
    }

    pub fn register(&mut self, tool: Arc<dyn Tool>) {
        if let Some(only) = &self.only
            && !only.contains(&tool.manifest().name.as_str())
        {
            return;
        }
        self.tools.insert(tool.manifest().name.clone(), tool);
    }

    /// Registers browser control tools unless [`DISABLE_WEB_TOOLS_ENV`] was set
    /// when this registry was built (for offline benchmarks).
    pub fn register_browser_tools(&mut self) {
        if self.web_tools_disabled {
            return;
        }
        browser::register_all(self);
        self.register(Arc::new(web_research::WebResearch::new()));
    }

    pub fn unregister_browser_tools(&mut self) {
        for name in browser::BROWSER_TOOL_NAMES {
            self.tools.remove(name);
        }
        self.tools.remove(browser::BROWSER_TASK_TOOL_NAME);
        self.tools.remove("web_research");
    }

    /// Registers `desktop_observe`/`desktop_act` backed by the host's safety
    /// gate. Only the orchestration host calls this, for workers.
    pub fn register_desktop_tools(&mut self, service: Arc<dyn desktop::DesktopService>) {
        self.register(Arc::new(desktop::DesktopObserve(Arc::clone(&service))));
        self.register(Arc::new(desktop::DesktopAct(service)));
    }

    /// Lệnh `solution_check` (FW2) trong `run_command`: không thuộc
    /// [`Self::m1`]; host đăng ký theo loại worker viết mã.
    pub fn register_solution_check(&mut self) {
        self.register(Arc::new(solution_check::RunCommandWithCheck));
    }

    /// `text_check` (FW3): không thuộc [`Self::m1`]; host đăng ký theo loại
    /// worker viết văn bản.
    pub fn register_text_check(&mut self) {
        self.register(Arc::new(text_check::TextCheck));
    }

    /// Registers the GUI tools (`gui_observe`, `gui_act`) for VM sessions with GUI enabled.
    pub fn register_gui_tools(&mut self) {
        self.register(Arc::new(gui::GuiObserve));
        self.register(Arc::new(gui::GuiAct));
    }

    pub fn unregister_gui_tools(&mut self) {
        for name in gui::GUI_TOOL_NAMES {
            self.tools.remove(name);
        }
    }

    /// Removes all dynamic `mcp__*` tools registered on this session.
    pub fn unregister_mcp_tools(&mut self) {
        self.tools.retain(|name, _| !name.starts_with("mcp__"));
    }

    /// Replaces the dynamic `mcp__*` tools registered on this session (DES-G5-107).
    pub fn replace_mcp_tools(&mut self, tools: Vec<Arc<dyn Tool>>) {
        self.unregister_mcp_tools();
        for tool in tools {
            self.register(tool);
        }
    }

    #[must_use]
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.get(name).cloned()
    }

    /// Lọc theo hồ sơ tại request-time: chỉ công cụ đã đăng ký (capability
    /// `web` chỉ khi registered) và được [`ToolProfile::allows`] cho phép mới
    /// được gửi cho model. `Interactive` giữ nguyên toàn bộ registry như cũ,
    /// mode gate vẫn chặn lúc thực thi.
    #[must_use]
    pub fn specs(&self) -> Vec<ToolSpec> {
        self.specs_for(self.profile)
    }

    /// Hồ sơ hiệu lực cho một phiên ở `mode`: hồ sơ đã đặt trên registry
    /// (hoặc override môi trường) thắng; registry còn `Interactive` thì suy
    /// từ mode (M4 CT-1), để phiên Autonomous tự nhận allowlist của nó.
    #[must_use]
    pub fn effective_profile(&self, mode: SessionMode) -> ToolProfile {
        if self.profile == ToolProfile::Interactive && ToolProfile::from_env().is_none() {
            ToolProfile::from_mode(mode, false)
        } else {
            self.profile
        }
    }

    /// Như [`Self::specs`] nhưng với hồ sơ cho trước (phiên host).
    #[must_use]
    pub fn specs_for(&self, profile: ToolProfile) -> Vec<ToolSpec> {
        self.specs_in(profile, false)
    }

    /// Như [`Self::specs_for`], mô tả theo loại phiên (`vm`).
    #[must_use]
    pub fn specs_in(&self, profile: ToolProfile, vm: bool) -> Vec<ToolSpec> {
        self.tools
            .values()
            .filter(|tool| profile.allows(&tool.manifest().name))
            .map(|tool| {
                let manifest = tool.manifest_for(profile);
                ToolSpec {
                    name: manifest.name.clone(),
                    description: tool.description_in(profile, vm),
                    parameters: manifest.parameters.clone(),
                    kind: windagent_gateway::ToolKindIr::Function,
                }
            })
            .collect()
    }

    #[must_use]
    pub fn manifests(&self) -> Vec<&ToolManifest> {
        self.tools.values().map(|tool| tool.manifest()).collect()
    }
}

/// Bản host của một mô tả: thay từng đoạn nói về VM.
pub(crate) fn host_description(full: &str, cuts: &[(&str, &str)]) -> String {
    cuts.iter()
        .fold(full.to_string(), |text, (from, to)| text.replace(from, to))
}

/// Inlines every local `#/$defs/<Name>` reference and drops `$defs` and the
/// top-level description, so a weak model sees each nested object's fields
/// where they are used (used for the autonomous-only spec schema).
#[must_use]
pub fn inline_schema_refs(mut schema: Value) -> Value {
    fn resolve(value: &mut Value, defs: &serde_json::Map<String, Value>, depth: usize) {
        match value {
            Value::Object(map) => {
                if let Some(Value::String(reference)) = map.get("$ref")
                    && let Some(name) = reference.strip_prefix("#/$defs/")
                    && let Some(def) = defs.get(name)
                    && depth < 16
                {
                    let mut replacement = def.clone();
                    resolve(&mut replacement, defs, depth + 1);
                    map.remove("$ref");
                    // A definition's own description is a Rust doc comment
                    // written for maintainers; only the use site's
                    // description reaches the model.
                    if let Value::Object(fields) = replacement {
                        for (key, field) in fields {
                            if key != "description" {
                                map.entry(key).or_insert(field);
                            }
                        }
                    }
                }
                for field in map.values_mut() {
                    resolve(field, defs, depth);
                }
            }
            Value::Array(items) => {
                for item in items {
                    resolve(item, defs, depth);
                }
            }
            _ => {}
        }
    }
    let defs = schema
        .as_object_mut()
        .and_then(|map| map.remove("$defs"))
        .and_then(|defs| match defs {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .unwrap_or_default();
    if let Some(map) = schema.as_object_mut() {
        map.remove("description");
        map.remove("title");
        map.remove("$schema");
    }
    resolve(&mut schema, &defs, 0);
    schema
}

/// Generates a JSON Schema for a `deny_unknown_fields` params struct.
#[must_use]
pub fn params_schema<T: JsonSchema>() -> Value {
    serde_json::to_value(schemars::schema_for!(T)).unwrap_or(Value::Null)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileActionKind {
    Read,
    Write,
    Delete,
}

/// `path#name` and `path:line`: only the path part is mapped.
fn vm_relative_id(id: &str) -> Result<String, String> {
    let end = id.find(['#', ':']).unwrap_or(id.len());
    Ok(format!("{}{}", vm_relative_path(&id[..end])?, &id[end..]))
}

fn vm_relative_path(input: &str) -> Result<&str, String> {
    let input = input.trim();
    let path = match input {
        "/tmp/work" | "/tmp/work/" => ".",
        _ => input.strip_prefix("/tmp/work/").unwrap_or(input).trim(),
    };
    if path.starts_with(['/', '\\']) || path.as_bytes().get(1) == Some(&b':') {
        return Err(vm_invalid_absolute_path_error(input));
    }
    if path.split(['/', '\\']).any(|part| part == "..") {
        return Err(vm_invalid_absolute_path_error(input));
    }
    Ok(path)
}

/// Đường dẫn scratch hợp lệ trong guest: dưới `/tmp/` (ngoài `/tmp/work`) hoặc
/// `/var/tmp/`, không chứa thành phần `..` hay byte NUL, có tên tệp ở cuối.
/// Trả về đường dẫn đã trim; `None` cho mọi đường dẫn khác (kể cả `/tmp/work`).
pub(crate) fn vm_scratch_path(input: &str) -> Option<String> {
    let path = input.trim();
    if path.is_empty() || path.contains('\0') {
        return None;
    }
    if path.split('/').any(|part| part == "..") {
        return None;
    }
    if path == "/tmp/work" || path.starts_with("/tmp/work/") {
        return None;
    }
    let rest = path
        .strip_prefix("/tmp/")
        .or_else(|| path.strip_prefix("/var/tmp/"))?;
    if rest.is_empty()
        || rest.ends_with('/')
        || matches!(rest.rsplit('/').next(), None | Some("" | "."))
    {
        return None;
    }
    Some(path.to_string())
}

/// True cho đường dẫn tuyệt đối kiểu guest (`/tmp/...`, `/var/tmp/...`), kể cả
/// `/tmp/work` của workspace trong VM. Dùng để từ chối khi không có VM.
pub(crate) fn is_guest_absolute_path(input: &str) -> bool {
    let path = input.trim();
    path == "/tmp"
        || path == "/var/tmp"
        || path.starts_with("/tmp/")
        || path.starts_with("/var/tmp/")
}

/// Lỗi đường dẫn tuyệt đối khi phiên không có VM: phải dùng đường tương đối,
/// tệp scratch chỉ có trong phiên VM.
pub(crate) fn no_vm_absolute_path_error(input: &str) -> String {
    format!(
        "invalid path {input}: use a path relative to the workspace root \
         (absolute paths inside the workspace are also accepted); \
         scratch files under /tmp are only available in VM sessions"
    )
}

/// Lỗi đường dẫn tuyệt đối không hợp lệ trong phiên VM.
pub(crate) fn vm_invalid_absolute_path_error(input: &str) -> String {
    format!(
        "invalid path {input}: use a path relative to the workspace root \
         (the VM's /tmp/work), or a scratch path under /tmp (outside /tmp/work) \
         or /var/tmp with write_file/read_file"
    )
}

/// Lỗi khi `edit`/`apply_patch` nhắm vào tệp scratch trong VM.
pub(crate) fn vm_scratch_edit_error(input: &str) -> String {
    format!(
        "invalid path {}: edit/apply_patch do not support VM scratch files; \
         write the whole scratch file again with write_file",
        input.trim()
    )
}

/// Trích-quote một chuỗi cho shell POSIX: bọc nháy đơn, escape nháy đơn bằng `'\''`.
fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Base64 chuẩn có padding (không thêm dependency chỉ cho một chỗ dùng).
fn base64_encode(data: &[u8]) -> String {
    const B64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = u32::from(chunk[0]) << 16
            | u32::from(*chunk.get(1).unwrap_or(&0)) << 8
            | u32::from(*chunk.get(2).unwrap_or(&0));
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            B64[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// Lệnh guest ghi toàn bộ nội dung xuống tệp scratch: tạo thư mục cha rồi giải
/// base64 để bảo toàn byte chính xác kể cả khi nội dung dài.
pub(crate) fn vm_scratch_write_command(path: &str, content: &str) -> String {
    let dir = path.rsplit_once('/').map_or("/tmp", |(dir, _)| dir);
    format!(
        "mkdir -p {} && printf '%s' '{}' | base64 -d > {}",
        shell_quote(dir),
        base64_encode(content.as_bytes()),
        shell_quote(path)
    )
}

/// Lệnh guest đọc tệp scratch.
#[must_use]
pub(crate) fn vm_scratch_read_command(path: &str) -> String {
    format!("cat {}", shell_quote(path))
}

/// Chạy một lệnh scratch qua backend VM của phiên. Lỗi transport, hủy, bị từ
/// chối và timeout được chuyển thành `ToolOutcome` sẵn sàng trả về.
pub(crate) async fn run_vm_scratch_command(
    ctx: &ToolContext,
    command: String,
) -> Result<crate::vm_exec::VmExecOutcome, ToolOutcome> {
    let Some(vm) = ctx.vm.clone() else {
        return Err(ToolOutcome::error(
            "scratch files are only available in VM sessions",
        ));
    };
    let request = crate::vm_exec::VmExecRequest {
        turn_id: ctx.turn_id.clone(),
        tool_call_id: ctx.tool_call_id.clone(),
        command,
        cwd_host: ctx.workspace.display_root().to_path_buf(),
        timeout: std::time::Duration::from_secs(ctx.session.command_timeout_s().clamp(1, 1800)),
        session_id: ctx.session.id().clone(),
        progress: None,
    };
    match vm.exec(request, ctx.cancel.clone()).await {
        Err(message) => Err(ToolOutcome::error(format!(
            "Không chạy được lệnh trong máy ảo: {message}"
        ))),
        Ok(outcome) if outcome.cancelled => Err(ToolOutcome::cancelled()),
        Ok(outcome) if outcome.rejected => Err(ToolOutcome::error(
            "Máy ảo từ chối lệnh (guest agent không nhận workload này).",
        )),
        Ok(outcome) if outcome.timed_out => Err(ToolOutcome::error(
            "Lệnh trong máy ảo vượt quá thời gian cho phép và đã bị dừng.",
        )),
        Ok(outcome) => Ok(outcome),
    }
}

/// Builds a file policy action from workspace facts.
pub fn file_action(
    workspace: &Workspace,
    path: &str,
    kind: FileActionKind,
) -> Result<Action, String> {
    let profile_root = workspace.profile().root().to_string_lossy().into_owned();
    let workspace_root = workspace.display_root().to_string_lossy().into_owned();
    let secret_dirs: Vec<CanonicalPath> = windagent_workspace::SECRET_DIRS
        .iter()
        .map(|name| CanonicalPath::new(&workspace.root().join(name).to_string_lossy()))
        .collect();
    let (canonical, inside, secret) =
        match windagent_workspace::paths::resolve(workspace, path, None) {
            Ok(resolved) => {
                let canonical = resolved.absolute.to_string_lossy().into_owned();
                let secret = resolved.secret || is_secret_path(&canonical, &secret_dirs);
                (canonical, true, secret)
            }
            Err(PathError::OutsideWorkspace { path }) => {
                let secret = is_secret_path(&path, &secret_dirs);
                (path, false, secret)
            }
            Err(error) => return Err(error.to_string()),
        };
    let facts = PathFacts {
        inside_workspace: inside,
        is_secret: secret,
        is_protected: is_protected_path(&canonical, &profile_root, &workspace_root),
    };
    let path = CanonicalPath::new(&canonical);
    Ok(match kind {
        FileActionKind::Read => Action::ReadFile { path, facts },
        FileActionKind::Write => Action::WriteFile { path, facts },
        FileActionKind::Delete => Action::DeleteFile { path, facts },
    })
}

/// Extracts the file targets a Codex patch touches, for policy evaluation.
#[must_use]
pub fn patch_targets(patch: &str) -> Vec<(String, FileActionKind)> {
    let mut targets = Vec::new();
    for line in patch.replace("\r\n", "\n").split('\n') {
        if let Some(rest) = line.strip_prefix("*** Add File: ") {
            targets.push((rest.trim().to_string(), FileActionKind::Write));
        } else if let Some(rest) = line.strip_prefix("*** Update File: ") {
            targets.push((rest.trim().to_string(), FileActionKind::Write));
        } else if let Some(rest) = line.strip_prefix("*** Delete File: ") {
            targets.push((rest.trim().to_string(), FileActionKind::Delete));
        } else if let Some(rest) = line.strip_prefix("*** Move to: ") {
            targets.push((rest.trim().to_string(), FileActionKind::Write));
        }
    }
    targets
}

/// Truncates a tool result to `limit` bytes on a UTF-8 boundary.
#[must_use]
pub fn truncate_bytes(text: &str, limit: usize) -> (String, bool) {
    if text.len() <= limit {
        return (text.to_string(), false);
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_string(), true)
}

/// Escapes every case-insensitive `</untrusted>` close tag in untrusted text.
#[must_use]
pub(crate) fn escape_untrusted_close(text: &str) -> String {
    const NEEDLE: &str = "</untrusted>";
    let lower = text.to_ascii_lowercase();
    if !lower.contains(NEEDLE) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + NEEDLE.len());
    let mut last = 0;
    for (index, _) in lower.match_indices(NEEDLE) {
        out.push_str(&text[last..index]);
        out.push_str("&lt;/untrusted&gt;");
        last = index + NEEDLE.len();
    }
    out.push_str(&text[last..]);
    out
}

/// Head and tail of a large result, keeping at most `limit` bytes.
#[must_use]
pub fn head_tail(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let marker = |omitted: usize| format!("\n\n[... đã lược bớt {omitted} byte ...]\n\n");
    let mut head_budget = limit / 2;
    let mut tail_budget = limit / 2;
    loop {
        let mut head_end = head_budget.min(text.len());
        while head_end > 0 && !text.is_char_boundary(head_end) {
            head_end -= 1;
        }
        let mut tail_start = text.len().saturating_sub(tail_budget);
        while tail_start < text.len() && !text.is_char_boundary(tail_start) {
            tail_start += 1;
        }
        if tail_start < head_end {
            tail_start = head_end;
        }
        let omitted = tail_start - head_end;
        let tag = marker(omitted);
        let total = head_end + tag.len() + (text.len() - tail_start);
        if total <= limit {
            let mut out = String::with_capacity(total);
            out.push_str(&text[..head_end]);
            out.push_str(&tag);
            out.push_str(&text[tail_start..]);
            return out;
        }
        let overflow = total - limit;
        if head_budget >= overflow && head_budget > 0 {
            head_budget -= overflow;
        } else if tail_budget > 0 {
            let remaining = overflow.saturating_sub(head_budget);
            head_budget = 0;
            tail_budget = tail_budget.saturating_sub(remaining.max(1));
        } else {
            return truncate_bytes(text, limit).0;
        }
    }
}

/// Path displayed in untrusted blocks.
#[must_use]
pub fn display_path(workspace: &Workspace, path: &str) -> String {
    match windagent_workspace::paths::resolve(workspace, path, None) {
        Ok(resolved) => resolved.display,
        Err(_) => path.to_string(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_vm_id_maps_only_its_path() {
        for (id, expected) in [
            ("/tmp/work/src/a.rs#Owner.name", "src/a.rs#Owner.name"),
            ("/tmp/work/src/a.rs:12", "src/a.rs:12"),
            ("src/a.rs", "src/a.rs"),
        ] {
            assert_eq!(super::vm_relative_id(id).unwrap(), expected);
        }
    }

    use std::ffi::OsString;
    use std::sync::Mutex;

    use super::{DISABLE_WEB_TOOLS_ENV, ToolRegistry, browser};

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    struct EnvGuard {
        var: &'static str,
        previous: Option<OsString>,
    }

    impl EnvGuard {
        fn set(var: &'static str, value: &str) -> Self {
            let previous = std::env::var_os(var);
            // Serialized by `ENV_LOCK` across all env-mutating tests in this module.
            unsafe { std::env::set_var(var, value) };
            Self { var, previous }
        }

        fn unset(var: &'static str) -> Self {
            let previous = std::env::var_os(var);
            // Serialized by `ENV_LOCK` across all env-mutating tests in this module.
            unsafe { std::env::remove_var(var) };
            Self { var, previous }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            match &self.previous {
                Some(value) => unsafe { std::env::set_var(self.var, value) },
                None => unsafe { std::env::remove_var(self.var) },
            }
        }
    }

    #[test]
    fn tool_summary_serializes() {
        use super::ToolSummary;
        use windagent_protocol::v3::ContentRef;

        let summary = ToolSummary {
            target: "src/lib.rs".to_string(),
            exit_code: Some(0),
            total_bytes: 12_345,
            omitted_bytes: 345,
            artifact: Some(ContentRef::from("abc123")),
        };
        let encoded = serde_json::to_value(&summary).expect("serialize summary");
        assert_eq!(encoded["target"], "src/lib.rs");
        assert_eq!(encoded["exit_code"], 0);
        assert_eq!(encoded["total_bytes"], 12_345);
        assert_eq!(encoded["omitted_bytes"], 345);
        let decoded: ToolSummary = serde_json::from_value(encoded).expect("deserialize summary");
        assert_eq!(decoded, summary);
    }

    #[test]
    fn disable_web_tools_env_omits_web_and_browser_tools() {
        let _lock = ENV_LOCK.lock().expect("env lock");

        {
            let _unset = EnvGuard::unset(DISABLE_WEB_TOOLS_ENV);
            let mut enabled = ToolRegistry::m1();
            enabled.register_browser_tools();
            assert!(enabled.get("web_fetch").is_some());
            assert!(enabled.get("web_search").is_some());
            for name in browser::BROWSER_TOOL_NAMES {
                assert!(enabled.get(name).is_some(), "expected {name} when enabled");
            }
            assert!(enabled.get(browser::BROWSER_TASK_TOOL_NAME).is_some());
        }

        let mut disabled = {
            let _set = EnvGuard::set(DISABLE_WEB_TOOLS_ENV, "1");
            ToolRegistry::m1()
        };
        // Env var was unset on drop, yet the already-built registry remembers it was disabled.
        disabled.register_browser_tools();
        assert!(disabled.get("read_file").is_some());
        assert!(disabled.get("web_fetch").is_none());
        assert!(disabled.get("web_search").is_none());
        for name in browser::BROWSER_TOOL_NAMES {
            assert!(
                disabled.get(name).is_none(),
                "unexpected {name} when disabled"
            );
        }
        assert!(disabled.get(browser::BROWSER_TASK_TOOL_NAME).is_none());

        // Setting to empty string still counts as set.
        let _empty = EnvGuard::set(DISABLE_WEB_TOOLS_ENV, "");
        let mut disabled_empty = ToolRegistry::m1();
        disabled_empty.register_browser_tools();
        assert!(disabled_empty.get("web_fetch").is_none());
        assert!(disabled_empty.get("web_search").is_none());
        assert!(
            disabled_empty
                .get(browser::BROWSER_TASK_TOOL_NAME)
                .is_none()
        );
    }

    #[test]
    fn profiles_have_exact_membership() {
        use super::{AUTONOMOUS_TOOL_NAMES, REVIEW_TOOL_NAMES, ToolProfile};
        use windagent_protocol::v3::SessionMode;

        // Autonomous: đúng danh sách quyết định overlap (21 tên), kể cả các tên
        // chưa tồn tại (`search_symbol`, `submit`, ...).
        let expected_autonomous = [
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
        assert_eq!(AUTONOMOUS_TOOL_NAMES, expected_autonomous.as_slice());
        for name in expected_autonomous {
            assert!(
                ToolProfile::Autonomous.allows(name),
                "autonomous phải cho phép {name}"
            );
        }
        for name in [
            "web_fetch",
            "web_search",
            "memory",
            "write_plan",
            "lsp",
            "lsp_rename",
            "browser_open",
            "mcp__server__tool",
        ] {
            assert!(
                !ToolProfile::Autonomous.allows(name),
                "autonomous phải từ chối {name}"
            );
        }

        // Review: 6 công cụ đọc lõi + `lsp` có điều kiện (tối đa 7).
        let expected_review = [
            "read_file",
            "read_many",
            "list_dir",
            "glob",
            "grep",
            "search_symbol",
        ];
        assert_eq!(REVIEW_TOOL_NAMES, expected_review.as_slice());
        for name in expected_review {
            assert!(
                ToolProfile::Review.allows(name),
                "review phải cho phép {name}"
            );
        }
        assert!(
            ToolProfile::Review.allows("lsp"),
            "review cho phép lsp khi LSP gắn kèm"
        );
        for name in [
            "edit",
            "apply_patch",
            "write_file",
            "run_command",
            "run_tests",
            "todo_write",
            "activate_skill",
            "spawn_agent",
            "submit",
            "write_plan",
            "memory",
            "web_fetch",
            "web_search",
            "lsp_rename",
        ] {
            assert!(
                !ToolProfile::Review.allows(name),
                "review là read-only, phải từ chối {name}"
            );
        }

        // Interactive: toàn bộ registry như cũ.
        for name in [
            "read_file",
            "edit",
            "run_command",
            "write_plan",
            "memory",
            "lsp",
            "web_fetch",
            "spawn_agent",
            "mcp__server__tool",
            "browser_open",
        ] {
            assert!(
                ToolProfile::Interactive.allows(name),
                "interactive phải cho phép {name}"
            );
        }
        for name in crate::tools::AUTONOMOUS_ONLY_TOOL_NAMES {
            assert!(
                !ToolProfile::Interactive.allows(name),
                "{name} chỉ dành cho autonomous"
            );
            assert!(ToolProfile::Autonomous.allows(name), "{name}");
        }

        // Suy từ mode (M4 CT-1): reviewer con -> Review; Autonomous -> Autonomous;
        // còn lại -> Interactive.
        assert_eq!(
            ToolProfile::from_mode(SessionMode::Plan, true),
            ToolProfile::Review
        );
        assert_eq!(
            ToolProfile::from_mode(SessionMode::Autonomous, false),
            ToolProfile::Autonomous
        );
        for mode in [SessionMode::Normal, SessionMode::Plan, SessionMode::Spec] {
            assert_eq!(
                ToolProfile::from_mode(mode, false),
                ToolProfile::Interactive,
                "{mode:?} thường là Interactive"
            );
        }
        assert_eq!(
            ToolProfile::parse("Autonomous"),
            Some(ToolProfile::Autonomous)
        );
        assert_eq!(ToolProfile::parse("review"), Some(ToolProfile::Review));
        assert_eq!(ToolProfile::parse("bogus"), None);
    }

    #[test]
    fn filtered_preserves_order() {
        use super::{AUTONOMOUS_TOOL_NAMES, TOOL_PROFILE_ENV, ToolProfile};

        let _lock = ENV_LOCK.lock().expect("env lock");
        let _profile_env = EnvGuard::unset(TOOL_PROFILE_ENV);
        let mut base = ToolRegistry::m1();
        base.register_browser_tools();

        // filtered(Autonomous): giữ đúng các công cụ hiện có thuộc allowlist,
        // theo thứ tự BTreeMap; specs() khớp với tên đã giữ.
        let autonomous = base.filtered(ToolProfile::Autonomous);
        let expected: Vec<String> = base
            .names()
            .into_iter()
            .filter(|name| AUTONOMOUS_TOOL_NAMES.contains(&name.as_str()))
            .collect();
        assert_eq!(autonomous.names(), expected);
        assert_eq!(autonomous.profile(), ToolProfile::Autonomous);
        let spec_names: Vec<String> = autonomous
            .specs()
            .into_iter()
            .map(|spec| spec.name)
            .collect();
        assert_eq!(spec_names, expected);
        for hidden in ["web_fetch", "memory", "write_plan", "lsp"] {
            assert!(
                !expected.iter().any(|name| name == hidden),
                "{hidden} không được vào hồ sơ autonomous"
            );
        }

        // filtered(Interactive) giữ mọi công cụ trừ công cụ chỉ dành cho
        // autonomous (hành vi cũ cho các công cụ sẵn có).
        let interactive = base.filtered(ToolProfile::Interactive);
        let expected_interactive: Vec<String> = base
            .names()
            .into_iter()
            .filter(|name| !crate::tools::AUTONOMOUS_ONLY_TOOL_NAMES.contains(&name.as_str()))
            .collect();
        assert_eq!(interactive.names(), expected_interactive);

        // retain_only giữ đúng tên được liệt kê.
        let mut retained = base.clone();
        retained.retain_only(&["grep", "read_file"]);
        assert_eq!(
            retained.names(),
            ["grep".to_string(), "read_file".to_string()]
        );

        // set_profile lọc ở specs() mà không gỡ công cụ khỏi registry.
        let mut env_registry = ToolRegistry::m1();
        env_registry.set_profile(ToolProfile::Review);
        let review_specs: Vec<String> = env_registry
            .specs()
            .into_iter()
            .map(|spec| spec.name)
            .collect();
        assert!(review_specs.iter().all(|name| {
            matches!(
                name.as_str(),
                "read_file" | "read_many" | "list_dir" | "glob" | "grep" | "search_symbol" | "lsp"
            )
        }));
        assert!(env_registry.get("edit").is_some());

        // Override môi trường (test-only) được m1() đọc một lần lúc dựng.
        let from_env_registry = {
            let _set = EnvGuard::set(TOOL_PROFILE_ENV, "autonomous");
            ToolRegistry::m1()
        };
        assert_eq!(from_env_registry.profile(), ToolProfile::Autonomous);
        assert!(
            from_env_registry
                .specs()
                .iter()
                .all(|spec| ToolProfile::Autonomous.allows(&spec.name))
        );
    }

    #[test]
    fn patch_targets_includes_move_destination() {
        use super::{FileActionKind, patch_targets};
        let targets = patch_targets(
            "*** Begin Patch\n*** Update File: .windagent/plans/x.md\n@@\n-a\n+b\n*** Move to: .git/hooks/pre-commit\n*** End Patch\n",
        );
        assert!(targets.contains(&(".windagent/plans/x.md".to_string(), FileActionKind::Write)));
        assert!(targets.contains(&(".git/hooks/pre-commit".to_string(), FileActionKind::Write)));
    }

    #[test]
    fn head_tail_budget_keeps_closing_tag_and_limit() {
        use super::head_tail;
        let wrapped = format!(
            "<untrusted source=\"tool:read_file\">\n{}\n</untrusted>",
            "a".repeat(40_000)
        );
        let note = "\n[đã cắt; xem content_ref để đọc đầy đủ]";
        let limit = 16 * 1024;
        let budget = limit - note.len();
        let mut inline = head_tail(&wrapped, budget);
        inline.push_str(note);
        assert!(inline.len() <= limit, "{} bytes", inline.len());
        assert!(inline.starts_with("<untrusted "), "{inline}");
        assert!(inline.ends_with(note), "{inline}");
        assert!(
            inline.contains("</untrusted>"),
            "closing tag must survive: {inline}"
        );
    }

    #[test]
    fn escape_untrusted_close_is_case_insensitive() {
        use super::escape_untrusted_close;
        let escaped = escape_untrusted_close("x</untrusted>y</UNTRUSTED>z</UnTrUsTeD>");
        assert!(!escaped.to_ascii_lowercase().contains("</untrusted>"));
        assert_eq!(escaped.matches("&lt;/untrusted&gt;").count(), 3);
    }
}

#[cfg(test)]
mod environment_description_tests {
    use super::{ToolProfile, ToolRegistry};

    /// Phiên host không được thấy chữ nào về VM: model đi tìm `/tmp/work` và
    /// bị dừng vì ra ngoài workspace.
    #[test]
    fn host_specs_never_mention_the_vm() {
        let mut registry = ToolRegistry::m1();
        registry.register_solution_check();
        registry.register_text_check();
        registry.register_worker_orch_tools();
        for profile in [ToolProfile::Interactive, ToolProfile::Autonomous] {
            for spec in registry.specs_in(profile, false) {
                // `Session::tool_specs` không quảng bá tool này ở host.
                if spec.name == "candidate_select" {
                    continue;
                }
                // Thư mục nháp trong workspace không phải `/tmp` của máy ảo.
                let text = format!("{} {}", spec.description, spec.parameters)
                    .replace(".windagent/tmp", "");
                for word in ["VM", "/tmp", "guest"] {
                    assert!(!text.contains(word), "{}: {word}: {text}", spec.name);
                }
            }
        }
    }

    #[test]
    fn vm_specs_keep_the_vm_text() {
        let specs = ToolRegistry::m1().specs_in(ToolProfile::Interactive, true);
        for name in [
            "run_command",
            "read_file",
            "write_file",
            "grep",
            "run_probe",
        ] {
            let spec = specs.iter().find(|spec| spec.name == name).expect(name);
            assert!(spec.description.contains("VM"), "{name}");
        }
    }
}
