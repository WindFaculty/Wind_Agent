//! `run_probe`: chạy một probe trên cây pristine (commit gốc, trước mọi
//! sửa của phiên) và trên cây hiện tại, rồi chốt verdict đỏ→xanh (M4
//! P3.4, A3 §4 Phase A3-4).
//!
//! Thực thi ủy quyền cho `run_command` (cùng policy như `run_tests`:
//! host là `Action::RunCommand`, VM là `Action::Other`; spill CAS và
//! định hình output dùng chung của P3.2). Định dạng kết quả để tầng
//! ledger (P4.3) nối vào hàng checklist: dòng 1 `exit code: <n>` hiệu
//! lực, dòng 2 `command: <probe nguyên văn chạy trên cây hiện tại>`,
//! dòng verdict riêng, rồi output hai cây đã cắt head/tail.
//!
//! Cây pristine lấy qua abstraction [`PristineTree`] dùng chung với
//! đường selector sau này: VM dùng `/opt/windagent/pristine` do setup
//! snapshot tạo (P3.6, kèm `/opt/windagent/base-commit`); host dùng
//! `git worktree add --detach` dưới `<profile>/pristine/<workspace>`
//! tại commit gốc (marker toàn cục `<profile>/base-commit`, kèm marker
//! riêng theo workspace trong cùng thư mục pristine). Tool không bao
//! giờ ghi vào cây pristine: thư mục host bẩn/HEAD lệch bị dựng lại mới.

use std::path::{Path, PathBuf};

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use windagent_disk::Sha256Hex;
use windagent_session_api::ToolKind;
use windagent_types::ContentRef;

use windagent_agent_api::tool::{
    DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, ToolSummary, params_schema,
};
use windagent_tools_exec::exec_tool::RunCommand;

/// Thư mục pristine trong guest do setup snapshot tạo (P3.6).
pub const GUEST_PRISTINE_DIR: &str = "/opt/windagent/pristine";
/// Tệp marker commit gốc trong guest (P3.6).
pub const GUEST_BASE_COMMIT_FILE: &str = "/opt/windagent/base-commit";
/// Marker dòng xác nhận pristine tồn tại trong guest.
pub(crate) const PRISTINE_MARKER: &str = "__windagent_pristine_present__";
/// Timeout mặc định của mỗi lần chạy probe (giây).
pub const DEFAULT_TIMEOUT_S: u64 = 300;
/// Trần byte cho output của từng cây trong kết quả (head/tail).
const SECTION_LIMIT: usize = 6 * 1024;
/// Số dòng đầu/cuối giữ lại của output từng cây.
const SECTION_LINES: usize = 40;

/// Kỳ vọng model khai trước khi chạy; tool kiểm đúng kỳ vọng đã khai
/// thay vì suy ra sau khi thấy kết quả.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProbeExpect {
    /// Pristine đỏ, hiện tại xanh (mặc định; dùng sau khi sửa).
    #[default]
    RedThenGreen,
    /// Cả hai cây đều đỏ (dùng trước khi sửa để xác nhận tái hiện).
    Red,
    /// Cả hai cây đều xanh (hành vi phải giữ nguyên).
    Green,
}

impl ProbeExpect {
    fn label(self) -> &'static str {
        match self {
            Self::RedThenGreen => "red_then_green",
            Self::Red => "red",
            Self::Green => "green",
        }
    }
}

/// Verdict của một lần `run_probe`. `passes` là verdict đạt kỳ vọng đã
/// khai; chỉ verdict đạt kèm `current == 0` mới cho exit code hiệu lực
/// bằng 0 ở dòng đầu (ledger xanh).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeVerdict {
    RedThenGreen,
    RedOnPristine,
    GreenOnBoth,
    NotRedOnPristine,
    StillRed,
    UnexpectedGreen,
    NotGreenOnPristine,
    NotGreenOnCurrent,
    Inconclusive,
    PristineUnavailable,
}

impl ProbeVerdict {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::RedThenGreen => "RED_THEN_GREEN",
            Self::RedOnPristine => "RED_ON_PRISTINE",
            Self::GreenOnBoth => "GREEN_ON_BOTH",
            Self::NotRedOnPristine => "NOT_RED_ON_PRISTINE",
            Self::StillRed => "STILL_RED",
            Self::UnexpectedGreen => "UNEXPECTED_GREEN",
            Self::NotGreenOnPristine => "NOT_GREEN_ON_PRISTINE",
            Self::NotGreenOnCurrent => "NOT_GREEN_ON_CURRENT",
            Self::Inconclusive => "INCONCLUSIVE",
            Self::PristineUnavailable => "PRISTINE_UNAVAILABLE",
        }
    }

    fn phrase(self) -> &'static str {
        match self {
            Self::RedThenGreen => "red-on-pristine/green-on-current",
            Self::RedOnPristine | Self::StillRed => "red-on-pristine/red-on-current",
            Self::GreenOnBoth => "green-on-pristine/green-on-current",
            Self::NotRedOnPristine => "green-on-pristine",
            Self::UnexpectedGreen => "green-on-current (expected red)",
            Self::NotGreenOnPristine => "red-on-pristine (expected green)",
            Self::NotGreenOnCurrent => "red-on-current",
            Self::Inconclusive => "unknown exit code",
            Self::PristineUnavailable => "pristine-unavailable",
        }
    }

    #[must_use]
    pub fn passes(self) -> bool {
        matches!(
            self,
            Self::RedThenGreen | Self::RedOnPristine | Self::GreenOnBoth
        )
    }

    fn next_action(self) -> &'static str {
        match self {
            Self::RedThenGreen => {
                "probe is red-on-pristine and green-on-current; keep this evidence for the row and re-run the whole probe registry after the last edit."
            }
            Self::RedOnPristine => {
                "probe reproduced on both trees (expect=red); fix the code, then re-run with the default expect=red_then_green."
            }
            Self::GreenOnBoth => {
                "probe is green on pristine and current; it guards existing behaviour, keep it in the registry."
            }
            Self::NotRedOnPristine => {
                "rewrite the probe: it passes on the pristine tree, so it tests existing behaviour. Derive the expected value from the spec or a sibling path, then re-run."
            }
            Self::StillRed => {
                "fix the code (or report the probe as still failing); do not mark the row completed."
            }
            Self::UnexpectedGreen => {
                "the probe is already green on the current tree; if you applied the fix, re-run with the default expect=red_then_green, otherwise check whether the current tree already contains the fix."
            }
            Self::NotGreenOnPristine => {
                "with expect=green the probe must be green on pristine too; if the fix is intentional, re-run with the default expect=red_then_green."
            }
            Self::NotGreenOnCurrent => {
                "fix the code so the probe is green on the current tree, then re-run run_probe."
            }
            Self::Inconclusive => {
                "a run timed out or produced no exit code; narrow the probe or raise timeout_s, then re-run. Never treat this as a pass."
            }
            Self::PristineUnavailable => {
                "create the pristine tree (setup snapshot in a VM session, or a git checkout with a base commit on the host), then re-run run_probe."
            }
        }
    }
}

/// Ma trận verdict thuần: (kỳ vọng, pristine exit, current exit).
/// Exit `None` (timeout/không rõ) không bao giờ đạt.
#[must_use]
pub fn verdict_for(
    expect: ProbeExpect,
    pristine_exit: Option<i64>,
    current_exit: Option<i64>,
) -> ProbeVerdict {
    let (Some(pristine), Some(current)) = (pristine_exit, current_exit) else {
        return ProbeVerdict::Inconclusive;
    };
    let pristine_green = pristine == 0;
    let current_green = current == 0;
    match expect {
        ProbeExpect::RedThenGreen => match (pristine_green, current_green) {
            (false, true) => ProbeVerdict::RedThenGreen,
            (true, _) => ProbeVerdict::NotRedOnPristine,
            (false, false) => ProbeVerdict::StillRed,
        },
        ProbeExpect::Red => match (pristine_green, current_green) {
            (false, false) => ProbeVerdict::RedOnPristine,
            (false, true) => ProbeVerdict::UnexpectedGreen,
            (true, _) => ProbeVerdict::NotRedOnPristine,
        },
        ProbeExpect::Green => match (pristine_green, current_green) {
            (true, true) => ProbeVerdict::GreenOnBoth,
            (false, true) => ProbeVerdict::NotGreenOnPristine,
            (_, false) => ProbeVerdict::NotGreenOnCurrent,
        },
    }
}

/// Exit code hiệu lực cho dòng đầu và `summary`: 0 chỉ khi verdict đạt
/// và lần chạy hiện tại xanh; xanh trên cây hiện tại mà verdict hỏng
/// (vd probe đã xanh trên pristine) vẫn là lỗi hiệu lực 1.
fn effective_exit(verdict: ProbeVerdict, current_exit: Option<i64>) -> i64 {
    if verdict.passes() && current_exit == Some(0) {
        return 0;
    }
    match current_exit {
        Some(code) if code != 0 => code,
        _ => 1,
    }
}

/// Cây pristine tại commit gốc, dùng chung cho `run_probe`, baseline
/// của `run_tests` và (sau này) selector ứng viên.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PristineTree {
    /// Trong guest: thư mục do setup snapshot tạo (P3.6).
    Vm {
        /// Commit gốc từ `/opt/windagent/base-commit` khi đọc được.
        base_commit: Option<String>,
    },
    /// Trên host: detached worktree dưới profile.
    Host { path: PathBuf, base_commit: String },
}

impl PristineTree {
    /// Commit gốc của cây.
    #[must_use]
    pub fn base_commit(&self) -> Option<&str> {
        match self {
            Self::Vm { base_commit } => base_commit.as_deref(),
            Self::Host { base_commit, .. } => Some(base_commit),
        }
    }

    /// Đường dẫn tuyệt đối của cây theo cách shell của phiên nhìn thấy
    /// (guest path trong VM, đường host khi chạy host).
    #[must_use]
    pub fn display_path(&self) -> String {
        match self {
            Self::Vm { .. } => GUEST_PRISTINE_DIR.to_string(),
            Self::Host { path, .. } => display_host_path(path),
        }
    }
}

/// Lỗi dựng cây pristine: đã hủy (trả outcome nguyên vẹn cho caller)
/// hoặc vắng mặt với lý do + hành động tiếp theo cho model.
#[derive(Debug)]
pub enum EnsurePristineError {
    Cancelled(ToolOutcome),
    Absent(String),
}

pub struct RunProbe;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunProbeParams {
    /// Probe cần chạy: đường dẫn script hoặc shell command nguyên văn sẽ
    /// chạy trên cả hai cây.
    pub probe: String,
    /// Kỳ vọng khai trước: `red_then_green` (mặc định), `red`, `green`.
    #[serde(default)]
    pub expect: ProbeExpect,
    /// Timeout giây cho mỗi lần chạy (1..1800, mặc định 300).
    #[serde(default)]
    pub timeout_s: Option<u64>,
    /// Env tùy chọn cho cả hai lần chạy, dạng `"K=V;K=V"`.
    #[serde(default)]
    pub env: Option<String>,
}

fn effective_timeout(params: &RunProbeParams) -> u64 {
    params.timeout_s.unwrap_or(DEFAULT_TIMEOUT_S).clamp(1, 1800)
}

impl Tool for RunProbe {
    fn description_in(&self, profile: windagent_agent_api::tool::ToolProfile, vm: bool) -> String {
        let full = &self.manifest_for(profile).description;
        if vm {
            return full.clone();
        }
        windagent_agent_api::tool::host_description(
            full,
            &[
                (
                    " (prefer a scratch file under /tmp or /var/tmp in a VM session, or a file inside the workspace on the host)",
                    " (a script file inside the workspace)",
                ),
                (
                    "under /tmp, /var/tmp or the workspace",
                    "inside the workspace or the system temp folder",
                ),
                (
                    "In a VM session the pristine tree is /opt/windagent/pristine from the setup snapshot; on the host it is",
                    "The pristine tree is",
                ),
            ],
        )
    }

    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "run_probe".to_string(),
            description: "Run one reproduction/assert probe twice - on the pristine checkout (the task's base commit, before your edits) and on the current tree - and judge it. Use it before claiming a bug is fixed: a probe that already passes on the pristine tree tests existing behaviour and is rejected; a probe still failing on the current tree is not a fix. Parameters: `probe` a script path (prefer a scratch file under /tmp or /var/tmp in a VM session, or a file inside the workspace on the host) or a shell command, run verbatim on both trees; `expect` red_then_green (default: red on pristine, green on current), red (red on both, use before the fix), green (green on both, behaviour that must be preserved); `timeout_s` per run, default 300, max 1800; `env` optional \"K=V;K=V\" entries applied to both runs after the automatic per-tree prefix (PYTHONPATH/NODE_PATH point at the tree being run, CARGO_TARGET_DIR is shared, PYTHONDONTWRITEBYTECODE=1 so the pristine tree is never written). The probe path must be under /tmp, /var/tmp or the workspace (`..`, NUL and paths inside the pristine tree are rejected). Result shape: line 1 `exit code:` is the effective verdict code (0 only when the expectation passes on the current tree), line 2 `command:` is the probe exactly as run on the current tree, then a `verdict:` line (RED_THEN_GREEN | RED_ON_PRISTINE | GREEN_ON_BOTH | NOT_RED_ON_PRISTINE | STILL_RED | UNEXPECTED_GREEN | NOT_GREEN_ON_PRISTINE | NOT_GREEN_ON_CURRENT | INCONCLUSIVE | PRISTINE_UNAVAILABLE), the two exit codes, and each run's output capped head/tail. Full output is stored in CAS; read it with read_artifact {\"ref\":\"<hash>\"} from the ref= hint. In a VM session the pristine tree is /opt/windagent/pristine from the setup snapshot; on the host it is a detached git worktree of the base commit created under the profile.".to_string(),
            parameters: params_schema::<RunProbeParams>(),
            kind: ToolKind::Exec,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(
        &self,
        args: &Value,
        ctx: &ToolContext,
    ) -> Result<Vec<windagent_policy_api::Action>, String> {
        let params: RunProbeParams =
            serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
        // Cùng điểm chặn như run_command cho cả hai lệnh đã bọc: host là
        // Action::RunCommand (duyệt/bash gate), VM là Action::Other.
        let plan = plan_runs(ctx, &params)?;
        let mut actions = Vec::new();
        for command in [&plan.pristine_command, &plan.current_command] {
            actions.extend(RunCommand.actions(
                &json!({"command": command, "timeout_s": plan.timeout_s}),
                ctx,
            )?);
        }
        Ok(actions)
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: RunProbeParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => return ToolOutcome::error(format!("Invalid parameters: {error}")),
            };
            let plan = match plan_runs(ctx, &params) {
                Ok(plan) => plan,
                Err(message) => return ToolOutcome::error(message),
            };
            let tree = match ensure_pristine(ctx).await {
                Ok(tree) => tree,
                Err(EnsurePristineError::Cancelled(outcome)) => return outcome,
                Err(EnsurePristineError::Absent(reason)) => {
                    let verdict = ProbeVerdict::PristineUnavailable;
                    let text = format!(
                        "exit code: 1\ncommand: {}\nverdict: {} ({}) — {}\nNext action: {}",
                        plan.probe,
                        verdict.label(),
                        verdict.phrase(),
                        reason,
                        verdict.next_action(),
                    );
                    return finish_outcome(ctx, text, &plan.probe, 1, 0, 0, false);
                }
            };
            // Wrapper dựng lại trên cây thật (đường dẫn host của
            // worktree đã tạo); lệnh hiện tại giữ nguyên probe làm
            // segment cuối nguyên văn để ledger khớp với hàng.
            let pristine_command = wrap_for_tree(
                plan.shell,
                &tree.display_path(),
                &plan.current_display,
                &plan.model_env,
                &plan.probe,
            );
            let current_command = wrap_for_tree(
                plan.shell,
                &plan.current_display,
                &plan.current_display,
                &plan.model_env,
                &plan.probe,
            );
            let pristine_run = match run_one(ctx, &pristine_command, plan.timeout_s).await {
                Ok(run) => run,
                Err(outcome) => return outcome,
            };
            let current_run = match run_one(ctx, &current_command, plan.timeout_s).await {
                Ok(run) => run,
                Err(outcome) => return outcome,
            };
            let verdict = if pristine_run.exec_error.is_some() || current_run.exec_error.is_some() {
                ProbeVerdict::Inconclusive
            } else {
                verdict_for(plan.expect, pristine_run.exit_code, current_run.exit_code)
            };
            let effective = effective_exit(verdict, current_run.exit_code);

            let mut text = String::new();
            match current_run.exit_code {
                Some(real) if real != effective => {
                    text.push_str(&format!("exit code: {effective} (current exit: {real})\n"));
                }
                Some(_) => text.push_str(&format!("exit code: {effective}\n")),
                None => text.push_str(&format!("exit code: {effective} (current exit: unknown)\n")),
            }
            text.push_str(&format!("command: {}\n", plan.probe));
            text.push_str(&format!(
                "verdict: {} ({}) — {}\n",
                verdict.label(),
                verdict.phrase(),
                verdict.next_action()
            ));
            text.push_str(&format!("expect: {}\n", plan.expect.label()));
            text.push_str(&format!(
                "pristine exit: {} (tree: {})\n",
                exit_label(pristine_run.exit_code),
                tree.display_path()
            ));
            text.push_str(&format!(
                "current exit: {} (tree: {})\n",
                exit_label(current_run.exit_code),
                plan.current_display
            ));
            if let Some(error) = &pristine_run.exec_error {
                text.push_str(&format!(
                    "pristine run could not execute: {} Re-run run_probe after fixing the environment; this verdict is advisory only, never a pass.\n",
                    clip(error, 300)
                ));
            }
            if let Some(error) = &current_run.exec_error {
                text.push_str(&format!(
                    "current run could not execute: {} Re-run run_probe after fixing the environment; this verdict is advisory only, never a pass.\n",
                    clip(error, 300)
                ));
            }
            let (pristine_section, pristine_omitted) = section(&pristine_run.full_text);
            let (current_section, current_omitted) = section(&current_run.full_text);
            text.push_str("--- pristine output ---\n");
            text.push_str(&pristine_section);
            text.push('\n');
            text.push_str("--- current output ---\n");
            text.push_str(&current_section);
            text.push('\n');

            let total = pristine_run.total_bytes + current_run.total_bytes;
            let omitted = pristine_run.omitted_bytes
                + current_run.omitted_bytes
                + pristine_omitted
                + current_omitted;
            finish_outcome(
                ctx,
                text,
                &plan.probe,
                effective,
                total,
                omitted,
                verdict.passes(),
            )
        })
    }
}

/// Chốt outcome: spill toàn bộ text vào CAS để `ref=` đọc lại được cả
/// hai output, gắn hint và `summary` (target là probe nguyên văn).
fn finish_outcome(
    ctx: &ToolContext,
    mut text: String,
    probe: &str,
    effective_exit: i64,
    total_bytes: u64,
    omitted_bytes: u64,
    passes: bool,
) -> ToolOutcome {
    let artifact = if text.trim().is_empty() {
        None
    } else {
        ctx.workspace
            .objects()
            .put_bytes(text.as_bytes())
            .ok()
            .map(|hash| ContentRef::new(hash.as_str()))
    };
    if let Some(reference) = &artifact
        && total_bytes > 0
    {
        text.push_str(&format!(
            "[windagent] full output: ref={} ({total_bytes} byte). Read it with read_artifact {{\"ref\":\"{}\"}}.\n",
            reference.as_str(),
            reference.as_str()
        ));
    }
    let mut outcome = if passes {
        ToolOutcome::ok(text.trim_end())
    } else {
        ToolOutcome::error(text.trim_end())
    };
    outcome.content_ref = artifact.clone();
    outcome.summary = Some(ToolSummary {
        target: probe.to_string(),
        exit_code: Some(effective_exit),
        total_bytes,
        omitted_bytes,
        artifact,
    });
    outcome
}

fn exit_label(exit: Option<i64>) -> String {
    match exit {
        Some(code) => code.to_string(),
        None => "unknown".to_string(),
    }
}

/// Cắt output một cây: tối đa `SECTION_LINES` dòng đầu/cuối, rồi trần
/// byte kiểu head/tail. Trả về (text đã cắt, byte đã lược ước tính).
fn section(text: &str) -> (String, u64) {
    let cleaned = windagent_tools_exec::output::strip_ansi(text).into_owned();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return ("(no output)".to_string(), 0);
    }
    let lines: Vec<&str> = trimmed.lines().collect();
    let (kept, omitted) = if lines.len() <= SECTION_LINES * 2 {
        (trimmed.to_string(), 0usize)
    } else {
        let head = lines[..SECTION_LINES].join("\n");
        let tail = lines[lines.len() - SECTION_LINES..].join("\n");
        let omitted_lines = lines.len() - SECTION_LINES * 2;
        let kept = format!(
            "{head}\n[... {omitted_lines} lines omitted ({} lines total) ...]\n{tail}",
            lines.len()
        );
        // Byte của phần giữa bị bỏ (không tính dòng marker tự thêm).
        let omitted = trimmed.len().saturating_sub(head.len() + tail.len() + 2);
        (kept, omitted)
    };
    let capped = windagent_tools_exec::output::head_tail(&kept, SECTION_LIMIT);
    let omitted = omitted + kept.len().saturating_sub(capped.len());
    (capped, omitted as u64)
}

fn clip(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((cut, _)) => format!(
            "{}… [truncated; {} chars total]",
            &text[..cut],
            text.chars().count()
        ),
        None => text.to_string(),
    }
}

/// Một lần chạy đã lấy xong ở tầng delegate.
struct ProbeRun {
    exit_code: Option<i64>,
    full_text: String,
    total_bytes: u64,
    omitted_bytes: u64,
    /// Lệnh không thực thi được ở tầng exec (không có summary: spawn/Vm
    /// từ chối...); verdict khi đó không bao giờ là pass.
    exec_error: Option<String>,
}

/// Chạy một lệnh đã bọc qua `RunCommand`. `Err` là outcome hủy phải trả
/// nguyên cho model.
async fn run_one(
    ctx: &ToolContext,
    command: &str,
    timeout_s: u64,
) -> Result<ProbeRun, ToolOutcome> {
    let delegated = RunCommand
        .execute(ctx, json!({"command": command, "timeout_s": timeout_s}))
        .await;
    if delegated.cancelled {
        return Err(delegated);
    }
    let Some(summary) = delegated.summary.clone() else {
        return Ok(ProbeRun {
            exit_code: None,
            full_text: delegated.text.clone(),
            total_bytes: 0,
            omitted_bytes: 0,
            exec_error: Some(delegated.text.clone()),
        });
    };
    let artifact = delegated
        .content_ref
        .clone()
        .or_else(|| summary.artifact.clone());
    let full_text = artifact
        .as_ref()
        .and_then(|reference| cas_text(ctx, reference))
        .unwrap_or_else(|| delegated.text.clone());
    Ok(ProbeRun {
        exit_code: summary.exit_code,
        full_text,
        total_bytes: summary.total_bytes,
        omitted_bytes: summary.omitted_bytes,
        exec_error: None,
    })
}

/// Đọc text đầy đủ đã spill trong CAS (đã bỏ ANSI); `None` khi không có
/// ref/hỏng/đọc lỗi — caller rơi về text đã định hình của delegate.
fn cas_text(ctx: &ToolContext, reference: &ContentRef) -> Option<String> {
    let hash = Sha256Hex::parse(reference.as_str()).ok()?;
    let bytes = ctx.workspace.objects().get(&hash).ok()?;
    Some(windagent_tools_exec::output::strip_ansi(&String::from_utf8_lossy(&bytes)).into_owned())
}

fn outcome_full_text(ctx: &ToolContext, outcome: &ToolOutcome) -> String {
    let artifact = outcome
        .content_ref
        .clone()
        .or_else(|| outcome.summary.as_ref().and_then(|s| s.artifact.clone()));
    artifact
        .as_ref()
        .and_then(|reference| cas_text(ctx, reference))
        .unwrap_or_else(|| outcome.text.clone())
}

/// Kế hoạch chạy đã chốt: probe nguyên văn, env đã parse, hai lệnh đã
/// bọc và cây đích của chúng.
struct RunPlan {
    probe: String,
    expect: ProbeExpect,
    timeout_s: u64,
    model_env: Vec<(String, String)>,
    shell: TreeShell,
    current_display: String,
    pristine_command: String,
    current_command: String,
}

fn plan_runs(ctx: &ToolContext, params: &RunProbeParams) -> Result<RunPlan, String> {
    let probe = params.probe.trim().to_string();
    validate_probe_command(&probe, ctx.vm.is_some(), ctx.workspace.display_root())?;
    let model_env = parse_env(params.env.as_deref())?;
    let shell = session_shell(ctx);
    let current_display = current_tree_display(ctx);
    let pristine_display = pristine_display(ctx);
    Ok(RunPlan {
        pristine_command: wrap_for_tree(
            shell,
            &pristine_display,
            &current_display,
            &model_env,
            &probe,
        ),
        current_command: wrap_for_tree(
            shell,
            &current_display,
            &current_display,
            &model_env,
            &probe,
        ),
        probe,
        expect: params.expect,
        timeout_s: effective_timeout(params),
        model_env,
        shell,
        current_display,
    })
}

/// Shell của phiên theo cách bọc lệnh: VM luôn POSIX sh, host theo
/// shell mặc định của `run_command` (Git Bash hoặc PowerShell).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TreeShell {
    Posix,
    Pwsh,
}

pub(crate) fn session_shell(ctx: &ToolContext) -> TreeShell {
    if ctx.vm.is_some() || windagent_exec::default_shell() == windagent_exec::Shell::Bash {
        TreeShell::Posix
    } else {
        TreeShell::Pwsh
    }
}

/// Đường dẫn cây hiện tại theo cách shell nhìn thấy.
pub(crate) fn current_tree_display(ctx: &ToolContext) -> String {
    if ctx.vm.is_some() {
        "/tmp/work".to_string()
    } else {
        display_host_path(ctx.workspace.display_root())
    }
}

/// Đường dẫn cây pristine sẽ có (chưa tạo) theo cách shell nhìn thấy;
/// dùng cho `actions()` trước khi `ensure_pristine` dựng thư mục.
fn pristine_display(ctx: &ToolContext) -> String {
    if ctx.vm.is_some() {
        GUEST_PRISTINE_DIR.to_string()
    } else {
        display_host_path(&host_pristine_dir(
            ctx.workspace.profile().root(),
            ctx.workspace.id().as_str(),
        ))
    }
}

fn display_host_path(path: &Path) -> String {
    windagent_platform::fs::final_path_display(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

/// Bọc `command` để chạy trong cây `tree_display` với env tự động theo
/// cây (PYTHONPATH/NODE_PATH trỏ vào cây đang chạy, CARGO_TARGET_DIR
/// dùng chung ở cây hiện tại, không ghi bytecode vào cây) rồi tới env
/// model khai (ghi đè env tự động). Probe được giữ nguyên văn thành
/// segment cuối sau `cd … &&` / `Set-Location …;` để ledger khớp hàng.
pub(crate) fn wrap_for_tree(
    shell: TreeShell,
    tree_display: &str,
    current_display: &str,
    model_env: &[(String, String)],
    command: &str,
) -> String {
    let auto_env: Vec<(String, String)> = vec![
        ("PYTHONPATH".to_string(), tree_display.to_string()),
        (
            "NODE_PATH".to_string(),
            format!(
                "{}/node_modules",
                tree_display.trim_end_matches(['/', '\\'])
            ),
        ),
        (
            "CARGO_TARGET_DIR".to_string(),
            format!("{}/target", current_display.trim_end_matches(['/', '\\'])),
        ),
        ("PYTHONDONTWRITEBYTECODE".to_string(), "1".to_string()),
    ];
    match shell {
        TreeShell::Posix => {
            let posix = |value: &str| value.replace('\\', "/");
            let export = |pairs: &[(String, String)]| {
                format!(
                    "export {}",
                    pairs
                        .iter()
                        .map(|(key, value)| format!("{}={}", key, shell_quote_posix(&posix(value))))
                        .collect::<Vec<_>>()
                        .join(" ")
                )
            };
            let mut segments = vec![export(&auto_env)];
            if !model_env.is_empty() {
                segments.push(export(model_env));
            }
            segments.push(format!(
                "cd {} && {}",
                shell_quote_posix(&posix(tree_display)),
                command
            ));
            segments.join("; ")
        }
        TreeShell::Pwsh => {
            let mut segments: Vec<String> = auto_env
                .iter()
                .chain(model_env.iter())
                .map(|(key, value)| format!("$env:{key}={}", shell_quote_pwsh(value)))
                .collect();
            segments.push(format!(
                "Set-Location -LiteralPath {}; {}",
                shell_quote_pwsh(tree_display),
                command
            ));
            segments.join("; ")
        }
    }
}

fn shell_quote_posix(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn shell_quote_pwsh(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// Parse env `"K=V;K=V"`; khóa trùng lấy giá trị cuối. Lỗi nêu đúng
/// định dạng cần gửi lại.
fn parse_env(value: Option<&str>) -> Result<Vec<(String, String)>, String> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    if value.contains('\0') || value.contains(['\n', '\r']) {
        return Err(
            "`env` must be \"K=V;K=V\" on one line without control characters; fix env and call run_probe again."
                .to_string(),
        );
    }
    let mut out: Vec<(String, String)> = Vec::new();
    for entry in value.split(';') {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        let Some((key, val)) = entry.split_once('=') else {
            return Err(format!(
                "`env` entry `{entry}` is not K=V; pass env as \"K=V;K=V\" (semicolon-separated) and call run_probe again."
            ));
        };
        let key = key.trim();
        let valid_key = !key.is_empty()
            && key
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
            && key
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_');
        if !valid_key {
            return Err(format!(
                "`env` key `{key}` is invalid; keys must match [A-Za-z_][A-Za-z0-9_]*. Fix env and call run_probe again."
            ));
        }
        let val = val.trim().to_string();
        if let Some(existing) = out.iter_mut().find(|(k, _)| k == key) {
            existing.1 = val;
        } else {
            out.push((key.to_string(), val));
        }
    }
    Ok(out)
}

/// Kiểm tra probe trước khi chạy: rỗng/NUL/newline bị từ chối; mọi
/// token đường dẫn tuyệt đối (kể cả sau `K=` và đích redirect) phải
/// nằm dưới `/tmp`, `/var/tmp` (VM) hoặc workspace (và thư mục tạm hệ
/// điều hành trên host); thành phần `..`, `~/`, `$VAR/` và đường trong
/// cây pristine đều bị từ chối với hành động sửa cụ thể.
pub(crate) fn validate_probe_command(
    probe: &str,
    in_vm: bool,
    workspace_root: &Path,
) -> Result<(), String> {
    let probe = probe.trim();
    if probe.is_empty() {
        return Err(
            "`probe` is empty: pass a script path under /tmp (VM) or inside the workspace (host), or the exact shell command to run on both trees."
                .to_string(),
        );
    }
    if probe.contains('\0') {
        return Err(
            "`probe` contains a NUL byte: write the probe as a single-line command or a script file and call run_probe again."
                .to_string(),
        );
    }
    if probe.contains(['\n', '\r']) {
        return Err(
            "`probe` must be a single line: write multi-line scripts to a file under /tmp (VM) or inside the workspace (host) and pass e.g. `python3 /tmp/probe.py`."
                .to_string(),
        );
    }
    let roots = allowed_roots_text(in_vm, workspace_root);
    for token in shell_tokens(probe) {
        let Some(candidate) = path_candidate(&token) else {
            continue;
        };
        if candidate.contains("://") {
            continue;
        }
        let normalized = candidate.replace('\\', "/");
        let segments: Vec<&str> = normalized.split('/').collect();
        if segments.contains(&"..") {
            return Err(format!(
                "probe path `{candidate}` contains `..`: run_probe accepts only paths under the allowed roots ({roots}) without traversal. Rewrite the probe path under /tmp (VM) or inside the workspace and call run_probe again."
            ));
        }
        if normalized == "~" || normalized.starts_with("~/") {
            return Err(format!(
                "probe path `{candidate}` uses `~`: run_probe accepts only paths under the allowed roots ({roots}). Use an explicit allowed path and call run_probe again."
            ));
        }
        if normalized.starts_with('$') && normalized.contains('/') {
            return Err(format!(
                "probe path `{candidate}` starts with a variable: run_probe cannot verify it stays under the allowed roots ({roots}). Use an explicit allowed path and call run_probe again."
            ));
        }
        if !is_absolute_candidate(&normalized) {
            continue;
        }
        if in_vm
            && (normalized == GUEST_PRISTINE_DIR
                || normalized.starts_with(&format!("{GUEST_PRISTINE_DIR}/")))
        {
            return Err(format!(
                "probe path `{candidate}` is inside the pristine tree ({GUEST_PRISTINE_DIR}): the pristine tree is read-only for probes. Move the probe script to /tmp (outside the pristine tree) and call run_probe again."
            ));
        }
        if !is_allowed_absolute(&normalized, in_vm, workspace_root) {
            return Err(format!(
                "probe path `{candidate}` is outside the allowed roots ({roots}): move the probe script under /tmp or /var/tmp (VM) or inside the workspace (host), then call run_probe again."
            ));
        }
    }
    Ok(())
}

fn allowed_roots_text(in_vm: bool, workspace_root: &Path) -> String {
    if in_vm {
        "/tmp, /var/tmp, /tmp/work".to_string()
    } else {
        format!(
            "{}, system temp dir",
            workspace_root.to_string_lossy().replace('\\', "/")
        )
    }
}

/// Token ứng viên đường dẫn của một token shell: chính token đó, hoặc
/// phần phải của `K=<path>` khi khóa là tên biến hợp lệ. Bỏ qua token
/// bắt đầu bằng `-` (flag) trừ dạng `--flag=<path>` cũng không kiểm.
fn path_candidate(token: &str) -> Option<String> {
    let token = token.trim().trim_matches(['\'', '"']);
    if token.is_empty() || token.starts_with('-') {
        return None;
    }
    if let Some((key, value)) = token.split_once('=')
        && !key.is_empty()
        && key
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        && (value.starts_with('/')
            || value.starts_with("~")
            || value.as_bytes().get(1) == Some(&b':'))
    {
        return Some(value.trim_matches(['\'', '"']).to_string());
    }
    Some(token.to_string())
}

fn is_absolute_candidate(normalized: &str) -> bool {
    normalized.starts_with('/')
        || normalized.as_bytes().get(1) == Some(&b':')
            && matches!(normalized.as_bytes().get(2), Some(b'/') | None)
}

fn is_allowed_absolute(normalized: &str, in_vm: bool, workspace_root: &Path) -> bool {
    let lower = normalized.to_ascii_lowercase();
    if in_vm {
        return lower.starts_with("/tmp/")
            || lower.starts_with("/var/tmp/")
            || lower == "/tmp/work"
            || lower.starts_with("/tmp/work/");
    }
    let mut roots: Vec<String> = vec![
        workspace_root
            .to_string_lossy()
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_ascii_lowercase(),
    ];
    if let Some(temp) = std::env::temp_dir().to_str() {
        roots.push(
            temp.replace('\\', "/")
                .trim_end_matches('/')
                .to_ascii_lowercase(),
        );
    }
    //display_root có thể mang tiền tố verbatim \\?\; bỏ để khớp token model.
    let lower = lower.strip_prefix(r"\\?\").unwrap_or(&lower).to_string();
    roots.iter().any(|root| {
        let root = root.strip_prefix(r"\\?\").unwrap_or(root);
        lower == root || lower.starts_with(&format!("{root}/"))
    })
}

/// Tách token shell thô: tôn trọng nháy đơn/kép và escape `\` ngoài
/// nháy đơn; toán tử `;|&<>` là dấu phân cách (đích redirect vẫn là
/// token và được kiểm như mọi đường dẫn khác).
fn shell_tokens(command: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut single = false;
    let mut double = false;
    let mut escaped = false;
    let flush = |current: &mut String, tokens: &mut Vec<String>| {
        if !current.is_empty() {
            tokens.push(std::mem::take(current));
        }
    };
    let mut chars = command.chars().peekable();
    while let Some(ch) = chars.next() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && !single {
            // Chỉ coi là escape trước khoảng trắng/dấu câu shell; trước
            // ký tự thường thì giữ nguyên để đường Windows `..\x.py`
            // và `C:\repo\x.py` không bị nuốt mất dấu `\`.
            let escapes = matches!(chars.peek(), Some(next) if next.is_whitespace() || matches!(next, '\'' | '"' | ';' | '|' | '&' | '<' | '>'));
            if escapes {
                escaped = true;
            } else {
                current.push('\\');
            }
            continue;
        }
        if ch == '\'' && !double {
            single = !single;
            continue;
        }
        if ch == '"' && !single {
            double = !double;
            continue;
        }
        if !single && !double && (ch.is_whitespace() || matches!(ch, ';' | '|' | '&' | '<' | '>')) {
            flush(&mut current, &mut tokens);
            continue;
        }
        current.push(ch);
    }
    flush(&mut current, &mut tokens);
    tokens
}

/// Dựng (hoặc tái dùng) cây pristine của phiên.
///
/// VM: `/opt/windagent/pristine` phải đã có từ setup snapshot (P3.6);
/// vắng thì báo tường minh, không tự tạo trong guest. Host: worktree
/// detached tại commit gốc dưới `<profile>/pristine/<workspace>` —
/// đã có và sạch thì dùng lại nguyên vẹn (không ghi gì vào cây),
/// bẩn/HEAD lệch thì dựng lại mới.
pub async fn ensure_pristine(ctx: &ToolContext) -> Result<PristineTree, EnsurePristineError> {
    if ctx.cancel.is_cancelled() {
        return Err(EnsurePristineError::Cancelled(ToolOutcome::cancelled()));
    }
    if ctx.vm.is_some() {
        return ensure_vm_pristine(ctx).await;
    }
    let root = ctx.workspace.display_root().to_path_buf();
    let profile_root = ctx.workspace.profile().root().to_path_buf();
    let workspace_id = ctx.workspace.id().as_str().to_string();
    let joined = tokio::task::spawn_blocking(move || {
        ensure_host_pristine_sync(&root, &profile_root, &workspace_id)
    })
    .await;
    if ctx.cancel.is_cancelled() {
        return Err(EnsurePristineError::Cancelled(ToolOutcome::cancelled()));
    }
    match joined {
        Ok(Ok(tree)) => Ok(tree),
        Ok(Err(message)) => Err(EnsurePristineError::Absent(message)),
        Err(error) => Err(EnsurePristineError::Absent(format!(
            "no pristine checkout is available: host worktree task failed ({error}). Check that git works in this workspace, then call run_probe again."
        ))),
    }
}

async fn ensure_vm_pristine(ctx: &ToolContext) -> Result<PristineTree, EnsurePristineError> {
    let probe = format!(
        "if [ -d {GUEST_PRISTINE_DIR} ]; then echo {PRISTINE_MARKER}; cat {GUEST_BASE_COMMIT_FILE} 2>/dev/null; fi"
    );
    let delegated = RunCommand
        .execute(ctx, json!({"command": probe, "timeout_s": 30}))
        .await;
    if delegated.cancelled {
        return Err(EnsurePristineError::Cancelled(delegated));
    }
    let text = outcome_full_text(ctx, &delegated);
    if !text.contains(PRISTINE_MARKER) {
        return Err(EnsurePristineError::Absent(format!(
            "no pristine checkout in this VM: {GUEST_PRISTINE_DIR} does not exist (the setup snapshot did not create it). Re-run setup so the snapshot creates the pristine tree, or use a host git workspace where run_probe creates a detached worktree automatically."
        )));
    }
    let base_commit = text
        .lines()
        .map(str::trim)
        .find(|line| is_hex_commit(line))
        .map(str::to_string);
    Ok(PristineTree::Vm { base_commit })
}

fn is_hex_commit(value: &str) -> bool {
    (7..=64).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn safe_workspace_segment(workspace_id: &str) -> String {
    let safe: String = workspace_id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if safe.is_empty() {
        "workspace".to_string()
    } else {
        safe
    }
}

/// Thư mục pristine trên host của một workspace:
/// `<profile>/pristine/<workspace_id>` (id đã khử ký tự lạ).
#[must_use]
pub fn host_pristine_dir(profile_root: &Path, workspace_id: &str) -> PathBuf {
    profile_root
        .join("pristine")
        .join(safe_workspace_segment(workspace_id))
}

/// Marker commit gốc riêng của một workspace trên host:
/// `<profile>/pristine/<workspace_id>.base-commit`. Marker toàn cục
/// `<profile>/base-commit` vẫn được ghi để khớp hợp đồng chung, nhưng
/// khi một profile phục vụ nhiều workspace thì marker riêng này thắng
/// để hai phiên xen kẽ không lấy nhầm commit gốc của nhau.
#[must_use]
pub fn host_workspace_base_commit_path(profile_root: &Path, workspace_id: &str) -> PathBuf {
    profile_root.join("pristine").join(format!(
        "{}.base-commit",
        safe_workspace_segment(workspace_id)
    ))
}

/// Marker commit gốc trên host: `<profile>/base-commit` (một dòng).
#[must_use]
pub fn host_base_commit_path(profile_root: &Path) -> PathBuf {
    profile_root.join("base-commit")
}

fn ensure_host_pristine_sync(
    root: &Path,
    profile_root: &Path,
    workspace_id: &str,
) -> Result<PristineTree, String> {
    let absent = |detail: String| {
        format!(
            "no pristine checkout is available on the host: {detail} run_probe needs a git checkout with at least one commit; initialise git and commit the base code (or write the base commit to {}), then call run_probe again.",
            host_base_commit_path(profile_root).display()
        )
    };
    if git_ok(root, &["rev-parse", "--is-inside-work-tree"]).is_err() {
        return Err(absent(format!(
            "{} is not inside a git work tree.",
            root.display()
        )));
    }
    let base = resolve_base_commit(root, profile_root, workspace_id).ok_or_else(|| {
        absent("no base commit could be resolved (looked for a valid marker file, the `swe-base` tag, then HEAD).".to_string())
    })?;
    let pristine_dir = host_pristine_dir(profile_root, workspace_id);
    if pristine_dir.exists() {
        let head_ok = git_ok(&pristine_dir, &["rev-parse", "HEAD"])
            .map(|head| head.trim() == base)
            .unwrap_or(false);
        let dirty = git_ok(&pristine_dir, &["status", "--porcelain"])
            .map(|status| !status.trim().is_empty())
            .unwrap_or(true);
        if head_ok && !dirty {
            let _ = write_base_markers(profile_root, workspace_id, &base);
            return Ok(PristineTree::Host {
                path: pristine_dir,
                base_commit: base,
            });
        }
        // Cũ/lệch/bẩn (kể cả do probe trước ghi vào): dựng lại mới,
        // không bao giờ sửa nội dung một cây đang dùng.
        let _ = git_ok(
            root,
            &[
                "worktree",
                "remove",
                "--force",
                &pristine_dir.to_string_lossy(),
            ],
        );
        let _ = std::fs::remove_dir_all(&pristine_dir);
    }
    if let Some(parent) = pristine_dir.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            absent(format!(
                "cannot create the pristine parent dir {}: {error}",
                parent.display()
            ))
        })?;
    }
    git_ok(
        root,
        &[
            "worktree",
            "add",
            "--detach",
            &pristine_dir.to_string_lossy(),
            &base,
        ],
    )
    .map_err(|detail| {
        absent(format!(
            "`git worktree add --detach {} {base}` failed: {}",
            pristine_dir.display(),
            clip(&detail.replace('\n', " "), 300)
        ))
    })?;
    let head = git_ok(&pristine_dir, &["rev-parse", "HEAD"]).unwrap_or_default();
    if head.trim() != base {
        let _ = git_ok(
            root,
            &[
                "worktree",
                "remove",
                "--force",
                &pristine_dir.to_string_lossy(),
            ],
        );
        let _ = std::fs::remove_dir_all(&pristine_dir);
        return Err(absent(format!(
            "the pristine worktree at {} is not at base commit {base}.",
            pristine_dir.display()
        )));
    }
    let _ = write_base_markers(profile_root, workspace_id, &base);
    Ok(PristineTree::Host {
        path: pristine_dir,
        base_commit: base,
    })
}

/// Commit gốc theo thứ tự: marker riêng của workspace
/// (`<profile>/pristine/<id>.base-commit`), tag `swe-base`, marker
/// toàn cục `<profile>/base-commit`, cuối cùng là `HEAD` hiện tại.
/// Mọi marker chỉ được dùng khi commit đó tồn tại trong repo này.
fn resolve_base_commit(root: &Path, profile_root: &Path, workspace_id: &str) -> Option<String> {
    let marker_sha = |path: &Path| -> Option<String> {
        let raw = std::fs::read_to_string(path).ok()?;
        let candidate = raw
            .lines()
            .next()
            .map(str::trim)
            .filter(|l| !l.is_empty())?;
        if !is_hex_commit(candidate) {
            return None;
        }
        let sha = git_ok(
            root,
            &[
                "rev-parse",
                "--verify",
                "-q",
                &format!("{candidate}^{{commit}}"),
            ],
        )
        .ok()?;
        let sha = sha.trim().to_string();
        (!sha.is_empty()).then_some(sha)
    };
    if let Some(sha) = marker_sha(&host_workspace_base_commit_path(profile_root, workspace_id)) {
        return Some(sha);
    }
    if let Ok(sha) = git_ok(root, &["rev-parse", "--verify", "-q", "swe-base^{commit}"]) {
        let sha = sha.trim().to_string();
        if is_hex_commit(&sha) {
            return Some(sha);
        }
    }
    if let Some(sha) = marker_sha(&host_base_commit_path(profile_root)) {
        return Some(sha);
    }
    for rev in ["HEAD"] {
        if let Ok(sha) = git_ok(root, &["rev-parse", "--verify", "-q", rev]) {
            let sha = sha.trim().to_string();
            if is_hex_commit(&sha) {
                return Some(sha);
            }
        }
    }
    None
}

fn write_base_markers(profile_root: &Path, workspace_id: &str, base: &str) -> std::io::Result<()> {
    // Marker riêng của workspace là nguồn chính; marker toàn cục
    // `<profile>/base-commit` ghi thêm cho hợp đồng dùng chung. Ghi
    // marker riêng trước để lỗi thư mục lộ ra ngay.
    for path in [
        host_workspace_base_commit_path(profile_root, workspace_id),
        host_base_commit_path(profile_root),
    ] {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, format!("{base}\n"))?;
    }
    Ok(())
}

/// Chạy `git <args>` đồng bộ tại `root`; lỗi kèm stderr đã cắt một dòng.
fn git_ok(root: &Path, args: &[&str]) -> Result<String, String> {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .map_err(|error| format!("cannot run git: {error}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let detail = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout)
        );
        Err(clip(detail.trim(), 500))
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use windagent_toolset::BuiltinTools as _;

    use futures_util::future::BoxFuture;
    use serde_json::json;
    use tempfile::TempDir;
    use tokio_util::sync::CancellationToken;
    use windagent_disk::ProfileRoot;
    use windagent_session_api::log::SessionKind;
    use windagent_types::{ModelId, ModelRef, ProviderId, ToolCallId, TurnId};
    use windagent_workspace::registry::WorkspaceRegistry;

    use super::*;
    use windagent_agent::session::{Session, SessionParams};
    use windagent_agent_api::tool::ToolRegistry;
    use windagent_agent_api::vm_exec::{VmExec, VmExecOutcome, VmExecRequest};

    /// Fake VM: marker pristine trả theo `pristine_present`, lệnh chứa
    /// thư mục pristine trả canned pristine, còn lại là canned hiện tại.
    struct RecordingGuest {
        commands: Arc<Mutex<Vec<String>>>,
        current: (i32, String),
        pristine: (i32, String),
        pristine_present: bool,
    }

    impl RecordingGuest {
        fn outcome(exit_code: i32, stdout: &str) -> VmExecOutcome {
            VmExecOutcome {
                exit_code: Some(exit_code),
                stdout: stdout.as_bytes().to_vec(),
                stderr: Vec::new(),
                truncated: false,
                timed_out: false,
                cancelled: false,
                user_cancelled: false,
                rejected: false,
                duration: std::time::Duration::ZERO,
                sync_note: None,
            }
        }
    }

    impl VmExec for RecordingGuest {
        fn exec<'a>(
            &'a self,
            request: VmExecRequest,
            _: CancellationToken,
        ) -> BoxFuture<'a, Result<VmExecOutcome, String>> {
            let command = request.command.clone();
            self.commands
                .lock()
                .expect("commands lock")
                .push(command.clone());
            let (exit_code, stdout) = if command.contains(PRISTINE_MARKER) {
                (
                    i32::from(!self.pristine_present),
                    if self.pristine_present {
                        format!("{PRISTINE_MARKER}\n0123456789abcdef0123456789abcdef01234567\n")
                    } else {
                        String::new()
                    },
                )
            } else if command.contains(GUEST_PRISTINE_DIR) {
                (self.pristine.0, self.pristine.1.clone())
            } else {
                (self.current.0, self.current.1.clone())
            };
            Box::pin(async move { Ok(Self::outcome(exit_code, &stdout)) })
        }

        fn guest_cwd(&self, _: &Path) -> String {
            "/tmp/work".to_string()
        }
    }

    fn test_workspace(
        files: &[(&str, &str)],
    ) -> (TempDir, Arc<dyn windagent_workspace_api::Workspace>) {
        let dir = tempfile::tempdir().expect("temp dir");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        for (relative, body) in files {
            let path = repo.join(relative);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(&path, body).expect("write fixture");
        }
        let profile = ProfileRoot::new(dir.path().join("profile"));
        let registry = WorkspaceRegistry::new(profile);
        let workspace = registry.open(&repo).expect("open workspace");
        (dir, workspace)
    }

    async fn test_session(
        workspace: Arc<dyn windagent_workspace_api::Workspace>,
        log_path: PathBuf,
    ) -> Arc<Session> {
        Session::create(SessionParams {
            services: windagent_agent_testkit::services(),
            workspace,
            model_ref: ModelRef {
                provider_id: ProviderId::from("mock"),
                model_id: ModelId::from("mock-1"),
            },
            title: Some("test".to_string()),
            kind: SessionKind::Main,
            parent_session_id: None,
            sink: Arc::new(windagent_agent_api::sink::MemorySink::new()),
            workspace_sink: Arc::new(windagent_agent_api::sink::MemoryWorkspaceSink::new()),
            log_path: Some(log_path),
            log_dir: None,
            record_workspace_id: None,
            context_window: Some(128_000),
            max_steps: None,
            summary_model: None,
            mode: Some(windagent_session_api::SessionMode::Autonomous),
            context: None,
        })
        .await
        .expect("create session")
    }

    fn tool_context(
        session: Arc<Session>,
        workspace: Arc<dyn windagent_workspace_api::Workspace>,
        vm: Option<Arc<dyn VmExec>>,
    ) -> ToolContext {
        ToolContext {
            session,
            workspace,
            turn_id: TurnId::new("turn-1".to_string()),
            tool_call_id: ToolCallId::from("call-1"),
            cancel: CancellationToken::new(),
            outside_approved: None,
            secret_approved: false,
            network_approved: false,
            bash_job_only_approved: false,
            vm,
        }
    }

    fn guest(
        pristine: (i32, &str),
        current: (i32, &str),
    ) -> (Arc<Mutex<Vec<String>>>, RecordingGuest) {
        let commands = Arc::new(Mutex::new(Vec::new()));
        (
            Arc::clone(&commands),
            RecordingGuest {
                commands,
                current: (current.0, current.1.to_string()),
                pristine: (pristine.0, pristine.1.to_string()),
                pristine_present: true,
            },
        )
    }

    #[test]
    fn verdict_matrix() {
        let red = Some(1);
        let green = Some(0);
        let unknown: Option<i64> = None;
        // (kỳ vọng, pristine, current, verdict, đạt?)
        let cases = [
            (
                ProbeExpect::RedThenGreen,
                red,
                green,
                ProbeVerdict::RedThenGreen,
                true,
            ),
            (
                ProbeExpect::RedThenGreen,
                green,
                green,
                ProbeVerdict::NotRedOnPristine,
                false,
            ),
            (
                ProbeExpect::RedThenGreen,
                green,
                red,
                ProbeVerdict::NotRedOnPristine,
                false,
            ),
            (
                ProbeExpect::RedThenGreen,
                red,
                red,
                ProbeVerdict::StillRed,
                false,
            ),
            (
                ProbeExpect::Red,
                red,
                red,
                ProbeVerdict::RedOnPristine,
                true,
            ),
            (
                ProbeExpect::Red,
                red,
                green,
                ProbeVerdict::UnexpectedGreen,
                false,
            ),
            (
                ProbeExpect::Red,
                green,
                red,
                ProbeVerdict::NotRedOnPristine,
                false,
            ),
            (
                ProbeExpect::Red,
                green,
                green,
                ProbeVerdict::NotRedOnPristine,
                false,
            ),
            (
                ProbeExpect::Green,
                green,
                green,
                ProbeVerdict::GreenOnBoth,
                true,
            ),
            (
                ProbeExpect::Green,
                red,
                green,
                ProbeVerdict::NotGreenOnPristine,
                false,
            ),
            (
                ProbeExpect::Green,
                green,
                red,
                ProbeVerdict::NotGreenOnCurrent,
                false,
            ),
            (
                ProbeExpect::Green,
                red,
                red,
                ProbeVerdict::NotGreenOnCurrent,
                false,
            ),
        ];
        for (expect, pristine, current, wanted, passes) in cases {
            let verdict = verdict_for(expect, pristine, current);
            assert_eq!(
                verdict, wanted,
                "expect={expect:?} pristine={pristine:?} current={current:?}"
            );
            assert_eq!(verdict.passes(), passes, "{verdict:?}");
        }
        // Exit không rõ (timeout) không bao giờ đạt, mọi kỳ vọng.
        for expect in [
            ProbeExpect::RedThenGreen,
            ProbeExpect::Red,
            ProbeExpect::Green,
        ] {
            assert_eq!(
                verdict_for(expect, unknown, green),
                ProbeVerdict::Inconclusive
            );
            assert_eq!(
                verdict_for(expect, red, unknown),
                ProbeVerdict::Inconclusive
            );
            assert!(!verdict_for(expect, unknown, unknown).passes());
        }
        // Exit hiệu lực: 0 chỉ khi đạt và current xanh.
        assert_eq!(effective_exit(ProbeVerdict::RedThenGreen, green), 0);
        assert_eq!(effective_exit(ProbeVerdict::GreenOnBoth, green), 0);
        assert_eq!(effective_exit(ProbeVerdict::NotRedOnPristine, green), 1);
        assert_eq!(effective_exit(ProbeVerdict::StillRed, Some(3)), 3);
        assert_eq!(effective_exit(ProbeVerdict::RedOnPristine, red), 1);
        assert_eq!(effective_exit(ProbeVerdict::Inconclusive, unknown), 1);
    }

    #[test]
    fn rejects_probe_outside_allowed_roots() {
        let workspace_root = Path::new("D:/repo");
        // VM: script dưới /tmp, /var/tmp, /tmp/work và lệnh tương đối đều hợp.
        for probe in [
            "python3 /tmp/probe_r1.py",
            "python3 /var/tmp/probe.sh",
            "python3 /tmp/work/tests/probe.py",
            "pytest tests/test_x.py -k alpha",
            "./probe.py",
            "FOO=1 python3 /tmp/probe.py && echo ok > /tmp/out.txt",
        ] {
            validate_probe_command(probe, true, workspace_root)
                .unwrap_or_else(|e| panic!("VM phải chấp nhận `{probe}`: {e}"));
        }
        for probe in [
            "python3 /etc/passwd.py",
            "python3 /opt/windagent/pristine/probe.py",
            "python3 ../outside.py",
            "python3 ~/probe.py",
            "python3 $HOME/probe.py",
            "cat /usr/bin/tool",
            "python3 /tmp/../etc/passwd.py",
            "",
        ] {
            let error = validate_probe_command(probe, true, workspace_root)
                .expect_err(&format!("VM phải từ chối `{probe}`"));
            assert!(
                error.contains("allowed roots")
                    || error.contains("empty")
                    || error.contains("pristine tree")
                    || error.contains("`..`"),
                "{probe}: {error}"
            );
        }
        // Host: trong workspace và thư mục tạm hệ thống hợp; ngoài thì không.
        validate_probe_command("python3 D:/repo/probes/p.py", false, workspace_root)
            .expect("host chấp nhận probe trong workspace");
        validate_probe_command("pytest tests/test_x.py", false, workspace_root)
            .expect("host chấp nhận lệnh tương đối");
        for probe in [
            "python3 C:/Windows/evil.py",
            "python3 D:/other/p.py",
            "..\\evil.py",
        ] {
            let error = validate_probe_command(probe, false, workspace_root)
                .expect_err(&format!("host phải từ chối `{probe}`"));
            assert!(
                error.contains("allowed roots") || error.contains("`..`"),
                "{probe}: {error}"
            );
        }
        // NUL/newline bị từ chối trước mọi kiểm tra đường dẫn.
        assert!(validate_probe_command("python3 /tmp/a.py\u{0}", true, workspace_root).is_err());
        assert!(
            validate_probe_command("python3 /tmp/a.py\necho hi", true, workspace_root).is_err()
        );
    }

    #[tokio::test]
    async fn execute_rejects_outside_root_without_running_anything() {
        let (dir, workspace) = test_workspace(&[("pyproject.toml", "[project]\n")]);
        let session = test_session(Arc::clone(&workspace), dir.path().join("session.jsonl")).await;
        let (commands, guest_backend) = guest((1, "red\n"), (0, "green\n"));
        let guest_backend = Arc::new(guest_backend);
        let ctx = tool_context(
            Arc::clone(&session),
            Arc::clone(&workspace),
            Some(guest_backend),
        );
        let outcome = RunProbe
            .execute(&ctx, json!({"probe": "python3 /etc/evil.py"}))
            .await;
        assert!(outcome.is_error, "{}", outcome.text);
        assert!(outcome.text.contains("allowed roots"), "{}", outcome.text);
        assert!(
            commands.lock().expect("commands").is_empty(),
            "probe ngoài gốc không được chạy lệnh nào"
        );
    }

    #[test]
    fn wraps_probe_per_tree_and_keeps_it_verbatim() {
        let model_env = vec![
            ("PYTHONPATH".to_string(), "/custom/lib".to_string()),
            ("MODE".to_string(), "fast".to_string()),
        ];
        let posix = wrap_for_tree(
            TreeShell::Posix,
            "/opt/windagent/pristine",
            "/tmp/work",
            &model_env,
            "python3 /tmp/probe_r1.py",
        );
        assert!(
            posix.contains("export PYTHONPATH='/opt/windagent/pristine'"),
            "{posix}"
        );
        assert!(
            posix.contains("NODE_PATH='/opt/windagent/pristine/node_modules'"),
            "{posix}"
        );
        assert!(
            posix.contains("CARGO_TARGET_DIR='/tmp/work/target'"),
            "{posix}"
        );
        assert!(posix.contains("PYTHONDONTWRITEBYTECODE='1'"), "{posix}");
        // Env model khai đứng sau env tự động nên ghi đè được.
        let auto_at = posix
            .find("PYTHONPATH='/opt/windagent/pristine'")
            .expect("auto");
        let model_at = posix.find("PYTHONPATH='/custom/lib'").expect("model");
        assert!(auto_at < model_at, "{posix}");
        assert!(
            posix.ends_with("cd '/opt/windagent/pristine' && python3 /tmp/probe_r1.py"),
            "{posix}"
        );

        let pwsh = wrap_for_tree(
            TreeShell::Pwsh,
            r"C:\profile\pristine\ws1",
            r"C:\repo",
            &[],
            "python probes/p.py",
        );
        assert!(
            pwsh.contains("$env:PYTHONPATH='C:\\profile\\pristine\\ws1'"),
            "{pwsh}"
        );
        assert!(
            pwsh.contains("$env:CARGO_TARGET_DIR='C:\\repo/target'"),
            "{pwsh}"
        );
        assert!(
            pwsh.ends_with(
                "Set-Location -LiteralPath 'C:\\profile\\pristine\\ws1'; python probes/p.py"
            ),
            "{pwsh}"
        );
    }

    #[test]
    fn env_parsing_is_strict_and_last_wins() {
        let parsed = parse_env(Some("A=1; B=two words ;A=override;;")).expect("parse env");
        assert_eq!(
            parsed,
            vec![
                ("A".to_string(), "override".to_string()),
                ("B".to_string(), "two words".to_string()),
            ]
        );
        assert!(parse_env(None).expect("no env").is_empty());
        assert!(parse_env(Some("NOEACH")).is_err());
        assert!(parse_env(Some("9BAD=1")).is_err());
        assert!(parse_env(Some("A=1\nB=2")).is_err());
    }

    #[tokio::test]
    async fn run_probe_vm_red_then_green_lines() {
        let (dir, workspace) = test_workspace(&[("pyproject.toml", "[project]\n")]);
        let session = test_session(Arc::clone(&workspace), dir.path().join("session.jsonl")).await;
        let (commands, guest_backend) = guest((1, "AssertionError: got old\n"), (0, "probe ok\n"));
        let ctx = tool_context(
            Arc::clone(&session),
            Arc::clone(&workspace),
            Some(Arc::new(guest_backend)),
        );
        let outcome = RunProbe
            .execute(&ctx, json!({"probe": "python3 /tmp/probe_r1.py"}))
            .await;
        assert!(!outcome.is_error, "{}", outcome.text);
        let lines: Vec<&str> = outcome.text.lines().collect();
        assert_eq!(lines[0], "exit code: 0", "{}", outcome.text);
        assert_eq!(
            lines[1], "command: python3 /tmp/probe_r1.py",
            "{}",
            outcome.text
        );
        assert!(
            lines[2].starts_with("verdict: RED_THEN_GREEN (red-on-pristine/green-on-current)"),
            "{}",
            outcome.text
        );
        assert!(
            outcome
                .text
                .contains("pristine exit: 1 (tree: /opt/windagent/pristine)"),
            "{}",
            outcome.text
        );
        assert!(
            outcome.text.contains("current exit: 0 (tree: /tmp/work)"),
            "{}",
            outcome.text
        );
        assert!(
            outcome.text.contains("AssertionError: got old"),
            "{}",
            outcome.text
        );
        assert!(outcome.text.contains("probe ok"), "{}", outcome.text);
        let reference = outcome.content_ref.clone().expect("CAS ref");
        assert!(
            outcome
                .text
                .contains(&format!("ref={}", reference.as_str()))
        );
        let hash = Sha256Hex::parse(reference.as_str()).expect("hash");
        let stored = workspace.objects().get(&hash).expect("cas object");
        let stored = String::from_utf8_lossy(&stored);
        assert!(stored.contains("AssertionError: got old"), "{stored}");
        assert!(stored.contains("probe ok"), "{stored}");
        let summary = outcome.summary.expect("summary");
        assert_eq!(summary.exit_code, Some(0));
        assert_eq!(summary.target, "python3 /tmp/probe_r1.py");
        let recorded = commands.lock().expect("commands").clone();
        assert!(
            recorded.iter().any(|c| c.contains(&format!(
                "cd '{GUEST_PRISTINE_DIR}' && python3 /tmp/probe_r1.py"
            ))),
            "{recorded:?}"
        );
        assert!(
            recorded
                .iter()
                .any(|c| c.contains("PYTHONPATH='/tmp/work'")
                    && c.ends_with("python3 /tmp/probe_r1.py")),
            "{recorded:?}"
        );
    }

    #[tokio::test]
    async fn run_probe_not_red_on_pristine_is_error() {
        let (dir, workspace) = test_workspace(&[("pyproject.toml", "[project]\n")]);
        let session = test_session(Arc::clone(&workspace), dir.path().join("session.jsonl")).await;
        let (_commands, guest_backend) = guest((0, "already ok\n"), (0, "ok\n"));
        let ctx = tool_context(
            Arc::clone(&session),
            Arc::clone(&workspace),
            Some(Arc::new(guest_backend)),
        );
        let outcome = RunProbe
            .execute(&ctx, json!({"probe": "python3 /tmp/probe_r1.py"}))
            .await;
        assert!(outcome.is_error, "{}", outcome.text);
        let lines: Vec<&str> = outcome.text.lines().collect();
        assert_eq!(
            lines[0], "exit code: 1 (current exit: 0)",
            "{}",
            outcome.text
        );
        assert_eq!(
            lines[1], "command: python3 /tmp/probe_r1.py",
            "{}",
            outcome.text
        );
        assert!(
            lines[2].starts_with("verdict: NOT_RED_ON_PRISTINE"),
            "{}",
            outcome.text
        );
        assert_eq!(outcome.summary.expect("summary").exit_code, Some(1));
    }

    #[tokio::test]
    async fn run_probe_still_red_is_error_with_both_exits() {
        let (dir, workspace) = test_workspace(&[("pyproject.toml", "[project]\n")]);
        let session = test_session(Arc::clone(&workspace), dir.path().join("session.jsonl")).await;
        let (_commands, guest_backend) = guest((1, "old failure\n"), (1, "still failure\n"));
        let ctx = tool_context(
            Arc::clone(&session),
            Arc::clone(&workspace),
            Some(Arc::new(guest_backend)),
        );
        let outcome = RunProbe
            .execute(
                &ctx,
                json!({"probe": "python3 /tmp/probe_r1.py", "expect": "red_then_green"}),
            )
            .await;
        assert!(outcome.is_error, "{}", outcome.text);
        assert!(
            outcome.text.starts_with("exit code: 1\ncommand: "),
            "{}",
            outcome.text
        );
        assert!(
            outcome.text.contains("verdict: STILL_RED"),
            "{}",
            outcome.text
        );
        assert!(
            outcome.text.contains("pristine exit: 1"),
            "{}",
            outcome.text
        );
        assert!(outcome.text.contains("current exit: 1"), "{}", outcome.text);
    }

    #[tokio::test]
    async fn run_probe_without_vm_pristine_is_explicit() {
        let (dir, workspace) = test_workspace(&[("pyproject.toml", "[project]\n")]);
        let session = test_session(Arc::clone(&workspace), dir.path().join("session.jsonl")).await;
        let mut guest_backend = RecordingGuest {
            commands: Arc::new(Mutex::new(Vec::new())),
            current: (0, "ok\n".to_string()),
            pristine: (0, String::new()),
            pristine_present: false,
        };
        guest_backend.pristine_present = false;
        let ctx = tool_context(
            Arc::clone(&session),
            Arc::clone(&workspace),
            Some(Arc::new(guest_backend)),
        );
        let outcome = RunProbe
            .execute(&ctx, json!({"probe": "python3 /tmp/probe_r1.py"}))
            .await;
        assert!(outcome.is_error, "{}", outcome.text);
        let lines: Vec<&str> = outcome.text.lines().collect();
        assert_eq!(lines[0], "exit code: 1", "{}", outcome.text);
        assert_eq!(
            lines[1], "command: python3 /tmp/probe_r1.py",
            "{}",
            outcome.text
        );
        assert!(
            lines[2].starts_with("verdict: PRISTINE_UNAVAILABLE"),
            "{}",
            outcome.text
        );
        assert!(
            outcome.text.contains(GUEST_PRISTINE_DIR),
            "{}",
            outcome.text
        );
    }

    fn run_git(root: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .status()
            .expect("spawn git");
        assert!(status.success(), "git {args:?} failed: {status}");
    }

    #[tokio::test]
    async fn pristine_never_written() {
        // Repo thật trong temp dir: commit "old", cây hiện tại sửa thành
        // "new" chưa commit. Cây pristine phải giữ "old" nguyên vẹn qua
        // hai lần ensure (tạo + tái dùng không ghi gì vào cây).
        let dir = tempfile::tempdir().expect("temp dir");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(repo.join("src")).expect("src dir");
        std::fs::write(repo.join("src/mod.txt"), "old\n").expect("fixture");
        run_git(&repo, &["init", "-q"]);
        run_git(&repo, &["add", "."]);
        run_git(
            &repo,
            &[
                "-c",
                "user.name=WindAgent Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-qm",
                "base",
            ],
        );
        std::fs::write(repo.join("src/mod.txt"), "new\n").expect("edit current tree");

        let profile = ProfileRoot::new(dir.path().join("profile"));
        let workspace = WorkspaceRegistry::new(profile.clone())
            .open(&repo)
            .expect("open workspace");
        let session = test_session(workspace.clone(), dir.path().join("session.jsonl")).await;
        let ctx = tool_context(Arc::clone(&session), workspace.clone(), None);

        let tree = ensure_pristine(&ctx).await.expect("host pristine");
        let PristineTree::Host { path, base_commit } = &tree else {
            panic!("host session must produce a host tree: {tree:?}");
        };
        // Windows checkout có thể đổi LF thành CRLF; so sánh sau khi
        // chuẩn hoá để khẳng định nội dung, không khẳng định eol.
        let pristine_text = std::fs::read_to_string(path.join("src/mod.txt"))
            .expect("pristine file")
            .replace("\r\n", "\n");
        assert_eq!(pristine_text, "old\n", "pristine phải là bản commit gốc");
        assert_eq!(
            std::fs::read_to_string(repo.join("src/mod.txt"))
                .expect("current file")
                .replace("\r\n", "\n"),
            "new\n"
        );
        assert!(
            is_hex_commit(base_commit) && base_commit.len() == 40,
            "base commit đầy đủ: {base_commit}"
        );
        let pristine_before = path.clone();

        let tree_again = ensure_pristine(&ctx).await.expect("host pristine reuse");
        assert_eq!(tree_again, tree);
        assert_eq!(
            std::fs::read_to_string(path.join("src/mod.txt"))
                .expect("pristine file after reuse")
                .replace("\r\n", "\n"),
            "old\n",
            "ensure không được ghi vào cây pristine khi tái dùng"
        );
        let status = std::process::Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(&pristine_before)
            .output()
            .expect("git status pristine");
        assert!(status.status.success());
        assert!(
            String::from_utf8_lossy(&status.stdout).trim().is_empty(),
            "cây pristine phải sạch: {}",
            String::from_utf8_lossy(&status.stdout)
        );
        // Marker host đúng hợp đồng <profile>/base-commit.
        let marker = std::fs::read_to_string(host_base_commit_path(profile.root()))
            .expect("base-commit marker");
        assert_eq!(marker.trim(), base_commit.as_str());
    }

    #[test]
    fn run_probe_registered_for_autonomous_and_interactive_not_review() {
        use windagent_agent_api::tool::ToolProfile;

        let registry = ToolRegistry::m1();
        assert!(
            registry.get("run_probe").is_some(),
            "run_probe phải đăng ký mặc định"
        );
        assert!(ToolProfile::Autonomous.allows("run_probe"));
        assert!(
            registry
                .filtered(ToolProfile::Autonomous)
                .get("run_probe")
                .is_some()
        );
        assert!(
            registry
                .filtered(ToolProfile::Review)
                .get("run_probe")
                .is_none(),
            "review là read-only, không run_probe"
        );
        assert!(ToolProfile::Interactive.allows("run_probe"));
    }
}
