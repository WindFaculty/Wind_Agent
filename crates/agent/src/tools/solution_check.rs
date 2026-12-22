//! `solution_check` (FW2): chạy các lời giải stdin/stdout trên ví dụ và đầu
//! vào sinh ngẫu nhiên, so với đáp án, bản vét cạn hoặc so với nhau, rồi trả
//! ca sai NHỎ NHẤT tìm được.
//!
//! Mỗi lần chạy là một `RunCommand` (cùng quyền, Job Object, sandbox và
//! audit). Đầu vào đi qua tệp tên cố định trong thư mục tạm của lần gọi nên
//! chuỗi lệnh khai ở `actions()` trùng từng ký tự với chuỗi được chạy. Phiên
//! máy ảo chưa hỗ trợ: mỗi lệnh ở đó tốn một lượt đồng bộ.

// `Err` là `ToolOutcome` trả thẳng cho model, chỉ đi vài tầng trong tệp này.
#![allow(clippy::result_large_err)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use windagent_protocol::v3::ToolKind;

use crate::session::item::Item;
use crate::tools::exec_tool::{RunCommand, python_stub_hint};
use crate::tools::output::head_tail;
use crate::tools::{DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, params_schema};

pub const TOOL_NAME: &str = "solution_check";
/// Số lần kiểm tối đa cho một lượt người dùng (hoặc một phiên worker).
pub const MAX_CHECKS: usize = 4;
/// Trần bộ nhớ Job Object cho mỗi lần chạy của tool này.
const MEMORY_LIMIT_BYTES: u64 = 1 << 30;
const MAX_CANDIDATES: usize = 4;
const MAX_EXAMPLES: usize = 20;
const MAX_INPUT_BYTES: usize = 64 * 1024;
const MAX_OUTPUT_BYTES: u64 = 1_000_000;
const MAX_RUNS: usize = 300;
const DEFAULT_SEEDS: u64 = 30;
const MAX_SEEDS: u64 = 100;
const DEFAULT_TIME_LIMIT_S: u64 = 5;
const MAX_TIME_LIMIT_S: u64 = 30;
const DEFAULT_TOTAL_S: u64 = 120;
const MAX_TOTAL_S: u64 = 600;
/// Ứng viên crash/quá giờ chừng này lần thì không chạy tiếp.
const MAX_CRASHES: usize = 3;
const REPORT_LIMIT: usize = 4_300;
const SECTION_LIMIT: usize = 900;

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Example {
    pub input: String,
    #[serde(default)]
    pub expected: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Compare {
    /// Ignore trailing whitespace.
    #[default]
    Lines,
    /// Compare whitespace-separated tokens.
    Tokens,
    /// Tokens, numbers within 1e-6.
    Float,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SolutionCheckParams {
    /// Solution files in the workspace (1-4).
    pub candidates: Vec<String>,
    /// Command template with `{file}`, e.g. `python {file}`.
    pub run: String,
    #[serde(default)]
    pub examples: Vec<Example>,
    /// File that reads a seed from stdin and prints one input.
    #[serde(default)]
    pub generator: Option<String>,
    /// Obviously correct solution used as the reference.
    #[serde(default)]
    pub brute: Option<String>,
    /// Accepts JSON {input, output, expected} on stdin; exit 0 = correct,
    /// 1 = wrong. For tasks with several valid answers.
    #[serde(default)]
    pub checker: Option<String>,
    /// Random inputs to try (default 30, max 100).
    #[serde(default)]
    pub seeds: Option<u64>,
    /// Per run, seconds (default 5, max 30).
    #[serde(default)]
    pub time_limit_s: Option<u64>,
    /// Whole call, seconds (default 120, max 600).
    #[serde(default)]
    pub total_timeout_s: Option<u64>,
    #[serde(default)]
    pub compare: Compare,
}

/// Số lần kiểm đã chạy thật của `tool` trong phạm vi hiện tại, đọc từ lịch sử
/// (nén ngữ cảnh không xoá item): cả phiên với worker được giao việc, còn lại
/// là lượt hiện tại.
pub(crate) fn checks_done(ctx: &ToolContext, tool: &str) -> usize {
    let whole_session = matches!(ctx.session.worker_context(), Ok(Some(_)));
    let Ok(items) = ctx.session.items() else {
        return usize::MAX;
    };
    items
        .iter()
        .filter(|(_, item)| match item {
            Item::ToolResult {
                tool: name,
                turn_id,
                text,
                ..
            } => {
                // Không lọc theo tool_call_id: provider có thể lặp id giữa
                // các bước, và lần đang chạy chưa có kết quả trong lịch sử.
                name == tool
                    && (whole_session || *turn_id == ctx.turn_id)
                    && text.contains("[check ")
            }
            _ => false,
        })
        .count()
}

/// Thư mục tạm trong workspace, tự xoá. Nằm dưới `.windagent/` vì watcher
/// bỏ qua thư mục đó nên không sinh sự kiện thay đổi tệp.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
        // `remove_dir` chỉ xoá thư mục cha khi đã rỗng.
        for parent in self.0.ancestors().skip(1).take(2) {
            let _ = std::fs::remove_dir(parent);
        }
    }
}

fn scratch_name(ctx: &ToolContext) -> String {
    let id: String = ctx
        .tool_call_id
        .to_string()
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '-')
        .take(48)
        .collect();
    format!(".windagent/tmp/wa-check-{id}")
}

/// Đường dẫn tương đối an toàn để đặt trong dấu nháy kép của shell.
fn workspace_file(ctx: &ToolContext, raw: &str) -> Result<String, String> {
    let path = raw.trim().replace('\\', "/");
    if path.is_empty()
        || path.starts_with(['-', '/'])
        || path.contains(['"', '$', '`', '\n', '\r', ':', '!'])
        || path.split('/').any(|part| part == "..")
    {
        return Err(format!(
            "{raw}: give a plain path relative to the workspace"
        ));
    }
    if !ctx.workspace.display_root().join(&path).is_file() {
        return Err(format!("{raw}: file not found in the workspace"));
    }
    Ok(path)
}

/// Lệnh chạy một tệp. Lệnh người dùng đứng đầu để luật chặn theo tiền tố áp
/// như với `run_command`; stdout bị chặn ở `MAX_OUTPUT_BYTES`.
fn command_for(run: &str, file: &str, dir: &str) -> String {
    format!(
        "{} < \"{dir}/in.txt\" 2> \"{dir}/err.txt\" | head -c {} > \"{dir}/out.txt\"; exit ${{PIPESTATUS[0]}}",
        run.replace("{file}", &format!("\"{file}\"")),
        MAX_OUTPUT_BYTES + 1
    )
}

struct Program {
    name: String,
    command: String,
}

struct Plan {
    dir: String,
    candidates: Vec<Program>,
    generator: Option<Program>,
    brute: Option<Program>,
    checker: Option<Program>,
    time_limit_s: u64,
    total: Duration,
    seeds: u64,
}

fn plan(ctx: &ToolContext, params: &SolutionCheckParams) -> Result<Plan, String> {
    if ctx.vm.is_some() {
        return Err(
            "solution_check is not supported in a VM session yet; test with run_command."
                .to_string(),
        );
    }
    if !ctx.session.is_guest_mode() && crate::exec::default_shell() != crate::exec::Shell::Bash {
        return Err("solution_check needs Git Bash, which was not found.".to_string());
    }
    if params.candidates.is_empty() || params.candidates.len() > MAX_CANDIDATES {
        return Err(format!("Give 1 to {MAX_CANDIDATES} candidates."));
    }
    if !params.run.contains("{file}") {
        return Err("`run` must contain {file}.".to_string());
    }
    if params.examples.len() > MAX_EXAMPLES {
        return Err(format!("Give at most {MAX_EXAMPLES} examples."));
    }
    if params
        .examples
        .iter()
        .any(|e| e.input.len() > MAX_INPUT_BYTES)
    {
        return Err("An example input is larger than 64 KiB.".to_string());
    }
    if params.examples.is_empty() && params.generator.is_none() {
        return Err("Give `examples` or a `generator`.".to_string());
    }
    let dir = scratch_name(ctx);
    let program = |raw: &str| -> Result<Program, String> {
        let file = workspace_file(ctx, raw)?;
        Ok(Program {
            command: command_for(params.run.trim(), &file, &dir),
            name: file,
        })
    };
    let optional = |raw: &Option<String>| raw.as_deref().map(program).transpose();
    Ok(Plan {
        candidates: params
            .candidates
            .iter()
            .map(|raw| program(raw))
            .collect::<Result<_, _>>()?,
        generator: optional(&params.generator)?,
        brute: optional(&params.brute)?,
        checker: optional(&params.checker)?,
        time_limit_s: params
            .time_limit_s
            .unwrap_or(DEFAULT_TIME_LIMIT_S)
            .clamp(1, MAX_TIME_LIMIT_S),
        total: Duration::from_secs(
            params
                .total_timeout_s
                .unwrap_or(DEFAULT_TOTAL_S)
                .clamp(1, MAX_TOTAL_S),
        ),
        seeds: params.seeds.unwrap_or(DEFAULT_SEEDS).min(MAX_SEEDS),
        dir,
    })
}

enum Run {
    Ok(String),
    /// Mô tả lỗi của chính chương trình (exit khác 0, quá giờ, tràn output).
    Crash {
        code: Option<i64>,
        detail: String,
    },
}

/// Kết quả phải trả thẳng cho model (hủy, không thực thi được).
type Abort = ToolOutcome;

struct Runner<'a> {
    ctx: &'a ToolContext,
    root: PathBuf,
    time_limit_s: u64,
    runs: usize,
    started: Instant,
    total: Duration,
}

impl Runner<'_> {
    fn exhausted(&self) -> bool {
        self.runs >= MAX_RUNS || self.started.elapsed() >= self.total
    }

    async fn run(&mut self, program: &Program, input: &str) -> Result<(Run, Duration), Abort> {
        let write = |error: std::io::Error| {
            ToolOutcome::error(format!("Cannot write the scratch files: {error}"))
        };
        std::fs::write(self.root.join("in.txt"), input).map_err(write)?;
        let _ = std::fs::remove_file(self.root.join("out.txt"));
        let _ = std::fs::remove_file(self.root.join("err.txt"));
        self.runs += 1;
        let began = Instant::now();
        let outcome = RunCommand::execute_limited(
            self.ctx,
            json!({"command": program.command, "timeout_s": self.time_limit_s}),
            Some(MEMORY_LIMIT_BYTES),
        )
        .await;
        let elapsed = began.elapsed();
        if outcome.cancelled {
            return Err(outcome);
        }
        let Some(summary) = outcome.summary else {
            return Err(outcome);
        };
        let size = std::fs::metadata(self.root.join("out.txt")).map_or(0, |meta| meta.len());
        let crash = |code, detail: String| Ok((Run::Crash { code, detail }, elapsed));
        if size > MAX_OUTPUT_BYTES {
            return crash(summary.exit_code, "output larger than 1 MB".to_string());
        }
        match summary.exit_code {
            Some(0) => {
                let bytes = std::fs::read(self.root.join("out.txt")).unwrap_or_default();
                Ok((
                    Run::Ok(String::from_utf8_lossy(&bytes).into_owned()),
                    elapsed,
                ))
            }
            None => crash(
                None,
                format!("time limit of {} s exceeded", self.time_limit_s),
            ),
            code => {
                let error = error_tail(&self.root.join("err.txt"));
                let hint = if looks_out_of_memory(&error) {
                    "\n(likely the 1 GiB memory limit of this tool)".to_string()
                } else {
                    python_stub_hint(&error).map_or_else(String::new, |hint| format!("\n{hint}"))
                };
                crash(
                    code,
                    format!("exit code {}: {error}{hint}", code.unwrap_or_default()),
                )
            }
        }
    }
}

fn looks_out_of_memory(stderr: &str) -> bool {
    [
        "MemoryError",
        "bad_alloc",
        "OutOfMemoryError",
        "memory allocation of",
        "heap out of memory",
        "Cannot allocate memory",
        "out of memory",
    ]
    .iter()
    .any(|marker| stderr.contains(marker))
}

fn error_tail(path: &Path) -> String {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let mut bytes = Vec::new();
    if let Ok(mut file) = std::fs::File::open(path) {
        let len = file.metadata().map_or(0, |meta| meta.len());
        let _ = file.seek(SeekFrom::Start(len.saturating_sub(600)));
        let _ = file.take(600).read_to_end(&mut bytes);
    }
    String::from_utf8_lossy(&bytes).trim().to_string()
}

fn lines_of(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    while lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    lines
}

fn same_tokens(a: &str, b: &str) -> bool {
    a.split_whitespace().eq(b.split_whitespace())
}

fn outputs_match(compare: Compare, expected: &str, actual: &str) -> bool {
    match compare {
        Compare::Lines => lines_of(expected) == lines_of(actual),
        Compare::Tokens => same_tokens(expected, actual),
        Compare::Float => {
            let want: Vec<&str> = expected.split_whitespace().collect();
            let got: Vec<&str> = actual.split_whitespace().collect();
            want.len() == got.len()
                && want.iter().zip(&got).all(|(a, b)| {
                    a == b
                        || matches!(
                            (a.parse::<f64>(), b.parse::<f64>()),
                            (Ok(a), Ok(b)) if (a - b).abs() <= 1e-6 * a.abs().max(1.0)
                        )
                })
        }
    }
}

/// Ba loại "không trượt" được đếm riêng: chỉ `correct` là đã đối chiếu chuẩn.
#[derive(Default)]
struct Stats {
    /// Đúng theo đáp án, bản vét cạn hoặc checker.
    correct: usize,
    /// Không có chuẩn, chỉ khớp với ứng viên khác.
    agreed: usize,
    /// Không có chuẩn, chỉ chạy được.
    unchecked: usize,
    /// Không có chuẩn, các ứng viên cho kết quả khác nhau.
    disagreed: usize,
    wrong: usize,
    crashed: usize,
    slowest: Duration,
    first_crash: Option<String>,
}

struct Failure {
    input: String,
    detail: String,
}

#[derive(Default)]
struct Tally {
    stats: Vec<Stats>,
    smallest: Option<Failure>,
    mismatches: usize,
    whitespace_only: usize,
}

impl Tally {
    fn offer(&mut self, input: &str, detail: impl FnOnce() -> String) {
        if self
            .smallest
            .as_ref()
            .is_none_or(|failure| input.len() < failure.input.len())
        {
            self.smallest = Some(Failure {
                input: input.to_string(),
                detail: detail(),
            });
        }
    }
}

fn shown(text: &str) -> String {
    head_tail(text.trim_end(), SECTION_LIMIT)
}

/// Lỗi của generator, brute hoặc checker: không tính cho ứng viên.
fn helper_error(role: &str, program: &Program, detail: &str, input: &str) -> String {
    format!(
        "The {role} {} failed, not the candidates. Fix it first.\n{}\n--- its input ---\n{}",
        program.name,
        shown(detail),
        shown(input)
    )
}

/// Chạy mọi ứng viên trên một đầu vào. `Err(Ok(..))` là lỗi của tệp phụ.
async fn judge(
    runner: &mut Runner<'_>,
    plan: &Plan,
    compare: Compare,
    input: &str,
    expected: Option<String>,
    tally: &mut Tally,
) -> Result<Result<(), String>, Abort> {
    let reference = match (expected, &plan.brute) {
        (Some(expected), _) => Some(expected),
        (None, Some(brute)) => match runner.run(brute, input).await?.0 {
            Run::Ok(output) => Some(output),
            Run::Crash { detail, .. } => {
                return Ok(Err(helper_error("brute", brute, &detail, input)));
            }
        },
        (None, None) => None,
    };
    let mut agreed: Vec<(usize, String)> = Vec::new();
    for (index, candidate) in plan.candidates.iter().enumerate() {
        if tally.stats[index].crashed >= MAX_CRASHES {
            continue;
        }
        let (run, elapsed) = runner.run(candidate, input).await?;
        tally.stats[index].slowest = tally.stats[index].slowest.max(elapsed);
        let output = match run {
            Run::Ok(output) => output,
            Run::Crash { detail, .. } => {
                let stats = &mut tally.stats[index];
                stats.crashed += 1;
                stats.first_crash.get_or_insert_with(|| detail.clone());
                tally.offer(input, || format!("{} {}", candidate.name, shown(&detail)));
                continue;
            }
        };
        let verdict = match (&plan.checker, &reference) {
            (Some(checker), _) => {
                let payload =
                    json!({"input": input, "output": output, "expected": reference}).to_string();
                match runner.run(checker, &payload).await?.0 {
                    Run::Ok(_) => Some(true),
                    Run::Crash { code: Some(1), .. } => Some(false),
                    Run::Crash { detail, .. } => {
                        return Ok(Err(helper_error("checker", checker, &detail, &payload)));
                    }
                }
            }
            (None, Some(expected)) => Some(outputs_match(compare, expected, &output)),
            (None, None) => None,
        };
        match verdict {
            Some(true) => tally.stats[index].correct += 1,
            Some(false) => {
                tally.stats[index].wrong += 1;
                tally.mismatches += 1;
                if reference
                    .as_ref()
                    .is_some_and(|expected| same_tokens(expected, &output))
                {
                    tally.whitespace_only += 1;
                }
                tally.offer(input, || {
                    format!(
                        "{} is wrong\n--- expected ---\n{}\n--- got ---\n{}",
                        candidate.name,
                        reference
                            .as_deref()
                            .map_or_else(|| "(rejected by the checker)".to_string(), shown),
                        shown(&output)
                    )
                });
            }
            None => agreed.push((index, output)),
        }
    }
    // Không có chuẩn: so các ứng viên với nhau.
    if let Some((first, rest)) = agreed.split_first() {
        let differs = rest
            .iter()
            .find(|(_, output)| !outputs_match(compare, &first.1, output));
        if let Some((other, output)) = differs {
            tally.mismatches += 1;
            if same_tokens(&first.1, output) {
                tally.whitespace_only += 1;
            }
            for (index, _) in &agreed {
                tally.stats[*index].disagreed += 1;
            }
            tally.offer(input, || {
                format!(
                    "candidates disagree\n--- {} ---\n{}\n--- {} ---\n{}",
                    plan.candidates[first.0].name,
                    shown(&first.1),
                    plan.candidates[*other].name,
                    shown(output)
                )
            });
        } else {
            for (index, _) in &agreed {
                let stats = &mut tally.stats[*index];
                if rest.is_empty() {
                    stats.unchecked += 1;
                } else {
                    stats.agreed += 1;
                }
            }
        }
    }
    Ok(Ok(()))
}

fn render(plan: &Plan, tally: &Tally, tried: (usize, u64), note: Option<String>) -> (String, bool) {
    let failed = tally
        .stats
        .iter()
        .any(|stats| stats.wrong + stats.disagreed + stats.crashed > 0);
    let mut out = format!(
        "{} example(s) and {} random input(s) tried.",
        tried.0, tried.1
    );
    for (program, stats) in plan.candidates.iter().zip(&tally.stats) {
        out.push_str(&format!(
            "\n{}: {} correct, {} wrong, {} crashed or timed out",
            program.name, stats.correct, stats.wrong, stats.crashed
        ));
        for (count, label) in [
            (stats.agreed, "only agree with other candidates"),
            (stats.unchecked, "ran but NOT checked"),
            (stats.disagreed, "disagree between candidates"),
        ] {
            if count > 0 {
                out.push_str(&format!(", {count} {label}"));
            }
        }
        out.push_str(&format!(
            ", slowest {} ms (with shell start-up)",
            stats.slowest.as_millis()
        ));
        if stats.crashed >= MAX_CRASHES {
            out.push_str("; stopped running it");
        }
    }
    if tally.stats.iter().any(|s| s.agreed + s.unchecked > 0) {
        out.push_str("\nWARNING: inputs without an expected output, brute force or checker are not verified: agreement does not prove correctness, and a lone candidate was only run.");
    }
    if let Some(note) = note {
        out.push('\n');
        out.push_str(&note);
    }
    if tally.mismatches > 0 && tally.mismatches == tally.whitespace_only {
        out.push_str("\nEvery mismatch is whitespace only (same tokens): check the output format, or use compare=tokens if the task allows it.");
    }
    if let Some(failure) = &tally.smallest {
        out.push_str(&format!(
            "\nSmallest failing input:\n{}\n{}",
            shown(&failure.input),
            failure.detail
        ));
    }
    (head_tail(&out, REPORT_LIMIT), !failed)
}

pub struct SolutionCheck;

impl Tool for SolutionCheck {
    fn description_in(&self, profile: crate::tools::ToolProfile, vm: bool) -> String {
        let full = &self.manifest_for(profile).description;
        if vm {
            return full.clone();
        }
        crate::tools::host_description(full, &[("; not available in VM sessions", "")])
    }

    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: TOOL_NAME.to_string(),
            description: "Use this to test any algorithm or input/output code you write, before reporting it done, instead of writing your own compare script. Runs stdin/stdout solutions on example and random inputs against expected outputs, a brute force, or each other, and returns the smallest failing input, the slowest run and runtime errors. Agreement alone is not proof. Each run goes through run_command's permissions (Git Bash, 1 GiB); not available in VM sessions. At most 4 calls per task.".to_string(),
            parameters: params_schema::<SolutionCheckParams>(),
            kind: ToolKind::Exec,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(
        &self,
        args: &Value,
        ctx: &ToolContext,
    ) -> Result<Vec<windagent_policy::Action>, String> {
        let params: SolutionCheckParams =
            serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
        let plan = plan(ctx, &params)?;
        let mut actions = Vec::new();
        for program in plan
            .candidates
            .iter()
            .chain(&plan.generator)
            .chain(&plan.brute)
            .chain(&plan.checker)
        {
            actions.extend(RunCommand.actions(
                &json!({"command": program.command, "timeout_s": plan.time_limit_s}),
                ctx,
            )?);
        }
        Ok(actions)
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: SolutionCheckParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => return ToolOutcome::error(format!("Invalid parameters: {error}")),
            };
            let done = checks_done(ctx, TOOL_NAME);
            if done >= MAX_CHECKS {
                return ToolOutcome::error(format!(
                    "No checks left ({MAX_CHECKS} used). Answer with the best version that passed, not necessarily the latest edit."
                ));
            }
            let plan = match plan(ctx, &params) {
                Ok(plan) => plan,
                Err(message) => return ToolOutcome::error(message),
            };
            match check(ctx, &params, &plan).await {
                Ok((body, ok)) => {
                    let mut text = format!("[check {}/{MAX_CHECKS}]\n{body}", done + 1);
                    if done + 1 == MAX_CHECKS {
                        text.push_str("\nThat was the last check: answer with the best version that passed, not necessarily the latest edit.");
                    }
                    if ok {
                        ToolOutcome::ok(text)
                    } else {
                        ToolOutcome::error(text)
                    }
                }
                Err(outcome) => outcome,
            }
        })
    }
}

async fn check(
    ctx: &ToolContext,
    params: &SolutionCheckParams,
    plan: &Plan,
) -> Result<(String, bool), Abort> {
    let root = ctx.workspace.display_root().join(&plan.dir);
    let write = |error: std::io::Error| {
        ToolOutcome::error(format!("Cannot create the scratch dir: {error}"))
    };
    std::fs::create_dir_all(&root).map_err(write)?;
    let _scratch = Scratch(root.clone());
    // Giữ thư mục tạm ngoài `git status` trong lúc chạy.
    std::fs::write(root.join(".gitignore"), "*\n").map_err(write)?;
    let mut runner = Runner {
        ctx,
        root,
        time_limit_s: plan.time_limit_s,
        runs: 0,
        started: Instant::now(),
        total: plan.total,
    };
    let mut tally = Tally {
        stats: plan.candidates.iter().map(|_| Stats::default()).collect(),
        ..Tally::default()
    };
    let mut tried = (0usize, 0u64);
    let mut note = None;

    for example in &params.examples {
        if runner.exhausted() {
            note = Some(format!(
                "Stopped at the time or run limit after {} of {} examples.",
                tried.0,
                params.examples.len()
            ));
            break;
        }
        tried.0 += 1;
        if let Err(message) = judge(
            &mut runner,
            plan,
            params.compare,
            &example.input,
            example.expected.clone(),
            &mut tally,
        )
        .await?
        {
            return Ok((message, false));
        }
    }
    if tally.stats.iter().any(|stats| stats.crashed > 0) {
        note = Some(
            "A candidate crashed or timed out on an example, so no random inputs were run."
                .to_string(),
        );
    } else if let Some(generator) = &plan.generator {
        for seed in 1..=plan.seeds {
            if runner.exhausted() {
                note = Some(format!(
                    "Stopped at the time or run limit after {} of {} seeds.",
                    seed - 1,
                    plan.seeds
                ));
                break;
            }
            if tally.stats.iter().all(|stats| stats.crashed >= MAX_CRASHES) {
                break;
            }
            let seed_text = format!("{seed}\n");
            let input = match runner.run(generator, &seed_text).await?.0 {
                Run::Ok(input) if input.len() <= MAX_INPUT_BYTES => input,
                Run::Ok(_) => {
                    let detail = "it printed more than 64 KiB";
                    return Ok((
                        helper_error("generator", generator, detail, &seed_text),
                        false,
                    ));
                }
                Run::Crash { detail, .. } => {
                    return Ok((
                        helper_error("generator", generator, &detail, &seed_text),
                        false,
                    ));
                }
            };
            tried.1 += 1;
            if let Err(message) =
                judge(&mut runner, plan, params.compare, &input, None, &mut tally).await?
            {
                return Ok((message, false));
            }
        }
    }
    Ok(render(plan, &tally, tried, note))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comparison_modes() {
        assert!(outputs_match(Compare::Lines, "1 2\n3\n", "1 2  \n3\n\n"));
        assert!(!outputs_match(Compare::Lines, "1 2", "1  2"));
        assert!(outputs_match(Compare::Tokens, "1 2", "1\n2"));
        assert!(outputs_match(Compare::Float, "0.3333333", "0.33333334"));
        assert!(!outputs_match(Compare::Float, "0.3", "0.31"));
        assert!(!outputs_match(Compare::Float, "a", "b"));
    }

    #[test]
    fn command_starts_with_the_user_command() {
        let command = command_for("python {file}", "a/sol.py", ".wa-check-1");
        assert!(
            command.starts_with("python \"a/sol.py\" < \".wa-check-1/in.txt\""),
            "{command}"
        );
    }
}
