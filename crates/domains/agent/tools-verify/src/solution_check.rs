//! `solution_check` (FW2): chạy các lời giải stdin/stdout trên ví dụ và đầu
//! vào sinh ngẫu nhiên, so với đáp án, bản vét cạn hoặc so với nhau, rồi trả
//! ca sai NHỎ NHẤT tìm được.
//!
//! Model gọi nó như một lệnh của `run_command` chứ không phải tool riêng:
//! model đã quen gọi `run_command` thì không chuyển sang tool khác (FW8).
//! Lệnh đó không tới shell; chỉ từng lệnh chạy lời giải mới tới.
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
use serde::Deserialize;
use serde_json::{Value, json};

use windagent_agent_api::item::Item;
use windagent_agent_api::tool::{
    FileActionKind, Tool, ToolContext, ToolManifest, ToolOutcome, ToolProfile, file_action,
};
use windagent_tools_exec::exec_tool::{RunCommand, python_stub_hint, real_python};
use windagent_tools_exec::output::head_tail;

/// Từ đầu lệnh mà `run_command` chuyển cho phần kiểm.
pub const COMMAND_WORD: &str = "solution_check";
const RUN_COMMAND: &str = "run_command";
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

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Example {
    input: String,
    #[serde(default, alias = "output")]
    expected: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Compare {
    /// Ignore trailing whitespace.
    #[default]
    Lines,
    /// Compare whitespace-separated tokens.
    Tokens,
    /// Tokens, numbers within 1e-6.
    Float,
}

#[derive(Debug, Default, PartialEq)]
struct Flags {
    candidates: Vec<String>,
    run: String,
    examples_file: Option<String>,
    generator: Option<String>,
    brute: Option<String>,
    checker: Option<String>,
    seeds: Option<u64>,
    time_limit_s: Option<u64>,
    total_timeout_s: Option<u64>,
    compare: Compare,
    /// `--help` hoặc không tham số: chỉ trả cách dùng.
    help: bool,
}

struct Params {
    flags: Flags,
    examples: Vec<Example>,
}

const EXAMPLE_CALL: &str =
    "solution_check --brute .windagent/tmp/brute.py --gen .windagent/tmp/gen.py solution.py";

/// Trả cho `--help`; không phải lỗi, không tính vào số lần kiểm.
const HELP: &str = "solution_check [--brute f] [--gen f] [--examples f.json] [--checker f] [--run \"cmd {file}\"] [--compare lines|tokens|float] [--seeds N] [--time-limit S] solution...\n--gen reads a seed from stdin and prints one input; --brute is an obviously correct solution; --examples is a list of {\"input\",\"expected\"}. Give --gen or --examples. --run is only needed for files that are not .py. Example:\n";

/// Thêm vào kết quả của lệnh shell có nhắc tên mà không phải lời gọi, ví dụ
/// `which solution_check`.
const NOT_IN_SHELL: &str = "\nNote: solution_check is available. The host runs it, not a shell, so make it the whole command, for example: ";

/// Đứng trên PATH khi lệnh shell nhắc tên, để `which`, `command -v` và `type`
/// thấy lệnh, còn lời gọi nằm trong lệnh ghép nhận cách gọi đúng thay vì
/// "command not found". Không chạy gì của lời giải.
const STUB: &str = "#!/bin/sh\necho 'solution_check is available, but the host runs it: make it the whole run_command (no cd, ; or && around it), e.g. solution_check --brute brute.py --gen gen.py solution.py'\nexit 2\n";

/// Ghi stub vào thư mục tạm riêng của lần gọi.
fn stub_dir(ctx: &ToolContext) -> Option<Scratch> {
    let dir = Scratch(
        ctx.workspace
            .display_root()
            .join(format!("{}-bin", scratch_name(ctx))),
    );
    std::fs::create_dir_all(&dir.0).ok()?;
    let file = dir.0.join(COMMAND_WORD);
    std::fs::write(&file, STUB).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).ok()?;
    }
    Some(dir)
}

/// Lỗi một dòng kèm một lời gọi đúng.
fn usage(problem: &str) -> String {
    format!("solution_check: {problem}. Example: {EXAMPLE_CALL}")
}

/// Tách một lời gọi đơn thành các từ. Ký tự điều khiển shell ngoài dấu nháy
/// làm cả lệnh bị từ chối: không có shell nào đọc dòng này.
fn words(command: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    let command = command.trim();
    let mut chars = command.char_indices().peekable();
    while let Some((index, character)) = chars.next() {
        // Đuôi chỉ cắt output bị bỏ, không bao giờ được chạy.
        let rest = &command[index..];
        if quote.is_none()
            && (character == '|' || (word.is_none() && rest.starts_with("2>&1")))
            && only_trims_output(rest)
        {
            break;
        }
        match (quote, character) {
            (Some(open), _) if character == open => quote = None,
            (Some('"'), '\\') if matches!(chars.peek(), Some((_, '"' | '\\'))) => {
                word.get_or_insert_default()
                    .extend(chars.next().map(|(_, next)| next));
            }
            (Some(_), _) => word.get_or_insert_default().push(character),
            (None, '\'' | '"') => {
                quote = Some(character);
                word.get_or_insert_default();
            }
            (None, ';' | '|' | '&' | '>' | '<' | '$' | '`' | '\n' | '\r') => {
                return Err(usage(
                    "it must be the whole command, without ; | & > < $ ` or new lines",
                ));
            }
            (None, _) if character.is_whitespace() => words.extend(word.take()),
            (None, _) => word.get_or_insert_default().push(character),
        }
    }
    if quote.is_some() {
        return Err(usage("unclosed quote"));
    }
    words.extend(word);
    Ok(words)
}

/// `tail` chỉ gồm `2>&1`, `| head`, `| tail` (chỉ cờ số, không tệp) và `| cat`.
fn only_trims_output(tail: &str) -> bool {
    if tail.contains(['\n', '\r']) {
        return false;
    }
    let spaced = tail.replace('|', " | ");
    let mut words = spaced.split_whitespace().peekable();
    while let Some(word) = words.next() {
        match word {
            "2>&1" => {}
            "|" => match words.next() {
                Some("cat") => {}
                Some("head" | "tail") => while words.next_if(|word| is_count(word)).is_some() {},
                _ => return false,
            },
            _ => return false,
        }
    }
    true
}

/// `-n`, `-c`, `-40`, `40`, `+5`, `-n40`, `--lines=40`, `--bytes=40`.
fn is_count(word: &str) -> bool {
    let number = word
        .strip_prefix("--lines=")
        .or_else(|| word.strip_prefix("--bytes="))
        .unwrap_or_else(|| {
            let flag = word.strip_prefix(['-', '+']).unwrap_or(word);
            let count = flag.strip_prefix(['n', 'c']).unwrap_or(flag);
            count.strip_prefix('+').unwrap_or(count)
        });
    number.bytes().all(|byte| byte.is_ascii_digit()) && !word.is_empty()
}

/// Lệnh có nhắc `solution_check` như một từ riêng (không phải tên tệp).
fn mentions_command(command: &str) -> bool {
    let part_of_name = |next: char| next.is_alphanumeric() || "_-./\\".contains(next);
    command.match_indices(COMMAND_WORD).any(|(start, word)| {
        !command[..start].ends_with(part_of_name)
            && !command[start + word.len()..].starts_with(part_of_name)
    })
}

/// `None` khi `command` không bắt đầu bằng từ `solution_check`.
fn parse_command(command: &str) -> Option<Result<Flags, String>> {
    let rest = command.trim_start().strip_prefix(COMMAND_WORD)?;
    if rest.starts_with(|next: char| !next.is_whitespace() && !";|&<>".contains(next)) {
        return None;
    }
    Some(parse_flags(rest))
}

fn parse_flags(rest: &str) -> Result<Flags, String> {
    let mut flags = Flags::default();
    let words = words(rest)?;
    if words.is_empty() || words.iter().any(|word| word == "--help" || word == "-h") {
        flags.help = true;
        return Ok(flags);
    }
    let mut words = words.into_iter();
    while let Some(word) = words.next() {
        if !word.starts_with('-') {
            flags.candidates.push(word);
            continue;
        }
        let (name, inline) = match word.split_once('=') {
            Some((name, value)) => (name.to_string(), Some(value.to_string())),
            None => (word, None),
        };
        const NAMES: &[&str] = &[
            "--run",
            "--brute",
            "--gen",
            "--examples",
            "--checker",
            "--compare",
            "--seeds",
            "--time-limit",
        ];
        if !NAMES.contains(&name.as_str()) {
            return Err(usage(&format!("unknown flag {name}")));
        }
        let Some(value) = inline.or_else(|| words.next()) else {
            return Err(usage(&format!("{name} needs a value")));
        };
        let number = || {
            value
                .parse::<u64>()
                .map_err(|_| usage(&format!("{name} needs a whole number")))
        };
        match name.as_str() {
            "--seeds" => flags.seeds = Some(number()?),
            "--time-limit" => flags.time_limit_s = Some(number()?),
            "--compare" => {
                flags.compare = match value.as_str() {
                    "lines" => Compare::Lines,
                    "tokens" => Compare::Tokens,
                    "float" => Compare::Float,
                    _ => return Err(usage("--compare is lines, tokens or float")),
                }
            }
            "--run" => flags.run = value,
            "--brute" => flags.brute = Some(value),
            "--gen" => flags.generator = Some(value),
            "--examples" => flags.examples_file = Some(value),
            _ => flags.checker = Some(value),
        }
    }
    Ok(flags)
}

/// Đọc `--examples` qua cùng cổng đường dẫn và tệp bí mật như `read_file`.
/// Lỗi không lặp lại nội dung tệp.
fn params(ctx: &ToolContext, mut flags: Flags, timeout_s: Option<u64>) -> Result<Params, String> {
    flags.total_timeout_s = timeout_s;
    let examples = match &flags.examples_file {
        None => Vec::new(),
        Some(raw) => {
            let path = workspace_file(ctx, raw)?;
            let resolved = ctx.resolve(&path).map_err(|error| error.to_string())?;
            let limit = (MAX_EXAMPLES * MAX_INPUT_BYTES * 2) as u64;
            std::fs::metadata(&resolved.absolute)
                .ok()
                .filter(|meta| meta.len() <= limit)
                .and_then(|_| std::fs::read(&resolved.absolute).ok())
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .ok_or_else(|| {
                    usage(&format!(
                        "{path} must be a JSON list of {{\"input\", \"expected\"}}"
                    ))
                })?
        }
    };
    Ok(Params { flags, examples })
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
                    // Báo cáo kiểm bắt đầu bằng dấu này; output lệnh thường
                    // bắt đầu bằng `exit code:`.
                    && windagent_agent_context::untrusted::strip_untrusted(text).starts_with("[check ")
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

fn supported(ctx: &ToolContext) -> Result<(), String> {
    if ctx.vm.is_some() {
        return Err(
            "solution_check is not supported in a VM session yet; test with run_command."
                .to_string(),
        );
    }
    if !ctx.session.is_guest_mode()
        && windagent_exec::default_shell() != windagent_exec::Shell::Bash
    {
        return Err("solution_check needs Git Bash, which was not found.".to_string());
    }
    Ok(())
}

/// Tên lệnh Python chạy được trên máy này.
fn default_python() -> &'static str {
    if !cfg!(windows) {
        return "python3";
    }
    std::env::var_os("PATH")
        .and_then(|path| real_python(&path))
        .unwrap_or("python")
}

/// Câu cho preamble worker viết mã: tên và phiên bản Python chạy được. Hỏi
/// một lần cho cả tiến trình.
pub fn python_note() -> Option<&'static str> {
    static NOTE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    NOTE.get_or_init(|| {
        let name = default_python();
        let mut command = std::process::Command::new(name);
        command.arg("--version");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let output = command.output().ok().filter(|out| out.status.success())?;
        let version = String::from_utf8_lossy(&output.stdout);
        let version = version.trim().strip_prefix("Python ")?;
        Some(format!(" Python is `{name}` ({version})."))
    })
    .as_deref()
}

/// Lệnh chạy và các lời giải, sau khi điền phần model bỏ trống: `.py` không
/// cần `--run`; tên tệp lời giải viết thẳng trong `--run` được hiểu là
/// `{file}`. Lệnh thu được vẫn qua quyền như mọi lệnh khác.
fn run_and_candidates(ctx: &ToolContext, flags: &Flags) -> Result<(String, Vec<String>), String> {
    let mut run = flags.run.trim().to_string();
    let mut candidates = flags.candidates.clone();
    let helpers = [&flags.generator, &flags.brute, &flags.checker];
    let plain = |word: &str| {
        let path = word.trim_matches(['"', '\'']).replace('\\', "/");
        path.strip_prefix("./").unwrap_or(&path).to_string()
    };
    if run.is_empty() {
        let mut programs = candidates.iter().chain(helpers.into_iter().flatten());
        if !programs.all(|file| file.to_ascii_lowercase().ends_with(".py")) {
            return Err(usage(
                "--run is missing (only .py files can leave it out), e.g. --run \"node {file}\"",
            ));
        }
        run = format!("{} {{file}}", default_python());
    } else if !run.contains("{file}") {
        let is_helper = |path: &str| {
            helpers
                .iter()
                .any(|h| h.as_deref().map(plain).as_deref() == Some(path))
        };
        let mut words: Vec<String> = run.split(' ').map(str::to_string).collect();
        let named: Vec<usize> = (0..words.len())
            .filter(|&at| {
                let path = plain(&words[at]);
                if candidates.is_empty() {
                    !is_helper(&path) && workspace_file(ctx, &path).is_ok()
                } else {
                    candidates.iter().any(|file| plain(file) == path)
                }
            })
            .collect();
        if let [at] = named[..] {
            if candidates.is_empty() {
                candidates.push(plain(&words[at]));
            }
            words[at] = "{file}".to_string();
            run = words.join(" ");
        }
    }
    Ok((run, candidates))
}

fn plan(ctx: &ToolContext, params: &Params) -> Result<Plan, String> {
    let Params { flags, examples } = params;
    let (run, candidates) = run_and_candidates(ctx, flags)?;
    if candidates.is_empty() || candidates.len() > MAX_CANDIDATES {
        return Err(usage(&format!("give 1 to {MAX_CANDIDATES} solution files")));
    }
    if !run.contains("{file}") {
        return Err(usage("--run must contain {file}"));
    }
    if examples.len() > MAX_EXAMPLES {
        return Err(format!("Give at most {MAX_EXAMPLES} examples."));
    }
    if examples.iter().any(|e| e.input.len() > MAX_INPUT_BYTES) {
        return Err("An example input is larger than 64 KiB.".to_string());
    }
    if examples.is_empty() && flags.generator.is_none() {
        return Err(usage("give --examples or --gen"));
    }
    let dir = scratch_name(ctx);
    let program = |raw: &str| -> Result<Program, String> {
        let file = workspace_file(ctx, raw)?;
        Ok(Program {
            command: command_for(&run, &file, &dir),
            name: file,
        })
    };
    let optional = |raw: &Option<String>| raw.as_deref().map(program).transpose();
    Ok(Plan {
        candidates: candidates
            .iter()
            .map(|raw| program(raw))
            .collect::<Result<_, _>>()?,
        generator: optional(&flags.generator)?,
        brute: optional(&flags.brute)?,
        checker: optional(&flags.checker)?,
        time_limit_s: flags
            .time_limit_s
            .unwrap_or(DEFAULT_TIME_LIMIT_S)
            .clamp(1, MAX_TIME_LIMIT_S),
        total: Duration::from_secs(
            flags
                .total_timeout_s
                .unwrap_or(DEFAULT_TOTAL_S)
                .clamp(1, MAX_TOTAL_S),
        ),
        seeds: flags.seeds.unwrap_or(DEFAULT_SEEDS).min(MAX_SEEDS),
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
            None,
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

/// Trả khi mọi lời giải chỉ là bản chép của `--brute`.
const COPIED_BRUTE: &str = "WARNING: the --brute file is the same code as the solution (ignoring whitespace), so comparing them proves nothing. Nothing was run and this call does not count. Write the brute force with a different, simpler method, or drop --brute and give --examples with expected outputs.";

/// Ứng viên có nội dung trùng `--brute` (bỏ mọi khoảng trắng). Rỗng khi bản
/// vét cạn không làm chuẩn: có checker, hoặc mọi đầu vào đã có đáp án.
fn copies_of_brute<'a>(ctx: &ToolContext, params: &Params, plan: &'a Plan) -> Vec<&'a str> {
    let used = plan.generator.is_some() || params.examples.iter().any(|e| e.expected.is_none());
    let Some(brute) = plan
        .brute
        .as_ref()
        .filter(|_| used && plan.checker.is_none())
    else {
        return Vec::new();
    };
    let code = |program: &Program| {
        let mut bytes = std::fs::read(ctx.workspace.display_root().join(&program.name)).ok()?;
        bytes.retain(|byte| !byte.is_ascii_whitespace());
        Some(bytes)
    };
    let Some(reference) = code(brute) else {
        return Vec::new();
    };
    plan.candidates
        .iter()
        .filter(|candidate| code(candidate).as_ref() == Some(&reference))
        .map(|candidate| candidate.name.as_str())
        .collect()
}

/// Đoạn thêm vào mô tả `run_command` của worker viết mã.
const DESCRIPTION: &str = " To test code that reads stdin and writes stdout (do this before reporting an algorithm done, instead of writing your own compare script), make the whole command one solution_check call; the host runs it, not a shell. Copy and adapt: `solution_check --brute .windagent/tmp/brute.py --gen .windagent/tmp/gen.py solution.py`. --gen reads a seed from stdin and prints one input; --brute is an obviously correct solution. Files other than .py also need --run \"cmd {file}\". Also --examples ex.json (list of {\"input\",\"expected\"}), --checker f, --compare lines|tokens|float, --seeds N, --time-limit S. It returns the smallest failing input, the slowest run and runtime errors; agreement alone is not proof. At most 4 checks per task; no pipes, redirects or cd around it.";

/// `run_command` của worker viết mã: thêm lệnh `solution_check`.
pub struct RunCommandWithCheck;

fn command_of(args: &Value) -> Option<Result<Flags, String>> {
    parse_command(args.get("command")?.as_str()?)
}

/// `cwd` khác gốc workspace thì đường dẫn lời giải sẽ bị hiểu khác.
fn root_cwd(args: &Value) -> Result<(), String> {
    match args.get("cwd").and_then(Value::as_str) {
        None | Some("" | ".") => Ok(()),
        Some(_) => Err(usage(
            "leave cwd unset; paths are relative to the workspace",
        )),
    }
}

impl Tool for RunCommandWithCheck {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| {
            let mut manifest = RunCommand.manifest().clone();
            manifest.description.push_str(DESCRIPTION);
            manifest
        })
    }

    fn description_in(&self, profile: ToolProfile, vm: bool) -> String {
        let mut text = RunCommand.description_in(profile, vm);
        // Máy ảo chưa hỗ trợ nên không quảng bá.
        if !vm {
            text.push_str(DESCRIPTION);
        }
        text
    }

    fn provides(&self, name: &str) -> bool {
        name == COMMAND_WORD
    }

    fn actions(
        &self,
        args: &Value,
        ctx: &ToolContext,
    ) -> Result<Vec<windagent_policy_api::Action>, String> {
        let Some(flags) = command_of(args) else {
            return RunCommand.actions(args, ctx);
        };
        let flags = flags?;
        supported(ctx)?;
        if flags.help {
            return Ok(vec![windagent_policy_api::Action::Other]);
        }
        root_cwd(args)?;
        let mut actions = Vec::new();
        if let Some(path) = &flags.examples_file {
            actions.push(file_action(&*ctx.workspace, path, FileActionKind::Read)?);
        }
        // Tệp bí mật chỉ đọc được sau khi duyệt, nên ở đây chưa mở ví dụ: các
        // lệnh chạy không phụ thuộc nội dung của nó.
        let has_examples = flags.examples_file.is_some();
        let plan = plan(
            ctx,
            &Params {
                flags,
                examples: has_examples
                    .then(|| Example {
                        input: String::new(),
                        expected: None,
                    })
                    .into_iter()
                    .collect(),
            },
        )?;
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
            let Some(flags) = command_of(&args) else {
                let command = args.get("command").and_then(Value::as_str);
                let mentioned = command.is_some_and(mentions_command) && supported(ctx).is_ok();
                let stub = mentioned.then(|| stub_dir(ctx)).flatten();
                let prefix = stub.as_ref().map(|dir| dir.0.as_path());
                let mut outcome = RunCommand::execute_limited(ctx, args, None, prefix).await;
                if mentioned && !outcome.cancelled {
                    outcome.text.push_str(NOT_IN_SHELL);
                    outcome.text.push_str(EXAMPLE_CALL);
                }
                return outcome;
            };
            if flags.as_ref().is_ok_and(|flags| flags.help) {
                return match supported(ctx) {
                    Ok(()) => ToolOutcome::ok(format!("{HELP}{EXAMPLE_CALL}")),
                    Err(message) => ToolOutcome::error(message),
                };
            }
            let done = checks_done(ctx, RUN_COMMAND);
            if done >= MAX_CHECKS {
                return ToolOutcome::error(format!(
                    "No checks left ({MAX_CHECKS} used). Answer with the best version that passed, not necessarily the latest edit."
                ));
            }
            let timeout_s = args.get("timeout_s").and_then(Value::as_u64);
            let prepared = flags.and_then(|flags| {
                supported(ctx)?;
                root_cwd(&args)?;
                let params = params(ctx, flags, timeout_s)?;
                let plan = plan(ctx, &params)?;
                Ok((params, plan))
            });
            let (params, plan) = match prepared {
                Ok(prepared) => prepared,
                Err(message) => return ToolOutcome::error(message),
            };
            let copies = copies_of_brute(ctx, &params, &plan);
            // Không mở đầu bằng `[check ` nên không tính là một lần kiểm.
            if copies.len() == plan.candidates.len() {
                return ToolOutcome::error(COPIED_BRUTE);
            }
            match check(ctx, &params, &plan).await {
                Ok((body, ok)) => {
                    let mut text = format!("[check {}/{MAX_CHECKS}]\n{body}", done + 1);
                    if !copies.is_empty() {
                        text.push_str(&format!(
                            "\nWARNING: {} is the same code as --brute, so its result proves nothing.",
                            copies.join(", ")
                        ));
                    }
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

async fn check(ctx: &ToolContext, params: &Params, plan: &Plan) -> Result<(String, bool), Abort> {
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
            params.flags.compare,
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
            if let Err(message) = judge(
                &mut runner,
                plan,
                params.flags.compare,
                &input,
                None,
                &mut tally,
            )
            .await?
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
    fn only_a_single_plain_call_is_parsed() {
        let parse = |command: &str| parse_command(command).expect("check command");
        assert_eq!(
            parse(
                "solution_check --run \"python {file}\" --brute=b.py --gen 'g en.py' --seeds 5 s.py"
            ),
            Ok(Flags {
                candidates: vec!["s.py".to_string()],
                run: "python {file}".to_string(),
                brute: Some("b.py".to_string()),
                generator: Some("g en.py".to_string()),
                seeds: Some(5),
                ..Flags::default()
            })
        );
        for bad in [
            "solution_check --run x s.py; rm -rf .",
            "solution_check --run x s.py | tee log",
            "solution_check --run x s.py && echo",
            "solution_check --run x s.py > out",
            "solution_check --run x s.py | head; rm x",
            "solution_check --run x s.py | head && rm x",
            "solution_check --run x s.py | head || rm x",
            "solution_check --run x s.py | head | sh",
            "solution_check --run x s.py | head $(rm x)",
            "solution_check --run x s.py | head secret.txt",
            "solution_check --run x s.py | cat > out",
            "solution_check --run x s.py 2>&1; rm x",
            "solution_check --run x s.py 2>&1\nrm x",
            "solution_check --run x s.py | head\nrm x",
            "solution_check --run x $(rm a)",
            "solution_check --run x `rm a`",
            "solution_check --run x s.py\nrm a",
            "solution_check;rm a",
            "solution_check --run \"x",
            "solution_check --wat 1 s.py",
        ] {
            let error = parse(bad).expect_err(bad);
            assert!(error.contains("Example: solution_check --brute"), "{error}");
            assert!(!error.contains('\n'), "{error}");
        }
        for other in ["echo solution_check", "solution_checker", "cargo test"] {
            assert!(parse_command(other).is_none(), "{other}");
        }
        for tail in [
            "2>&1",
            "| head",
            "|head -40",
            "2>&1 | head -n 50",
            "| tail -n+2 | cat",
            "2>&1|tail --lines=5",
        ] {
            let flags = parse(&format!("solution_check --run x s.py {tail}")).expect(tail);
            assert_eq!(flags.candidates, ["s.py"], "{tail}");
        }
        for help in [
            "solution_check",
            "solution_check --help 2>&1 | head -40",
            "solution_check 2>&1 | head -40",
            "solution_check|head",
            "solution_check -h",
        ] {
            assert!(parse(help).expect(help).help, "{help}");
        }
    }

    #[test]
    fn a_mention_is_a_whole_word() {
        for yes in [
            "which solution_check",
            "command -v solution_check",
            "type solution_check; which solution_check && solution_check --help",
            "cd x && solution_check s.py",
        ] {
            assert!(mentions_command(yes), "{yes}");
        }
        for no in [
            "cat solution_check.rs",
            "ls tools/solution_check",
            "solution_checker",
        ] {
            assert!(!mentions_command(no), "{no}");
        }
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
