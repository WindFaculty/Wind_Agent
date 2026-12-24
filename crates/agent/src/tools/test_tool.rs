//! `run_tests`: chạy test của repo theo cách hẹp và trả báo cáo có cấu
//! trúc (M4 P3.3, A3 §4 Phase A3-3).
//!
//! Tool tự tổng hợp lệnh runner hẹp nhất rồi ủy quyền thực thi cho
//! `run_command` (cùng policy `Action::RunCommand` ở host, `Action::Other`
//! trong VM, cùng spill CAS + định hình output của P3.2 qua
//! `tools::exec_tool`), sau đó parse output đầy đủ trong CAS bằng
//! [`crate::tools::test_report`] và render: dòng `exit code:` hiệu lực
//! đứng đầu (0 collected là failure), dòng `command:` đã tổng hợp, dòng
//! `TESTS:`, các dòng `FAILED`, đoạn trích lỗi đầu và gợi ý `ref=` để
//! đọc bản đầy đủ bằng `read_artifact` (P1.4).
//!
//! Ledger kiểm chứng (CT-4) hiện suy thuần từ items đã persist trong
//! `verification.rs` và chỉ join các lời gọi `run_command`; việc nối
//! `run_tests` (nguồn `RunTests`) thuộc P4.3 — xem báo cáo phase.
//! `baseline: true` trừ lỗi pristine qua abstraction `PristineTree`
//! của P3.4: VM dùng `/opt/windagent/pristine` của snapshot (P3.6) khi
//! có mặt, host dùng detached worktree tại commit gốc; vắng cây thì
//! báo "baseline unavailable" tường minh thay vì đoán.

use std::collections::BTreeSet;
use std::path::Path;

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use windagent_disk::Sha256Hex;
use windagent_session_api::ToolKind;
use windagent_types::ContentRef;

use crate::tool_api::{
    DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, ToolSummary, params_schema,
};
use crate::tools::exec_tool::RunCommand;
use crate::tools::test_report::{Failure, Runner, TestReport, subtract_baseline};
use crate::verification::session_edited_paths;

/// Env tắt tool (M4 CT-10); mặc định bật, tắt khi đặt `0`/`false`/`off`/`no`.
pub const TEST_TOOL_ENV: &str = "WINDAGENT_TEST_TOOL";
/// Timeout mặc định của một lần chạy test (giây).
pub const DEFAULT_TIMEOUT_S: u64 = 600;
/// Số dòng lỗi hiển thị mặc định; trần 50.
pub const DEFAULT_MAX_FAILURES: usize = 10;
const MAX_FAILURES_CAP: usize = 50;
/// Trần số tệp test được chọn ở `scope: touched`.
const TOUCHED_CAP: usize = 20;
/// Thư mục pristine trong guest và marker kiểm tra (định nghĩa chung ở
/// `probe_tool`, P3.4; alias chỉ cho các test fake VM trong module này).
#[cfg(test)]
use crate::tools::probe_tool::{GUEST_PRISTINE_DIR, PRISTINE_MARKER};

/// Runner tường minh model truyền; `auto` suy từ repo.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RunnerChoice {
    #[default]
    Auto,
    Pytest,
    Go,
    Cargo,
    Jest,
    Vitest,
    Mocha,
    Npm,
    Make,
}

impl RunnerChoice {
    fn explicit(self) -> Option<Runner> {
        match self {
            Self::Auto => None,
            Self::Pytest => Some(Runner::Pytest),
            Self::Go => Some(Runner::Go),
            Self::Cargo => Some(Runner::Cargo),
            Self::Jest => Some(Runner::Jest),
            Self::Vitest => Some(Runner::Vitest),
            Self::Mocha => Some(Runner::Mocha),
            Self::Npm => Some(Runner::Npm),
            Self::Make => Some(Runner::Make),
        }
    }
}

/// Phạm vi chọn test.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TestScope {
    /// Theo `path` + `name` tường minh.
    #[default]
    Target,
    /// Test phủ các tệp đã sửa thành công trong phiên này.
    Touched,
    /// Toàn bộ suite (vẫn áp bộ lọc `name` nếu có).
    All,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunTestsParams {
    /// Tệp hoặc thư mục cần test (mặc định: gốc repo).
    #[serde(default)]
    pub path: Option<String>,
    /// Tên test hoặc substring truyền cho bộ lọc tên của runner.
    #[serde(default)]
    pub name: Option<String>,
    /// Runner tường minh; bỏ trống là tự nhận diện từ repo.
    #[serde(default)]
    pub runner: RunnerChoice,
    /// Phạm vi chọn: `target` (mặc định), `touched`, `all`.
    #[serde(default)]
    pub scope: TestScope,
    /// Chạy cùng lựa chọn trên cây pristine và chỉ báo lỗi MỚI.
    #[serde(default)]
    pub baseline: bool,
    /// Timeout giây (1..1800, mặc định 600).
    #[serde(default)]
    pub timeout_s: Option<u64>,
    /// Số dòng lỗi tối đa hiển thị (mặc định 10, tối đa 50).
    #[serde(default)]
    pub max_failures: Option<usize>,
}

/// `WINDAGENT_TEST_TOOL` có bật tool không: chỉ các giá trị tắt tường
/// minh mới tắt; không đặt là bật (M4 CT-10).
#[must_use]
pub fn test_tool_enabled(value: Option<&str>) -> bool {
    !matches!(
        value.map(|v| v.trim().to_ascii_lowercase()),
        Some(ref v) if matches!(v.as_str(), "0" | "false" | "off" | "no")
    )
}

/// Đọc [`TEST_TOOL_ENV`] một lần lúc dựng registry như web tools.
#[must_use]
pub fn enabled_from_env() -> bool {
    test_tool_enabled(std::env::var(TEST_TOOL_ENV).ok().as_deref())
}

pub struct RunTests;

/// Lựa chọn đã chốt: runner, lệnh đã tổng hợp, mô tả selection để in.
struct Selection {
    runner: Runner,
    command: String,
    description: String,
    note: Option<String>,
}

fn effective_timeout(params: &RunTestsParams) -> u64 {
    params.timeout_s.unwrap_or(DEFAULT_TIMEOUT_S).clamp(1, 1800)
}

fn effective_max_failures(params: &RunTestsParams) -> usize {
    params
        .max_failures
        .unwrap_or(DEFAULT_MAX_FAILURES)
        .clamp(1, MAX_FAILURES_CAP)
}

impl Tool for RunTests {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "run_tests".to_string(),
            description: "Run the repository's own tests narrowly and return a structured report instead of raw output. Use it to check a file you changed, re-run one failing test by name, or list failures after a refactor. Parameters: `path` file or directory to test (default repository root); `name` test name or substring passed to the runner's name filter; `runner` auto (default), pytest, go, cargo, jest, vitest, mocha, npm, make; `scope` target (default: path+name), touched (test files covering files you successfully edited in this session; the selection is printed in the result), all; `baseline` when true, also run the same selection on the pristine checkout and report only NEW failures (when no pristine tree exists the result says baseline unavailable instead of guessing); `timeout_s` default 600, max 1800; `max_failures` default 10, max 50. The tool discovers the runner from the repository (go.mod, Cargo.toml, pyproject.toml/pytest.ini, package.json plus jest/vitest/mocha config, Makefile test target), runs the narrowest command directly without pipes, and parses pytest/go/cargo/jest/vitest/mocha output. Result shape: `exit code:` first (0 collected counts as a FAILURE, never a pass), the synthesized `command:`, a `TESTS:` counts line, `FAILED` lines, and a first-failure excerpt. If the runner binary is missing the result names the missing command and how to install it. Full output is stored in CAS; read it with read_artifact {\"ref\":\"<hash>\"} from the ref= hint.".to_string(),
            parameters: params_schema::<RunTestsParams>(),
            kind: ToolKind::Exec,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(
        &self,
        args: &Value,
        ctx: &ToolContext,
    ) -> Result<Vec<windagent_policy_api::Action>, String> {
        let params: RunTestsParams =
            serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
        // Cùng policy và cùng điểm chặn như run_command cho lệnh đã tổng
        // hợp: host là Action::RunCommand (chịu duyệt/bash gate), VM là
        // Action::Other. Lỗi lập kế hoạch (không runner, touched trống)
        // nổi lên như lỗi tham số để model sửa ngay.
        let selection = plan_selection(ctx, &params)?;
        RunCommand.actions(
            &json!({
                "command": selection.command,
                "timeout_s": effective_timeout(&params),
            }),
            ctx,
        )
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: RunTestsParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => return ToolOutcome::error(format!("Invalid parameters: {error}")),
            };
            let selection = match plan_selection(ctx, &params) {
                Ok(selection) => selection,
                Err(message) => return ToolOutcome::error(message),
            };
            let timeout_s = effective_timeout(&params);
            let run =
                match run_synthesized(ctx, &selection.command, timeout_s, selection.runner).await {
                    Ok(run) => run,
                    Err(outcome) => return outcome,
                };
            let missing = missing_binary_hint(selection.runner, &run.full_text);
            let mut failures_to_show: Vec<Failure> = run.report.failures.clone();
            let mut baseline_note: Option<String> = None;
            let mut baseline_new: Option<Vec<Failure>> = None;
            if params.baseline {
                match pristine_state(ctx).await {
                    PristineState::Cancelled(outcome) => return outcome,
                    PristineState::Absent(reason) => {
                        baseline_note = Some(format!(
                            "baseline: unavailable — {reason} Failures below are the current tree's, NOT baseline-subtracted."
                        ));
                    }
                    PristineState::Present(tree) => {
                        let pristine_command = crate::tools::probe_tool::wrap_for_tree(
                            crate::tools::probe_tool::session_shell(ctx),
                            &tree.display_path(),
                            &crate::tools::probe_tool::current_tree_display(ctx),
                            &[],
                            &selection.command,
                        );
                        match run_synthesized(ctx, &pristine_command, timeout_s, selection.runner)
                            .await
                        {
                            Ok(pristine_run) => {
                                let new = subtract_baseline(
                                    &run.report.failures,
                                    &pristine_run.report.failures,
                                );
                                let subtracted = run.report.failures.len() - new.len();
                                baseline_note = Some(format!(
                                    "baseline: subtracted {subtracted} pre-existing failure(s) from pristine ({}); {} new failure(s) below.",
                                    tree.display_path(),
                                    new.len()
                                ));
                                failures_to_show = new.clone();
                                baseline_new = Some(new);
                            }
                            Err(outcome) if outcome.cancelled => return outcome,
                            Err(outcome) => {
                                baseline_note = Some(format!(
                                    "baseline: pristine run could not execute ({}). Failures below are NOT baseline-subtracted.",
                                    clip_line(&outcome.text, 200)
                                ));
                            }
                        }
                    }
                }
            }
            let failure = effective_failure(
                &run.report,
                run.real_exit,
                missing.is_some(),
                baseline_new.as_deref(),
            );
            let effective_exit: i64 = if failure {
                run.real_exit.filter(|code| *code != 0).unwrap_or(1)
            } else {
                0
            };
            // Full output đã ở CAS qua đường delegate (host sink/VM spill);
            // chưa có ref (output rỗng ở tầng delegate) thì spill bản đã
            // lưu tại đây để ref= luôn đọc lại được đúng thứ đã parse.
            let artifact = run
                .artifact
                .clone()
                .or_else(|| spill_text(ctx, &run.full_text));

            let mut text = String::new();
            match run.real_exit {
                Some(real) if real != effective_exit => {
                    text.push_str(&format!(
                        "exit code: {effective_exit} (runner exit: {real})\n"
                    ));
                }
                Some(_) => text.push_str(&format!("exit code: {effective_exit}\n")),
                None => text.push_str(&format!(
                    "exit code: {effective_exit} (runner exit: unknown)\n"
                )),
            }
            text.push_str(&format!("command: {}\n", selection.command));
            match &run.duration {
                Some(duration) => {
                    text.push_str(&format!("{} ({duration})\n", run.report.summary_line));
                }
                None => {
                    text.push_str(&run.report.summary_line);
                    text.push('\n');
                }
            }
            if run.report.zero_collected {
                text.push_str(
                    "ZERO COLLECTED: no tests ran — this is a FAILURE. The path/name selection matched nothing; check `selection:` below and re-run with an existing path/name.\n",
                );
            }
            if let Some(hint) = &missing {
                text.push_str(hint);
                text.push('\n');
            }
            if run.real_exit.is_none() {
                text.push_str(
                    "runner produced no exit code (timeout or killed): output below is partial; re-run with a larger timeout_s or a narrower path/name.\n",
                );
            }
            text.push_str(&format!("selection: {}\n", selection.description));
            if let Some(note) = &selection.note {
                text.push_str(&format!("note: {note}\n"));
            }
            if let Some(note) = &baseline_note {
                text.push_str(note);
                text.push('\n');
            }
            if !failures_to_show.is_empty() {
                let max_failures = effective_max_failures(&params);
                let shown = failures_to_show.len().min(max_failures);
                for failure in failures_to_show.iter().take(shown) {
                    if failure.text.starts_with("FAILED")
                        || failure.text.starts_with("FAIL")
                        || failure.text.starts_with("--- FAIL")
                        || failure.text.starts_with('●')
                        || failure.text.starts_with('×')
                    {
                        text.push_str(&failure.text);
                    } else {
                        text.push_str(&format!("FAILED {}", failure.text));
                    }
                    text.push('\n');
                }
                if failures_to_show.len() > shown {
                    text.push_str(&format!(
                        "... and {} more failure(s) beyond max_failures={max_failures}; narrow with path/name or read the full output via ref= below.\n",
                        failures_to_show.len() - shown
                    ));
                }
            }
            // Đoạn trích lỗi đầu chỉ khi còn lỗi để chỉ (baseline đã trừ
            // hết thì không trích lại lỗi cũ); không có lỗi đã parse mà
            // exit khác 0 (lỗi biên dịch...) thì trích theo mẫu chung.
            let show_excerpt = !failures_to_show.is_empty() || baseline_new.is_none();
            if show_excerpt {
                let keys: Vec<String> = failures_to_show
                    .iter()
                    .map(|failure| failure.text.clone())
                    .collect();
                let excerpt =
                    crate::tools::test_report::first_failure_excerpt(&run.full_text, &keys, 12);
                if !excerpt.is_empty() {
                    text.push_str("--- first failure excerpt (max 12 lines) ---\n");
                    for line in &excerpt {
                        text.push_str(line);
                        text.push('\n');
                    }
                }
            }
            if let Some(reference) = &artifact
                && run.total_bytes > 0
            {
                text.push_str(&format!(
                    "[windagent] full output: ref={} ({} byte). Read it with read_artifact {{\"ref\":\"{}\"}}.\n",
                    reference.as_str(),
                    run.total_bytes,
                    reference.as_str()
                ));
            }

            let mut outcome = if failure {
                ToolOutcome::error(text.trim_end())
            } else {
                ToolOutcome::ok(text.trim_end())
            };
            outcome.content_ref = artifact.clone();
            outcome.summary = Some(ToolSummary {
                target: selection.command.clone(),
                exit_code: Some(effective_exit),
                total_bytes: run.total_bytes,
                omitted_bytes: run.omitted_bytes,
                artifact,
            });
            outcome
        })
    }
}

/// Một lần chạy đã parse xong ở tầng delegate.
struct SynthesizedRun {
    report: TestReport,
    real_exit: Option<i64>,
    full_text: String,
    artifact: Option<ContentRef>,
    total_bytes: u64,
    omitted_bytes: u64,
    duration: Option<String>,
}

/// Chạy lệnh đã tổng hợp qua `RunCommand` (policy/CAS/shaping dùng chung
/// với `run_command`) và parse báo cáo từ output đầy đủ. `Err` là outcome
/// phải trả nguyên (đã hủy, hoặc không thực thi được ở tầng exec).
async fn run_synthesized(
    ctx: &ToolContext,
    command: &str,
    timeout_s: u64,
    runner: Runner,
) -> Result<SynthesizedRun, ToolOutcome> {
    let delegated = RunCommand
        .execute(ctx, json!({"command": command, "timeout_s": timeout_s}))
        .await;
    if delegated.cancelled {
        return Err(delegated);
    }
    let Some(summary) = delegated.summary.clone() else {
        return Err(ToolOutcome::error(format!(
            "run_tests could not execute `{command}`: {}",
            clip_line(&delegated.text, 500)
        )));
    };
    let artifact = delegated
        .content_ref
        .clone()
        .or_else(|| summary.artifact.clone());
    let full_text = artifact
        .as_ref()
        .and_then(|reference| cas_text(ctx, reference))
        .unwrap_or_else(|| delegated.text.clone());
    let report = crate::tools::test_report::parse(runner, &full_text);
    Ok(SynthesizedRun {
        report,
        real_exit: summary.exit_code,
        full_text,
        artifact,
        total_bytes: summary.total_bytes,
        omitted_bytes: summary.omitted_bytes,
        duration: duration_token(&delegated.text),
    })
}

/// Đọc text đầy đủ đã spill trong CAS (đã bỏ ANSI), `None` khi không có
/// ref/hỏng/đọc lỗi — caller rơi về text đã định hình của delegate.
fn cas_text(ctx: &ToolContext, reference: &ContentRef) -> Option<String> {
    let hash = Sha256Hex::parse(reference.as_str()).ok()?;
    let bytes = ctx.workspace.objects().get(&hash).ok()?;
    Some(crate::tools::output::strip_ansi(&String::from_utf8_lossy(&bytes)).into_owned())
}

fn spill_text(ctx: &ToolContext, text: &str) -> Option<ContentRef> {
    if text.is_empty() {
        return None;
    }
    ctx.workspace
        .objects()
        .put_bytes(text.as_bytes())
        .ok()
        .map(|hash| ContentRef::new(hash.as_str()))
}

/// Token thời lượng từ dòng trạng thái của delegate (`; 42.3s;`).
fn duration_token(text: &str) -> Option<String> {
    let line = text
        .lines()
        .find(|line| line.trim_start().starts_with("exit code:"))?;
    let start = line.find("; ")? + 2;
    let rest = &line[start..];
    let digits_end = rest
        .find(|ch: char| !(ch.is_ascii_digit() || ch == '.'))
        .unwrap_or(rest.len());
    let number = &rest[..digits_end];
    if number.is_empty() || rest[digits_end..].starts_with('s') {
        (!number.is_empty()).then(|| format!("{number}s"))
    } else {
        None
    }
}

fn clip_line(line: &str, max_chars: usize) -> String {
    match line.char_indices().nth(max_chars) {
        Some((cut, _)) => format!(
            "{}… [line truncated; {} chars total]",
            &line[..cut],
            line.chars().count()
        ),
        None => line.to_string(),
    }
}

/// Exit hiệu lực cho dòng đầu và `summary`: baseline đã trừ hết lỗi mà
/// số đếm gốc vẫn có lỗi đã parse thì qua; mọi trường hợp còn lại tôn
/// trọng `TestReport::is_failure`, và thiếu runner/timeout luôn lỗi.
fn effective_failure(
    report: &TestReport,
    real_exit: Option<i64>,
    missing_runner: bool,
    baseline_new: Option<&[Failure]>,
) -> bool {
    if missing_runner || real_exit.is_none() || report.zero_collected {
        return true;
    }
    match baseline_new {
        Some(new) => !new.is_empty() || (real_exit != Some(0) && report.failures.is_empty()),
        None => report.is_failure(real_exit),
    }
}

/// Runner binary vắng mặt trên PATH (hoặc thiếu package pytest): text
/// phải nêu binary nào thiếu và cách cài, thay vì log lỗi thô.
fn missing_binary_hint(runner: Runner, text: &str) -> Option<String> {
    let binary = runner.binary();
    if binary.is_empty() {
        return None;
    }
    if runner == Runner::Pytest
        && text
            .lines()
            .any(|line| line.to_ascii_lowercase().contains("no module named pytest"))
    {
        return Some(
            "runner missing: pytest is not installed for this python. Install it with `python -m pip install pytest`, then re-run run_tests."
                .to_string(),
        );
    }
    let hit = text.lines().any(|line| {
        let lower = line.to_ascii_lowercase();
        lower.contains(binary)
            && (lower.contains("not found")
                || lower.contains("not recognized")
                || lower.contains("no such file")
                || lower.contains("cannot find")
                || lower.contains("executable file not found"))
    });
    if !hit {
        return None;
    }
    let install = match runner {
        Runner::Pytest => "install Python 3 and pytest (`python -m pip install pytest`)",
        Runner::Go => "install the Go toolchain from https://go.dev/dl/",
        Runner::Cargo => "install Rust via https://rustup.rs",
        Runner::Jest | Runner::Vitest | Runner::Mocha => "install Node.js (it provides npx)",
        Runner::Npm => "install Node.js (it provides npm)",
        Runner::Make => "install make (on Windows: Git Bash, or `winget install GnuWin32.Make`)",
        Runner::Generic => "",
    };
    Some(format!(
        "runner missing: `{binary}` is not on PATH in this environment. Install it ({install}), then re-run run_tests; do not mask the failure by piping through tail."
    ))
}

enum PristineState {
    Present(crate::tools::probe_tool::PristineTree),
    Absent(String),
    Cancelled(ToolOutcome),
}

/// Cây pristine qua abstraction dùng chung của P3.4 (`probe_tool`):
/// VM là thư mục snapshot tạo (P3.6), host là detached worktree tại
/// commit gốc. Vắng cây thì lý do tường minh, không đoán đường dẫn.
async fn pristine_state(ctx: &ToolContext) -> PristineState {
    match crate::tools::probe_tool::ensure_pristine(ctx).await {
        Ok(tree) => PristineState::Present(tree),
        Err(crate::tools::probe_tool::EnsurePristineError::Cancelled(outcome)) => {
            PristineState::Cancelled(outcome)
        }
        Err(crate::tools::probe_tool::EnsurePristineError::Absent(reason)) => {
            PristineState::Absent(reason)
        }
    }
}

/// Chốt lựa chọn: runner (tường minh hoặc nhận diện), lệnh tổng hợp và
/// mô tả selection. Lỗi trả về là text hành động được cho model.
fn plan_selection(ctx: &ToolContext, params: &RunTestsParams) -> Result<Selection, String> {
    for (field, value) in [("path", &params.path), ("name", &params.name)] {
        if let Some(value) = value
            && (value.contains('\n') || value.contains('\r') || value.contains('\0'))
        {
            return Err(format!(
                "`{field}` must be a single line without control characters: remove the newline and call run_tests again."
            ));
        }
    }
    let root = ctx.workspace.display_root().to_path_buf();
    let runner = match params.runner.explicit() {
        Some(runner) => runner,
        None => crate::tools::test_report::detect_runner(&root).ok_or_else(|| {
            "run_tests could not detect a test runner in this repository (looked for go.mod, Cargo.toml, pyproject.toml/pytest.ini/tox.ini, package.json with jest/vitest/mocha config or a test script, Makefile with a test target). Pass `runner` explicitly (pytest|go|cargo|jest|vitest|mocha|npm|make), or use run_command to run the suite yourself."
                .to_string()
        })?,
    };
    let name = params
        .name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let (files, description, note) = match params.scope {
        TestScope::All => {
            let description = match name {
                Some(name) => format!("all tests (name filter: {name})"),
                None => "all tests".to_string(),
            };
            (Vec::new(), description, None)
        }
        TestScope::Touched => {
            let items = ctx
                .session
                .items()
                .map_err(|error| format!("run_tests cannot read the session edits: {error}"))?;
            let edited = dedup_preserving(
                &session_edited_paths(&items)
                    .into_iter()
                    .map(|(path, _)| normalize_edited_path(&root, &path))
                    .filter(|path| !path.is_empty())
                    .collect::<Vec<_>>(),
            );
            if edited.is_empty() {
                return Err(
                    "scope=touched but no file was successfully edited in this session yet (edit/write_file/apply_patch none recorded). Edit the code first, or call run_tests with scope target/all and an explicit path."
                        .to_string(),
                );
            }
            let mapped = map_touched_to_tests(&root, &edited);
            if mapped.is_empty() {
                let any_rust = edited.iter().any(|path| path.ends_with(".rs"));
                if runner == Runner::Cargo && any_rust {
                    (
                        Vec::new(),
                        format!("touched edited files: {}", edited.join(", ")),
                        Some(
                            "cargo cannot narrow by file; no mapped integration test file matched, so the full cargo test suite runs."
                                .to_string(),
                        ),
                    )
                } else {
                    return Err(format!(
                        "scope=touched: no test files map from edited file(s) {} by convention (test_<name>.py, <name>_test.py, tests/**/<name>*, <name>.test.ts, <name>.spec.*, <name>_test.go, tests/<name>.rs). Pass `path` explicitly with scope target, or use scope all.",
                        edited.join(", ")
                    ));
                }
            } else {
                let total = mapped.len();
                let files = sort_and_cap_selection(&mapped, TOUCHED_CAP);
                let mut notes: Vec<String> = Vec::new();
                if total > TOUCHED_CAP {
                    notes.push(format!(
                        "selection capped at {TOUCHED_CAP} of {total} mapped test files (sorted); narrow with path to run the rest."
                    ));
                }
                if runner == Runner::Cargo && files.len() > 1 {
                    notes.push(
                        "cargo filters by a single test name, so it runs the full suite; mapped files are listed in selection."
                            .to_string(),
                    );
                }
                (
                    files.clone(),
                    format!("touched scope: {}", files.join(", ")),
                    (!notes.is_empty()).then(|| notes.join(" ")),
                )
            }
        }
        TestScope::Target => {
            let path = params
                .path
                .as_deref()
                .map(|value| normalize_model_path(value, ctx.vm.is_some()))
                .filter(|value| !value.is_empty());
            let description = match (path.as_deref(), name) {
                (Some(path), Some(name)) => format!("path={path} name={name}"),
                (Some(path), None) => format!("path={path}"),
                (None, Some(name)) => format!("repository root (name filter: {name})"),
                (None, None) => "repository root".to_string(),
            };
            (Vec::new(), description, None)
        }
    };
    let command_path = match params.scope {
        TestScope::Target => params
            .path
            .as_deref()
            .map(|value| normalize_model_path(value, ctx.vm.is_some())),
        _ => None,
    };
    let command =
        crate::tools::test_report::build_command(runner, command_path.as_deref(), name, &files);
    Ok(Selection {
        runner,
        command,
        description,
        note,
    })
}

/// Chuẩn hoá `path` model đưa: bỏ tiền tố guest `/tmp/work`, dấu `./`
/// lặp và đổi `\` thành `/`. Đường tuyệt đối ngoài hai trường hợp trên
/// giữ nguyên (shell của runner tự xử lý).
fn normalize_model_path(path: &str, _in_vm: bool) -> String {
    let mut normalized = path.trim().replace('\\', "/");
    if normalized == "/tmp/work" {
        return String::new();
    }
    if let Some(rest) = normalized.strip_prefix("/tmp/work/") {
        normalized = rest.to_string();
    }
    while let Some(rest) = normalized.strip_prefix("./") {
        normalized = rest.to_string();
    }
    normalized.trim_end_matches('/').to_string()
}

/// Đường dẫn đã sửa trong phiên sang dạng tương đối trong repo: bỏ tiền
/// tố guest `/tmp/work/` và tiền tố thư mục gốc host khi có mặt.
fn normalize_edited_path(root: &Path, raw: &str) -> String {
    let path = normalize_model_path(raw, false);
    let root_text = root.to_string_lossy().replace('\\', "/");
    let root_text = root_text.trim_end_matches('/');
    match path.strip_prefix(&format!("{root_text}/")) {
        Some(rest) => rest.to_string(),
        None => path,
    }
}

fn dedup_preserving(values: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for value in values {
        if seen.insert(value.clone()) {
            out.push(value.clone());
        }
    }
    out
}

/// Khử trùng, sắp xếp và cắt trần selection (scope `touched` in đúng
/// thứ tự sẽ chạy).
fn sort_and_cap_selection(files: &[String], cap: usize) -> Vec<String> {
    let mut unique: Vec<String> = files.to_vec();
    unique.sort();
    unique.dedup();
    unique.truncate(cap);
    unique
}

/// Ánh xạ mỗi tệp đã sửa sang tệp test theo quy ước của tổng quan
/// (A3-3): Python `test_<stem>.py`/`<stem>_test.py`/`tests/**/<stem>*`,
/// Go `<stem>_test.go` cùng thư mục, JS/TS `<stem>.test.*`/`<stem>.spec.*`,
/// Rust `tests/<stem>.rs`; tệp đã sửa tự nó là test thì lấy chính nó.
/// Kết quả đã sắp xếp, khử trùng, chưa cắt trần.
fn map_touched_to_tests(root: &Path, edited: &[String]) -> Vec<String> {
    let all_files = collect_repo_files(root);
    let mut mapped = BTreeSet::new();
    for path in edited {
        let relative = normalize_edited_path(root, path);
        if relative.is_empty() {
            continue;
        }
        for candidate in candidates_for(&relative, &all_files) {
            mapped.insert(candidate);
        }
    }
    mapped.into_iter().collect()
}

fn candidates_for(edited_rel: &str, all_files: &[String]) -> Vec<String> {
    if is_test_path(edited_rel) {
        return vec![edited_rel.to_string()];
    }
    let segments: Vec<&str> = edited_rel.split('/').collect();
    let Some(file_name) = segments.last().copied() else {
        return Vec::new();
    };
    let (stem, ext) = match file_name.rsplit_once('.') {
        Some((stem, ext)) => (stem, ext),
        None => (file_name, ""),
    };
    let edited_dir = segments[..segments.len().saturating_sub(1)].join("/");
    let mut out = Vec::new();
    for candidate in all_files {
        let parts: Vec<&str> = candidate.split('/').collect();
        let Some(name) = parts.last().copied() else {
            continue;
        };
        let in_tests = parts.iter().any(|part| *part == "tests" || *part == "test");
        let dir = parts[..parts.len().saturating_sub(1)].join("/");
        let matched = match ext {
            "py" => {
                name == format!("test_{stem}.py")
                    || name == format!("{stem}_test.py")
                    || (in_tests && name.contains(stem))
            }
            "go" => dir == edited_dir && name == format!("{stem}_test.go"),
            "rs" => in_tests && name == format!("{stem}.rs"),
            "ts" | "tsx" | "js" | "jsx" | "mts" | "cts" | "mjs" | "cjs" => {
                let mut split = name.split('.');
                split.next() == Some(stem) && matches!(split.next(), Some("test" | "spec"))
            }
            _ => in_tests && name.starts_with(stem),
        };
        if matched {
            out.push(candidate.clone());
        }
    }
    out
}

fn is_test_path(relative: &str) -> bool {
    let segments: Vec<&str> = relative.split('/').collect();
    let Some(name) = segments.last().copied() else {
        return false;
    };
    let in_tests = segments
        .iter()
        .any(|part| *part == "tests" || *part == "test");
    name.starts_with("test_")
        || name.ends_with("_test.go")
        || name.contains(".test.")
        || name.contains(".spec.")
        || (in_tests && name.ends_with(".rs"))
}

/// Liệt kê tệp tương đối (`/`-ngăn cách) dưới `root`, bỏ thư mục nặng
/// và thư mục ẩn quản trị; độ sâu tối đa 8, tối đa 20k tệp.
fn collect_repo_files(root: &Path) -> Vec<String> {
    const SKIP_DIRS: &[&str] = &[
        ".git",
        "target",
        "node_modules",
        "__pycache__",
        ".venv",
        "venv",
        ".tox",
        ".mypy_cache",
        ".pytest_cache",
        ".windagent",
        ".windagent-cache",
        "dist",
        "build",
        ".next",
    ];
    const MAX_DEPTH: usize = 8;
    const MAX_FILES: usize = 20_000;
    let mut out = Vec::new();
    let mut stack: Vec<(std::path::PathBuf, String, usize)> =
        vec![(root.to_path_buf(), String::new(), 0)];
    while let Some((dir, prefix, depth)) = stack.pop() {
        if depth > MAX_DEPTH || out.len() >= MAX_FILES {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let relative = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                if !SKIP_DIRS.contains(&name.as_str()) {
                    stack.push((entry.path(), relative, depth + 1));
                }
            } else if out.len() < MAX_FILES {
                out.push(relative);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use crate::tool_registry::BuiltinTools as _;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use futures_util::future::BoxFuture;
    use serde_json::json;
    use tempfile::TempDir;
    use tokio_util::sync::CancellationToken;
    use windagent_disk::ProfileRoot;
    use windagent_session_api::log::SessionKind;
    use windagent_types::{ModelId, ModelRef, ProviderId, ToolCallId, TurnId};
    use windagent_workspace::registry::WorkspaceRegistry;

    use super::*;
    use crate::session::{Session, SessionParams};
    use crate::tool_api::ToolRegistry;
    use crate::vm_exec::{VmExec, VmExecOutcome, VmExecRequest};

    /// Fake VM: trả output đóng hộp theo loại lệnh (probe pristine,
    /// chạy trong pristine, chạy hiện tại) và ghi lại mọi lệnh.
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
                        format!("{PRISTINE_MARKER}\n")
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
            services: crate::test_services(),
            workspace,
            model_ref: ModelRef {
                provider_id: ProviderId::from("mock"),
                model_id: ModelId::from("mock-1"),
            },
            title: Some("test".to_string()),
            kind: SessionKind::Main,
            parent_session_id: None,
            sink: Arc::new(crate::sink::MemorySink::new()),
            workspace_sink: Arc::new(crate::sink::MemoryWorkspaceSink::new()),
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

    fn write_file(root: &Path, relative: &str, body: &str) {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(&path, body).expect("write fixture");
    }

    #[test]
    fn detects_runner_per_repo_fixture() {
        let detect = |files: &[(&str, &str)]| {
            let dir = tempfile::tempdir().expect("temp dir");
            for (relative, body) in files {
                write_file(dir.path(), relative, body);
            }
            crate::tools::test_report::detect_runner(dir.path())
        };
        assert_eq!(detect(&[("go.mod", "module x\n")]), Some(Runner::Go));
        assert_eq!(
            detect(&[("Cargo.toml", "[package]\n")]),
            Some(Runner::Cargo)
        );
        assert_eq!(
            detect(&[("pyproject.toml", "[project]\n")]),
            Some(Runner::Pytest)
        );
        assert_eq!(
            detect(&[("pytest.ini", "[pytest]\n")]),
            Some(Runner::Pytest)
        );
        assert_eq!(
            detect(&[(
                "package.json",
                "{\"devDependencies\":{\"vitest\":\"^1\"}}\n"
            )]),
            Some(Runner::Vitest)
        );
        assert_eq!(
            detect(&[
                ("package.json", "{}\n"),
                ("jest.config.ts", "export default {}\n")
            ]),
            Some(Runner::Jest)
        );
        assert_eq!(
            detect(&[("package.json", "{\"scripts\":{\"test\":\"node --test\"}}\n")]),
            Some(Runner::Npm)
        );
        assert_eq!(
            detect(&[("Makefile", "test:\n\tgo test ./...\n")]),
            Some(Runner::Make)
        );
        assert_eq!(detect(&[]), None);
        // Ưu tiên theo A3-3: go.mod trước Cargo.toml.
        assert_eq!(
            detect(&[("go.mod", "module x\n"), ("Cargo.toml", "[package]\n")]),
            Some(Runner::Go)
        );
    }

    #[test]
    fn touched_scope_maps_edited_files_to_tests() {
        let dir = tempfile::tempdir().expect("temp dir");
        for relative in [
            "src/widget.py",
            "tests/test_widget.py",
            "src/server.go",
            "src/server_test.go",
            "src/ui.ts",
            "src/ui.test.ts",
            "src/other.py",
        ] {
            write_file(dir.path(), relative, "x\n");
        }
        let mapped = map_touched_to_tests(
            dir.path(),
            &[
                "src/widget.py".to_string(),
                "src/server.go".to_string(),
                "src/ui.ts".to_string(),
            ],
        );
        assert_eq!(
            mapped,
            [
                "src/server_test.go".to_string(),
                "src/ui.test.ts".to_string(),
                "tests/test_widget.py".to_string(),
            ]
        );
        // Tệp test đã sửa tự nó là đích; guest prefix /tmp/work được bỏ.
        let mapped =
            map_touched_to_tests(dir.path(), &["/tmp/work/tests/test_widget.py".to_string()]);
        assert_eq!(mapped, ["tests/test_widget.py".to_string()]);
    }

    #[test]
    fn sorted_and_capped_selection() {
        let mut files: Vec<String> = (0..25)
            .map(|index| format!("tests/test_{index:02}.py"))
            .collect();
        files.reverse();
        files.push("tests/test_00.py".to_string()); // trùng
        let selected = sort_and_cap_selection(&files, 20);
        assert_eq!(selected.len(), 20);
        assert_eq!(selected[0], "tests/test_00.py");
        assert_eq!(selected[19], "tests/test_19.py");
        let mut sorted = selected.clone();
        sorted.sort();
        assert_eq!(selected, sorted, "selection phải đã sắp xếp");
    }

    #[test]
    fn baseline_subtracts_pristine_failures() {
        let failure = |text: &str| Failure {
            text: text.to_string(),
        };
        let current = vec![
            failure("FAILED tests/test_x.py test_alpha - AssertionError"),
            failure("FAILED tests/test_x.py test_beta - AssertionError"),
        ];
        let pristine = vec![failure(
            "FAILED tests/test_x.py test_alpha - AssertionError",
        )];
        let new = subtract_baseline(&current, &pristine);
        assert_eq!(new.len(), 1);
        assert!(new[0].text.contains("test_beta"), "{new:?}");
        assert!(subtract_baseline(&pristine, &pristine).is_empty());
    }

    #[test]
    fn missing_runner_hint_is_actionable() {
        let hint = missing_binary_hint(Runner::Pytest, "sh: 1: python: not found\n")
            .expect("python missing must be actionable");
        assert!(hint.contains("`python`"), "{hint}");
        assert!(hint.contains("pip install pytest"), "{hint}");

        let hint = missing_binary_hint(Runner::Pytest, "/usr/bin/python: No module named pytest\n")
            .expect("pytest module missing must be actionable");
        assert!(hint.contains("pip install pytest"), "{hint}");

        let hint = missing_binary_hint(
            Runner::Go,
            "exec: \"go\": executable file not found in $PATH\n",
        )
        .expect("go missing must be actionable");
        assert!(hint.contains("go.dev"), "{hint}");

        // Lỗi test thường không bị gắn nhãn thiếu runner.
        assert!(missing_binary_hint(Runner::Pytest, "FAILED test_x - boom\n").is_none());
    }

    #[test]
    fn test_tool_env_gate_defaults_on() {
        assert!(test_tool_enabled(None));
        assert!(test_tool_enabled(Some("1")));
        assert!(test_tool_enabled(Some("true")));
        assert!(!test_tool_enabled(Some("0")));
        assert!(!test_tool_enabled(Some("false")));
        assert!(!test_tool_enabled(Some(" Off ")));
        assert!(!test_tool_enabled(Some("no")));
    }

    #[test]
    fn run_tests_registered_for_autonomous_and_interactive_not_review() {
        use crate::tool_api::ToolProfile;

        let registry = ToolRegistry::m1();
        assert!(
            registry.get("run_tests").is_some(),
            "run_tests phải đăng ký mặc định"
        );
        assert!(
            registry
                .filtered(ToolProfile::Autonomous)
                .get("run_tests")
                .is_some()
        );
        assert!(
            registry
                .filtered(ToolProfile::Review)
                .get("run_tests")
                .is_none(),
            "review là read-only, không run_tests"
        );
        assert!(ToolProfile::Interactive.allows("run_tests"));
    }

    #[tokio::test]
    async fn run_tests_parses_vm_output_and_spills_to_cas() {
        let (dir, workspace) = test_workspace(&[
            ("pyproject.toml", "[project]\n"),
            ("tests/test_x.py", "def test_alpha():\n    pass\n"),
        ]);
        let session = test_session(Arc::clone(&workspace), dir.path().join("session.jsonl")).await;
        let commands = Arc::new(Mutex::new(Vec::new()));
        let guest = Arc::new(RecordingGuest {
            commands: Arc::clone(&commands),
            current: (
                1,
                "FAILED tests/test_x.py::test_alpha - AssertionError: 1 != 2\n\
                 == 1 failed, 1 passed in 0.10s ==\n"
                    .to_string(),
            ),
            pristine: (0, String::new()),
            pristine_present: false,
        });
        let ctx = tool_context(Arc::clone(&session), Arc::clone(&workspace), Some(guest));
        let outcome = RunTests
            .execute(&ctx, json!({"path": "tests/test_x.py"}))
            .await;
        assert!(outcome.is_error, "{}", outcome.text);
        let first_line = outcome.text.lines().next().expect("first line");
        assert_eq!(first_line, "exit code: 1", "{}", outcome.text);
        assert!(
            outcome
                .text
                .contains("command: python -m pytest tests/test_x.py -q --tb=short"),
            "{}",
            outcome.text
        );
        assert!(
            outcome.text.contains("TESTS: pytest: 1 passed, 1 failed"),
            "{}",
            outcome.text
        );
        assert!(
            outcome
                .text
                .contains("FAILED tests/test_x.py::test_alpha - AssertionError"),
            "{}",
            outcome.text
        );
        let reference = outcome.content_ref.clone().expect("CAS ref");
        assert!(
            outcome
                .text
                .contains(&format!("ref={}", reference.as_str())),
            "{}",
            outcome.text
        );
        assert!(outcome.text.contains("read_artifact"), "{}", outcome.text);
        // Bản đầy đủ trong CAS chứa output thô đã chạy.
        let hash = Sha256Hex::parse(reference.as_str()).expect("hash");
        let stored = workspace.objects().get(&hash).expect("cas object");
        assert!(
            String::from_utf8_lossy(&stored).contains("test_alpha"),
            "CAS phải chứa output đầy đủ"
        );
        let summary = outcome.summary.expect("summary");
        assert_eq!(summary.exit_code, Some(1));
        assert_eq!(
            summary.target,
            "python -m pytest tests/test_x.py -q --tb=short"
        );
        let recorded = commands.lock().expect("commands").clone();
        assert_eq!(recorded.len(), 1, "{recorded:?}");
    }

    #[tokio::test]
    async fn zero_collected_vm_run_is_failure() {
        let (dir, workspace) = test_workspace(&[("pyproject.toml", "[project]\n")]);
        let session = test_session(Arc::clone(&workspace), dir.path().join("session.jsonl")).await;
        let guest = Arc::new(RecordingGuest {
            commands: Arc::new(Mutex::new(Vec::new())),
            current: (
                0,
                "collected 0 items\n\n== no tests ran in 0.01s ==\n".to_string(),
            ),
            pristine: (0, String::new()),
            pristine_present: false,
        });
        let ctx = tool_context(Arc::clone(&session), Arc::clone(&workspace), Some(guest));
        let outcome = RunTests.execute(&ctx, json!({})).await;
        assert!(outcome.is_error, "0 collected phải lỗi: {}", outcome.text);
        assert!(
            outcome.text.contains("exit code: 1 (runner exit: 0)"),
            "{}",
            outcome.text
        );
        assert!(outcome.text.contains("ZERO COLLECTED"), "{}", outcome.text);
        assert_eq!(
            outcome.summary.expect("summary").exit_code,
            Some(1),
            "summary cũng phản ánh failure hiệu lực"
        );
    }

    #[tokio::test]
    async fn baseline_subtracts_in_vm_execution() {
        let (dir, workspace) = test_workspace(&[("pyproject.toml", "[project]\n")]);
        let session = test_session(Arc::clone(&workspace), dir.path().join("session.jsonl")).await;
        let commands = Arc::new(Mutex::new(Vec::new()));
        let guest = Arc::new(RecordingGuest {
            commands: Arc::clone(&commands),
            current: (
                1,
                "FAILED tests/test_x.py::test_alpha - AssertionError: old\n\
                 FAILED tests/test_x.py::test_beta - AssertionError: new\n\
                 == 2 failed, 3 passed in 0.20s ==\n"
                    .to_string(),
            ),
            pristine: (
                1,
                "FAILED tests/test_x.py::test_alpha - AssertionError: old\n\
                 == 1 failed, 4 passed in 0.20s ==\n"
                    .to_string(),
            ),
            pristine_present: true,
        });
        let ctx = tool_context(Arc::clone(&session), Arc::clone(&workspace), Some(guest));
        let outcome = RunTests.execute(&ctx, json!({"baseline": true})).await;
        assert!(outcome.is_error, "còn lỗi mới: {}", outcome.text);
        assert!(
            outcome.text.contains("baseline: subtracted 1 pre-existing"),
            "{}",
            outcome.text
        );
        assert!(
            outcome.text.contains("test_beta"),
            "lỗi mới phải còn: {}",
            outcome.text
        );
        assert!(
            !outcome.text.contains("test_alpha"),
            "lỗi pristine phải bị trừ: {}",
            outcome.text
        );
        let recorded = commands.lock().expect("commands").clone();
        assert!(
            recorded
                .iter()
                .any(|command| command.contains(GUEST_PRISTINE_DIR)
                    && command.contains("python -m pytest")),
            "{recorded:?}"
        );
    }

    #[tokio::test]
    async fn baseline_without_pristine_is_explicit_not_guessed() {
        let (dir, workspace) = test_workspace(&[("pyproject.toml", "[project]\n")]);
        let session = test_session(Arc::clone(&workspace), dir.path().join("session.jsonl")).await;
        // Host không VM và không phải git checkout: PristineTree (P3.4)
        // phải báo unavailable tường minh thay vì đoán đường dẫn.
        let ctx = tool_context(Arc::clone(&session), Arc::clone(&workspace), None);
        match pristine_state(&ctx).await {
            PristineState::Absent(reason) => {
                // Workspace tạm không phải git checkout: host fallback
                // của P3.4 báo rõ lý do + hành động, không bịa đường dẫn.
                assert!(reason.contains("no pristine checkout"), "{reason}");
                assert!(reason.contains("git"), "{reason}");
            }
            _ => panic!("host không có pristine khi workspace không phải git"),
        }
    }

    #[tokio::test]
    async fn touched_scope_without_edits_is_actionable() {
        let (dir, workspace) = test_workspace(&[("pyproject.toml", "[project]\n")]);
        let session = test_session(Arc::clone(&workspace), dir.path().join("session.jsonl")).await;
        let guest = Arc::new(RecordingGuest {
            commands: Arc::new(Mutex::new(Vec::new())),
            current: (0, String::new()),
            pristine: (0, String::new()),
            pristine_present: false,
        });
        let ctx = tool_context(Arc::clone(&session), Arc::clone(&workspace), Some(guest));
        let outcome = RunTests.execute(&ctx, json!({"scope": "touched"})).await;
        assert!(outcome.is_error, "{}", outcome.text);
        assert!(
            outcome.text.contains("no file was successfully edited"),
            "{}",
            outcome.text
        );
        assert!(
            outcome.text.contains("scope target/all"),
            "{}",
            outcome.text
        );
    }

    #[tokio::test]
    async fn actions_in_vm_delegate_to_run_command_policy() {
        let (dir, workspace) = test_workspace(&[("pyproject.toml", "[project]\n")]);
        let session = test_session(Arc::clone(&workspace), dir.path().join("session.jsonl")).await;
        let guest = Arc::new(RecordingGuest {
            commands: Arc::new(Mutex::new(Vec::new())),
            current: (0, String::new()),
            pristine: (0, String::new()),
            pristine_present: false,
        });
        let ctx = tool_context(Arc::clone(&session), Arc::clone(&workspace), Some(guest));
        let actions = RunTests
            .actions(&json!({"path": "tests/test_x.py"}), &ctx)
            .expect("VM actions là Other như run_command");
        assert_eq!(actions, vec![windagent_policy::Action::Other]);
    }
}
