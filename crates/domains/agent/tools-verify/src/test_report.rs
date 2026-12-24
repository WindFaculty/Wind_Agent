//! Báo cáo test có cấu trúc và nhận diện runner (M4 P3.3, A3 §4 Phase
//! A3-3): dựng lệnh hẹp nhất cho từng runner, parse output thành số đếm
//! và danh sách lỗi để `run_tests` trả kết quả gọn thay vì cả log thô.
//!
//! Parser chỉ tư vấn: exit code của runner mới là quyền uy, nhưng
//! "0 collected" không bao giờ được tính là pass. Output ANSI được bỏ
//! bằng [`windagent_tools_exec::output::strip_ansi`] (P3.2) trước khi parse.

use std::collections::BTreeSet;
use std::path::Path;

/// Runner được hỗ trợ; `Generic` là dự phòng khi output không khớp mẫu
/// nào (vẫn giữ exit code qua `is_failure` ở tầng tool).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Runner {
    Pytest,
    Go,
    Cargo,
    Jest,
    Vitest,
    Mocha,
    Npm,
    Make,
    Generic,
}

impl Runner {
    /// Nhãn một chữ đưa vào dòng `TESTS:` và text hướng model.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Pytest => "pytest",
            Self::Go => "go",
            Self::Cargo => "cargo",
            Self::Jest => "jest",
            Self::Vitest => "vitest",
            Self::Mocha => "mocha",
            Self::Npm => "npm",
            Self::Make => "make",
            Self::Generic => "generic",
        }
    }

    /// Binary trên PATH để chạy runner này (rỗng cho `Generic`).
    #[must_use]
    pub fn binary(self) -> &'static str {
        match self {
            Self::Pytest => "python",
            Self::Go => "go",
            Self::Cargo => "cargo",
            Self::Jest | Self::Vitest | Self::Mocha => "npx",
            Self::Npm => "npm",
            Self::Make => "make",
            Self::Generic => "",
        }
    }

    /// Giá trị tham số `runner` tường minh của tool.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "pytest" => Some(Self::Pytest),
            "go" => Some(Self::Go),
            "cargo" => Some(Self::Cargo),
            "jest" => Some(Self::Jest),
            "vitest" => Some(Self::Vitest),
            "mocha" => Some(Self::Mocha),
            "npm" => Some(Self::Npm),
            "make" => Some(Self::Make),
            "generic" => Some(Self::Generic),
            _ => None,
        }
    }
}

/// Một dòng lỗi đã nhận diện, giữ nguyên văn (đã trim và cắt 300 ký tự).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub text: String,
}

/// Báo cáo đã parse của một lần chạy test. Số đếm là tư vấn (parser
/// advisory); `zero_collected` mới là tín hiệu cứng: không test nào chạy
/// thì không có gì được chứng minh, kể cả khi exit code bằng 0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestReport {
    pub runner: Runner,
    pub passed: u64,
    pub failed: u64,
    pub skipped: u64,
    pub errors: u64,
    pub ignored: u64,
    /// Tổng số test đã chọn được khi suy ra được; 0 khi không rõ hoặc
    /// thực sự không có test nào (xem `zero_collected`).
    pub collected: usize,
    pub failures: Vec<Failure>,
    pub zero_collected: bool,
    /// Dòng `TESTS: <runner>: ...` sẵn sàng in.
    pub summary_line: String,
}

impl TestReport {
    /// Lỗi khi: 0 collected, có failed/errors, hoặc exit code khác 0.
    /// Exit `None` (timeout/không rõ) tự nó không kết luận ở tầng này —
    /// `run_tests` xử lý timeout riêng; exit 0 với output không parse
    /// được cũng không bị kết tội vì parser chỉ là tư vấn.
    #[must_use]
    pub fn is_failure(&self, exit_code: Option<i64>) -> bool {
        self.zero_collected
            || self.failed > 0
            || self.errors > 0
            || exit_code.is_some_and(|code| code != 0)
    }
}

/// Số dòng lỗi giữ lại trong report (render ở `run_tests` còn cắt tiếp
/// theo `max_failures`).
const MAX_PARSED_FAILURES: usize = 200;
const FAILURE_LINE_MAX_CHARS: usize = 300;

/// Parse `text` theo `runner` tường minh; `Npm`/`Make`/`Generic` thử các
/// mẫu của runner con (npm thường bọc jest/mocha/...) rồi rơi về generic.
#[must_use]
pub fn parse(runner: Runner, text: &str) -> TestReport {
    let cleaned = windagent_tools_exec::output::strip_ansi(text).into_owned();
    let lines: Vec<&str> = cleaned.lines().collect();
    let mut report = match runner {
        Runner::Pytest => parse_pytest(&lines).unwrap_or_else(|| generic_report(&lines, runner)),
        Runner::Go => parse_go(&lines).unwrap_or_else(|| generic_report(&lines, runner)),
        Runner::Cargo => parse_cargo(&lines).unwrap_or_else(|| generic_report(&lines, runner)),
        Runner::Jest | Runner::Vitest => {
            parse_jest_vitest(&lines, runner).unwrap_or_else(|| generic_report(&lines, runner))
        }
        Runner::Mocha => parse_mocha(&lines).unwrap_or_else(|| generic_report(&lines, runner)),
        Runner::Npm | Runner::Make | Runner::Generic => parse_wrapped(&lines, runner),
    };
    report.summary_line = compose_summary_line(&report);
    report
}

/// Lệnh hẹp nhất cho runner: tệp đã chọn (scope) hoặc `path`, bộ lọc tên
/// `name` theo cú pháp của từng runner. Không có đích thì chạy toàn bộ.
#[must_use]
pub fn build_command(
    runner: Runner,
    path: Option<&str>,
    name: Option<&str>,
    scope_files: &[String],
) -> String {
    let name = name.map(str::trim).filter(|value| !value.is_empty());
    let targets: Vec<String> = if !scope_files.is_empty() {
        scope_files.to_vec()
    } else {
        path.map(str::to_string).into_iter().collect()
    };
    let join_targets = |values: &[String]| {
        values
            .iter()
            .map(|value| quote_arg(value))
            .collect::<Vec<_>>()
            .join(" ")
    };
    match runner {
        Runner::Pytest => {
            let mut command = String::from("python -m pytest");
            if !targets.is_empty() {
                command.push(' ');
                command.push_str(&join_targets(&targets));
            }
            if let Some(name) = name {
                command.push_str(" -k ");
                command.push_str(&quote_arg(name));
            }
            command.push_str(" -q --tb=short");
            command
        }
        Runner::Go => {
            let packages: Vec<String> = targets.iter().map(|target| go_package(target)).collect();
            let packages = dedup_preserving(&packages);
            let mut command = String::from("go test");
            if !packages.is_empty() {
                command.push(' ');
                command.push_str(&join_targets(&packages));
            }
            if let Some(name) = name {
                command.push_str(" -run ");
                command.push_str(&quote_arg(name));
            }
            command.push_str(" -count=1");
            command
        }
        Runner::Cargo => {
            // cargo chỉ lọc theo một tên; nhiều tệp đã chạm thì chạy cả bộ.
            let filter: Option<String> = match name {
                Some(name) => Some(name.to_string()),
                None if targets.len() == 1 => targets[0]
                    .rsplit(['/', '\\'])
                    .next()
                    .and_then(|file| file.rsplit_once('.'))
                    .map(|(stem, _)| stem.to_string())
                    .filter(|stem| !stem.is_empty()),
                None if !targets.is_empty() => {
                    let stems: Vec<String> = targets
                        .iter()
                        .filter_map(|target| {
                            target
                                .rsplit(['/', '\\'])
                                .next()
                                .and_then(|file| file.rsplit_once('.'))
                                .map(|(stem, _)| stem.to_string())
                                .filter(|stem| !stem.is_empty())
                        })
                        .collect();
                    let unique = dedup_preserving(&stems);
                    (unique.len() == 1).then(|| unique[0].clone())
                }
                None => None,
            };
            match filter {
                Some(filter) => format!("cargo test {}", quote_arg(&filter)),
                None => "cargo test".to_string(),
            }
        }
        Runner::Jest => {
            let mut command = String::from("npx jest");
            if !targets.is_empty() {
                command.push(' ');
                command.push_str(&join_targets(&targets));
            }
            if let Some(name) = name {
                command.push_str(" -t ");
                command.push_str(&quote_arg(name));
            }
            command
        }
        Runner::Vitest => {
            let mut command = String::from("npx vitest run");
            if !targets.is_empty() {
                command.push(' ');
                command.push_str(&join_targets(&targets));
            }
            if let Some(name) = name {
                command.push_str(" -t ");
                command.push_str(&quote_arg(name));
            }
            command
        }
        Runner::Mocha => {
            let mut command = String::from("npx mocha");
            if !targets.is_empty() {
                command.push(' ');
                command.push_str(&join_targets(&targets));
            }
            if let Some(name) = name {
                command.push_str(" --grep ");
                command.push_str(&quote_arg(name));
            }
            command
        }
        Runner::Npm => {
            let mut extras: Vec<String> = targets.clone();
            if let Some(name) = name {
                extras.push(name.to_string());
            }
            if extras.is_empty() {
                "npm test".to_string()
            } else {
                format!("npm test -- {}", join_targets(&extras))
            }
        }
        Runner::Make => "make test".to_string(),
        Runner::Generic => String::new(),
    }
}

/// Nhận diện runner tại thư mục gốc của repo, thứ tự ưu tiên: `go.mod`,
/// `Cargo.toml`, `pyproject.toml`/`pytest.ini`/`tox.ini`, `package.json`
/// (config/deps jest/vitest/mocha, cuối cùng là script `test`), `Makefile`
/// có target `test`. `None` khi không có dấu hiệu nào.
#[must_use]
pub fn detect_runner(root: &Path) -> Option<Runner> {
    let exists = |name: &str| root.join(name).exists();
    if exists("go.mod") {
        return Some(Runner::Go);
    }
    if exists("Cargo.toml") {
        return Some(Runner::Cargo);
    }
    if exists("pyproject.toml") || exists("pytest.ini") || exists("tox.ini") {
        return Some(Runner::Pytest);
    }
    if exists("package.json") {
        let has = |names: &[&str]| names.iter().any(|name| root.join(name).exists());
        if has(&[
            "vitest.config.ts",
            "vitest.config.js",
            "vitest.config.mts",
            "vitest.config.mjs",
        ]) {
            return Some(Runner::Vitest);
        }
        if has(&[
            "jest.config.ts",
            "jest.config.js",
            "jest.config.mjs",
            "jest.config.cjs",
            "jest.config.json",
        ]) {
            return Some(Runner::Jest);
        }
        let mocha_config = has(&[
            ".mocharc.json",
            ".mocharc.js",
            ".mocharc.cjs",
            ".mocharc.yml",
            ".mocharc.yaml",
        ]);
        if let Ok(raw) = std::fs::read_to_string(root.join("package.json"))
            && let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw)
        {
            let mut deps: BTreeSet<String> = BTreeSet::new();
            for section in ["dependencies", "devDependencies"] {
                if let Some(object) = value.get(section).and_then(serde_json::Value::as_object) {
                    deps.extend(object.keys().cloned());
                }
            }
            if deps.contains("vitest") {
                return Some(Runner::Vitest);
            }
            if deps.contains("jest") || deps.contains("@jest/core") {
                return Some(Runner::Jest);
            }
            if value.get("jest").is_some() {
                return Some(Runner::Jest);
            }
            if deps.contains("mocha") || value.get("mocha").is_some() || mocha_config {
                return Some(Runner::Mocha);
            }
            // package.json có mặt: script `test` (hoặc không) vẫn là
            // đường npm duy nhất ta suy ra được.
            return Some(Runner::Npm);
        }
        return Some(if mocha_config {
            Runner::Mocha
        } else {
            Runner::Npm
        });
    }
    for makefile in ["Makefile", "makefile", "GNUmakefile"] {
        if let Ok(raw) = std::fs::read_to_string(root.join(makefile)) {
            let has_test_target = raw.lines().any(|line| {
                !line.starts_with('\t')
                    && line
                        .split(':')
                        .next()
                        .is_some_and(|head| head.trim() == "test")
            });
            if has_test_target {
                return Some(Runner::Make);
            }
        }
    }
    None
}

/// Trừ các lỗi đã có trên cây pristine (baseline của `run_tests`): khớp
/// theo dòng lỗi đã chuẩn hoá khoảng trắng, giữ thứ tự hiện tại.
#[must_use]
pub fn subtract_baseline(current: &[Failure], pristine: &[Failure]) -> Vec<Failure> {
    let pristine_keys: BTreeSet<String> = pristine
        .iter()
        .map(|failure| normalize_failure_key(&failure.text))
        .collect();
    current
        .iter()
        .filter(|failure| !pristine_keys.contains(&normalize_failure_key(&failure.text)))
        .cloned()
        .collect()
}

fn normalize_failure_key(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Đoạn trích quanh lỗi đầu tiên (tối đa `max_lines` dòng kể từ dòng lỗi
/// đầu khớp), để model thấy nguyên nhân mà không cần đọc cả log. Khi
/// `failure_texts` rỗng, khớp dòng lỗi theo mẫu chung.
#[must_use]
pub fn first_failure_excerpt(
    text: &str,
    failure_texts: &[String],
    max_lines: usize,
) -> Vec<String> {
    let cleaned = windagent_tools_exec::output::strip_ansi(text).into_owned();
    let lines: Vec<&str> = cleaned.lines().collect();
    let start = lines.iter().position(|line| {
        let trimmed = line.trim();
        if failure_texts.is_empty() {
            is_generic_failure_line(trimmed)
        } else {
            failure_texts.iter().any(|failure| {
                trimmed == failure.trim()
                    || (!failure.trim().is_empty() && trimmed.contains(failure.trim()))
            })
        }
    });
    let Some(start) = start else {
        return Vec::new();
    };
    lines[start..]
        .iter()
        .take(max_lines)
        .map(|line| clip_line(line.trim_end()))
        .collect()
}

fn is_generic_failure_line(trimmed: &str) -> bool {
    trimmed.starts_with("FAILED ")
        || trimmed.starts_with("--- FAIL")
        || trimmed.contains("panic:")
        || trimmed.starts_with("error:")
        || trimmed.contains("AssertionError")
}

// ---------------------------------------------------------------------------
// Helpers đếm (cùng thuật toán "số đứng trước hậu tố" như output.rs của
// P3.2, viết cục bộ vì helper ở đó không công khai).
// ---------------------------------------------------------------------------

fn count_before(line: &str, suffix: &str) -> Option<u64> {
    let before = &line[..line.find(suffix)?];
    let bytes = before.as_bytes();
    let mut start = before.len();
    while start > 0 && (bytes[start - 1].is_ascii_digit() || bytes[start - 1] == b',') {
        start -= 1;
    }
    let digits = before[start..].trim_matches(',').replace(',', "");
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

fn count_kind(line: &str, kind: &str) -> Option<u64> {
    count_before(line, &format!(" {kind}"))
}

fn clip_line(line: &str) -> String {
    match line.char_indices().nth(FAILURE_LINE_MAX_CHARS) {
        Some((cut, _)) => format!(
            "{}… [line truncated; {} chars total]",
            &line[..cut],
            line.chars().count()
        ),
        None => line.to_string(),
    }
}

fn quote_arg(value: &str) -> String {
    let needs_quote = value.is_empty()
        || value.bytes().any(|byte| {
            !(byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'_' | b'-' | b'.' | b'/' | b':' | b'@' | b'%' | b'+' | b',' | b'=' | b'\\'
                ))
        });
    if needs_quote {
        format!("'{}'", value.replace('\'', "'\\''"))
    } else {
        value.to_string()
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

fn go_package(target: &str) -> String {
    let target = target.trim().trim_end_matches('/');
    if target.is_empty() {
        return ".".to_string();
    }
    if target.ends_with(".go") {
        return match target.rsplit_once('/') {
            Some(("", _)) | None => ".".to_string(),
            Some((parent, _)) => {
                if parent.starts_with('.') || parent.starts_with('/') {
                    parent.to_string()
                } else {
                    format!("./{parent}")
                }
            }
        };
    }
    if target == "." || target.starts_with('.') || target.starts_with('/') {
        target.to_string()
    } else {
        format!("./{target}")
    }
}

fn base_report(runner: Runner) -> TestReport {
    TestReport {
        runner,
        passed: 0,
        failed: 0,
        skipped: 0,
        errors: 0,
        ignored: 0,
        collected: 0,
        failures: Vec::new(),
        zero_collected: false,
        summary_line: String::new(),
    }
}

fn push_failure(report: &mut TestReport, text: &str) {
    if report.failures.len() >= MAX_PARSED_FAILURES {
        return;
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    let failure = Failure {
        text: clip_line(trimmed),
    };
    if !report.failures.contains(&failure) {
        report.failures.push(failure);
    }
}

fn compose_summary_line(report: &TestReport) -> String {
    let mut parts: Vec<String> = vec![
        format!("{} passed", report.passed),
        format!("{} failed", report.failed),
    ];
    if report.skipped > 0 {
        parts.push(format!("{} skipped", report.skipped));
    }
    if report.errors > 0 {
        parts.push(format!("{} errors", report.errors));
    }
    if report.ignored > 0 {
        parts.push(format!("{} ignored", report.ignored));
    }
    if report.passed == 0
        && report.failed == 0
        && report.skipped == 0
        && report.errors == 0
        && report.ignored == 0
    {
        return format!("TESTS: {}: no counts parsed", report.runner.label());
    }
    format!("TESTS: {}: {}", report.runner.label(), parts.join(", "))
}

/// Dấu hiệu 0 test hiển thị ở header/summary của runner, không cần tổng
/// đếm (pytest/mocha/jest). Cargo/go tự kiểm theo tổng của chúng.
fn looks_zero_collected(lines: &[&str]) -> bool {
    lines.iter().any(|line| {
        let lower = line.to_ascii_lowercase();
        lower.contains("no tests ran")
            || lower.contains("collected 0 items")
            || lower.contains("0 items collected")
            || lower.contains("no tests found")
    })
}

fn parse_pytest(lines: &[&str]) -> Option<TestReport> {
    let mut report = base_report(Runner::Pytest);
    let summary = lines.iter().rev().find(|line| {
        let trimmed = line.trim_start();
        (trimmed.starts_with('=')
            && (trimmed.contains(" passed")
                || trimmed.contains(" failed")
                || trimmed.contains(" error")
                || trimmed.contains("no tests ran")))
            || (trimmed.chars().next().is_some_and(|ch| ch.is_ascii_digit())
                && trimmed.contains(" in ")
                && (count_kind(trimmed, "passed").is_some()
                    || count_kind(trimmed, "failed").is_some()
                    || count_kind(trimmed, "deselected").is_some()))
    });
    // Header `collected N item(s)` cho tổng số test đã chọn.
    for line in lines {
        if let Some(total) = count_before(&line.to_ascii_lowercase(), " item") {
            report.collected = total as usize;
        }
    }
    if let Some(line) = summary {
        let passed = count_kind(line, "passed").unwrap_or(0);
        let xpassed = count_kind(line, "xpassed").unwrap_or(0);
        let failed = count_kind(line, "failed").unwrap_or(0);
        let skipped = count_kind(line, "skipped").unwrap_or(0);
        let xfailed = count_kind(line, "xfailed").unwrap_or(0);
        let errors = count_kind(line, "errors")
            .or_else(|| count_kind(line, "error"))
            .unwrap_or(0);
        report.passed = passed + xpassed;
        report.failed = failed;
        report.skipped = skipped + xfailed;
        report.errors = errors;
        if report.collected == 0 {
            report.collected = (passed + xpassed + failed + skipped + xfailed + errors) as usize;
        }
    }
    for line in lines {
        let trimmed = line.trim();
        if trimmed.starts_with("FAILED ") || trimmed.starts_with("ERROR ") {
            push_failure(&mut report, trimmed);
        } else if trimmed.starts_with('_')
            && trimmed.ends_with('_')
            && trimmed.len() > 3
            && trimmed.contains("test")
        {
            // Header mục traceback `_____ test_alpha _____` (khi không có
            // dòng FAILED ở summary ngắn với -q mặc định).
            push_failure(&mut report, trimmed.trim_matches('_').trim());
        }
    }
    report.zero_collected = looks_zero_collected(lines)
        || (report.collected == 0
            && summary.is_some()
            && report.passed == 0
            && report.failed == 0
            && report.errors == 0);
    if summary.is_none() && !report.zero_collected && report.failures.is_empty() {
        return None;
    }
    Some(report)
}

fn parse_go(lines: &[&str]) -> Option<TestReport> {
    let mut report = base_report(Runner::Go);
    let mut package_fail: Option<String> = None;
    let mut package_ok = false;
    let mut any_marker = false;
    for line in lines {
        let trimmed = line.trim();
        if trimmed.starts_with("=== RUN") {
            any_marker = true;
            report.collected += 1;
        } else if let Some(rest) = trimmed.strip_prefix("--- PASS:") {
            let _ = rest;
            any_marker = true;
            report.passed += 1;
        } else if trimmed.starts_with("--- FAIL:") {
            any_marker = true;
            report.failed += 1;
            push_failure(&mut report, trimmed);
        } else if trimmed.starts_with("--- SKIP:") {
            any_marker = true;
            report.skipped += 1;
        } else if trimmed == "FAIL" || trimmed.starts_with("FAIL\t") || trimmed.starts_with("FAIL ")
        {
            any_marker = true;
            package_fail = Some(trimmed.to_string());
        } else if trimmed == "ok" || trimmed.starts_with("ok\t") || trimmed.starts_with("ok ") {
            any_marker = true;
            package_ok = true;
        } else if trimmed.contains("[no test files]") {
            any_marker = true;
        }
    }
    if report.collected == 0 {
        // Không có === RUN (chạy không -v): lấy tổng từ PASS/FAIL/SKIP.
        report.collected = (report.passed + report.failed + report.skipped) as usize;
    }
    if report.failed == 0
        && let Some(line) = &package_fail
    {
        // `go test` không -v chỉ in FAIL của package: ít nhất một lỗi,
        // không suy ra được số test hỏng chính xác.
        report.failed = 1;
        push_failure(&mut report, line);
    }
    let no_test_files = lines.iter().any(|line| line.contains("[no test files]"));
    report.zero_collected = no_test_files && report.collected == 0 && report.failed == 0;
    if !any_marker {
        return None;
    }
    let _ = package_ok;
    Some(report)
}

fn parse_cargo(lines: &[&str]) -> Option<TestReport> {
    let mut report = base_report(Runner::Cargo);
    let mut seen = false;
    let mut running_zero = false;
    for line in lines {
        let trimmed = line.trim_start();
        if trimmed.starts_with("test result:") {
            seen = true;
            report.passed += count_kind(line, "passed").unwrap_or(0);
            report.failed += count_kind(line, "failed").unwrap_or(0);
            report.ignored += count_kind(line, "ignored").unwrap_or(0);
        } else if trimmed.starts_with("running ")
            && trimmed.contains(" tests")
            && count_before(trimmed, " tests") == Some(0)
        {
            running_zero = true;
        }
        let compact = line.trim();
        if compact.starts_with("test ") && compact.ends_with("FAILED") {
            push_failure(&mut report, compact);
        }
    }
    if !seen {
        return None;
    }
    report.collected = (report.passed + report.failed + report.ignored) as usize;
    report.zero_collected = running_zero && report.collected == 0;
    Some(report)
}

fn parse_jest_vitest(lines: &[&str], runner: Runner) -> Option<TestReport> {
    let mut report = base_report(runner);
    let summary = lines.iter().rev().find(|line| {
        let trimmed = line.trim_start();
        trimmed.starts_with("Tests:")
            || (trimmed.starts_with("Tests")
                && (trimmed.contains(" passed") || trimmed.contains(" failed"))
                && (trimmed.contains('|') || trimmed.contains(" total") || trimmed.contains('(')))
    });
    if let Some(line) = summary {
        report.passed = count_kind(line, "passed").unwrap_or(0);
        report.failed = count_kind(line, "failed").unwrap_or(0);
        report.skipped = count_kind(line, "skipped").unwrap_or(0);
        let todo = count_kind(line, "todo").unwrap_or(0);
        report.collected = count_kind(line, "total")
            .map(|total| total as usize)
            .unwrap_or_else(|| (report.passed + report.failed + report.skipped + todo) as usize);
        if todo > 0 {
            report.skipped += todo;
        }
    }
    for line in lines {
        let trimmed = line.trim();
        if trimmed.starts_with("FAIL ")
            || trimmed.starts_with("FAIL\t")
            || trimmed.starts_with('×')
            || trimmed.contains('●')
        {
            push_failure(&mut report, trimmed);
        }
    }
    report.zero_collected =
        looks_zero_collected(lines) || (summary.is_some() && report.collected == 0);
    if summary.is_none() && !report.zero_collected {
        return None;
    }
    Some(report)
}

fn parse_mocha(lines: &[&str]) -> Option<TestReport> {
    let mut report = base_report(Runner::Mocha);
    let mut matched = false;
    for line in lines {
        let trimmed = line.trim();
        let mut words = trimmed.split_whitespace();
        if let (Some(number), Some(kind)) = (words.next(), words.next())
            && let Ok(value) = number.parse::<u64>()
        {
            match kind {
                "passing" => {
                    report.passed = value;
                    matched = true;
                }
                "failing" => {
                    report.failed = value;
                    matched = true;
                }
                "pending" => {
                    report.skipped = value;
                    matched = true;
                }
                _ => {}
            }
        }
        // Mục lỗi đánh số `1) Suite` ở cuối output.
        let numbered = trimmed.split_once(')').is_some_and(|(head, rest)| {
            !head.is_empty() && head.chars().all(|ch| ch.is_ascii_digit()) && rest.starts_with(' ')
        });
        if numbered {
            push_failure(&mut report, trimmed);
        }
    }
    report.collected = (report.passed + report.failed + report.skipped) as usize;
    report.zero_collected = matched && report.collected == 0;
    if !matched {
        return None;
    }
    Some(report)
}

fn parse_wrapped(lines: &[&str], runner: Runner) -> TestReport {
    let jest_hint = if lines
        .iter()
        .any(|line| line.trim_start().starts_with("Test Files"))
    {
        Runner::Vitest
    } else {
        Runner::Jest
    };
    let candidates = [
        parse_cargo(lines),
        parse_jest_vitest(lines, jest_hint),
        parse_pytest(lines),
        parse_go(lines),
        parse_mocha(lines),
    ];
    if let Some(mut report) = candidates.into_iter().flatten().next() {
        if runner != Runner::Generic {
            report.runner = runner;
        }
        return report;
    }
    generic_report(lines, runner)
}

fn generic_report(lines: &[&str], runner: Runner) -> TestReport {
    let mut report = base_report(runner);
    for line in lines {
        let trimmed = line.trim();
        if is_generic_failure_line(trimmed)
            || trimmed.contains("FAILED")
            || trimmed.starts_with("error:")
            || trimmed.contains("panic:")
            || trimmed.contains("AssertionError")
            || trimmed.contains("Exception")
        {
            push_failure(&mut report, trimmed);
        }
    }
    report.zero_collected = looks_zero_collected(lines);
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pytest_counts_and_failed_lines() {
        let text = "\
collected 123 items\n\
tests/test_x.py:44: AssertionError: 1 != 2\n\
FAILED tests/test_x.py:44 test_alpha - AssertionError: 1 != 2\n\
FAILED tests/test_y.py:12 test_beta - KeyError: 'k'\n\
== 2 failed, 118 passed, 1 skipped, 2 deselected in 3.21s ==\n";
        let report = parse(Runner::Pytest, text);
        assert_eq!(report.runner, Runner::Pytest);
        assert_eq!(report.passed, 118);
        assert_eq!(report.failed, 2);
        assert_eq!(report.skipped, 1);
        assert_eq!(report.collected, 123);
        assert_eq!(
            report.summary_line,
            "TESTS: pytest: 118 passed, 2 failed, 1 skipped"
        );
        assert!(!report.zero_collected);
        assert_eq!(report.failures.len(), 2, "{report:?}");
        assert!(
            report.failures[0]
                .text
                .contains("FAILED tests/test_x.py:44 test_alpha"),
            "{report:?}"
        );
        assert!(report.is_failure(Some(1)));
        // Báo cáo của runner thắng exit code bị che: failed > 0 là lỗi
        // kể cả khi exit bị mask thành 0 ở tầng ngoài.
        assert!(report.is_failure(Some(0)));

        // pytest -q trần không có `===`.
        let bare = parse(Runner::Pytest, "1 failed, 2 passed in 0.34s\n");
        assert_eq!(bare.passed, 2);
        assert_eq!(bare.failed, 1);
    }

    #[test]
    fn parses_go_test_fail() {
        let text = "\
=== RUN   TestWidget\n\
--- PASS: TestWidget (0.01s)\n\
=== RUN   TestGadget\n\
--- FAIL: TestGadget (0.02s)\n\
    widget_test.go:42: got dark want default\n\
--- SKIP: TestLegacy (0.00s)\n\
FAIL\n\
FAIL\texample.com/x/widget\t0.123s\n";
        let report = parse(Runner::Go, text);
        assert_eq!(report.runner, Runner::Go);
        assert_eq!(report.passed, 1);
        assert_eq!(report.failed, 1);
        assert_eq!(report.skipped, 1);
        assert_eq!(report.collected, 2);
        assert_eq!(
            report.failures[0].text, "--- FAIL: TestGadget (0.02s)",
            "{report:?}"
        );
        assert!(report.is_failure(Some(1)));

        // Không -v: chỉ còn FAIL của package.
        let quiet = parse(
            Runner::Go,
            "ok\texample.com/x/a\t0.1s\nFAIL\texample.com/x/b\t0.2s\n",
        );
        assert_eq!(quiet.failed, 1, "{quiet:?}");
        assert!(quiet.failures[0].text.contains("example.com/x/b"));
    }

    #[test]
    fn parses_cargo_test_result() {
        let text = "\
running 14 tests\n\
test tests::widget::renders ... FAILED\n\
test result: FAILED. 10 passed; 2 failed; 1 ignored; 0 measured; 0 filtered out\n\
running 3 tests\n\
test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n";
        let report = parse(Runner::Cargo, text);
        assert_eq!(report.runner, Runner::Cargo);
        assert_eq!(report.passed, 13);
        assert_eq!(report.failed, 2);
        assert_eq!(report.ignored, 1);
        assert_eq!(report.collected, 16);
        assert_eq!(
            report.summary_line,
            "TESTS: cargo: 13 passed, 2 failed, 1 ignored"
        );
        assert_eq!(report.failures.len(), 1, "{report:?}");
        assert!(report.failures[0].text.contains("tests::widget::renders"));
        assert!(report.is_failure(Some(1)));
    }

    #[test]
    fn parses_jest_and_vitest_summaries() {
        let jest = "\
FAIL src/widget.test.ts\n\
  ● Widget › renders default theme\n\
Test Suites: 1 failed, 1 passed, 2 total\n\
Tests:       2 failed, 10 passed, 12 total\n";
        let report = parse(Runner::Jest, jest);
        assert_eq!(report.runner, Runner::Jest);
        assert_eq!(report.passed, 10);
        assert_eq!(report.failed, 2);
        assert_eq!(report.collected, 12);
        assert_eq!(
            report.summary_line, "TESTS: jest: 10 passed, 2 failed",
            "{report:?}"
        );
        assert!(report.is_failure(Some(1)));

        let vitest = "\
 FAIL  src/widget.test.ts > renders default theme\n\
 Test Files  1 failed | 1 passed (2)\n\
      Tests  2 failed | 10 passed (12)\n";
        let report = parse(Runner::Vitest, vitest);
        assert_eq!(report.runner, Runner::Vitest);
        assert_eq!(report.passed, 10);
        assert_eq!(report.failed, 2);
        assert_eq!(report.collected, 12);
        assert_eq!(
            report.summary_line, "TESTS: vitest: 10 passed, 2 failed",
            "{report:?}"
        );
        assert!(
            report.failures.iter().any(|f| f.text.contains("FAIL")),
            "{report:?}"
        );

        // Dán chéo nhãn: parser generic của npm vẫn suy ra đúng runner con.
        let wrapped = parse(Runner::Npm, vitest);
        assert_eq!(wrapped.runner, Runner::Npm);
        assert_eq!(wrapped.failed, 2);
        let wrapped = parse(Runner::Generic, "Tests:       3 passed, 3 total\n");
        assert_eq!(wrapped.runner, Runner::Jest, "{wrapped:?}");
    }

    #[test]
    fn zero_collected_is_failure() {
        let pytest_zero = "collected 0 items\n\n== no tests ran in 0.01s ==\n";
        let report = parse(Runner::Pytest, pytest_zero);
        assert!(report.zero_collected, "{report:?}");
        // 0 collected là FAILURE kể cả khi runner thoát 0.
        assert!(report.is_failure(Some(0)));

        let cargo_zero =
            "running 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured\n";
        let report = parse(Runner::Cargo, cargo_zero);
        assert!(report.zero_collected, "{report:?}");
        assert!(report.is_failure(Some(0)));

        let go_zero = "?   \texample.com/x/empty\t[no test files]\n";
        let report = parse(Runner::Go, go_zero);
        assert!(report.zero_collected, "{report:?}");
        assert!(report.is_failure(Some(0)));
    }

    #[test]
    fn generic_fallback_keeps_exit() {
        let report = parse(Runner::Generic, "booting\nerror: boom happened\ntrailing\n");
        assert_eq!(report.runner, Runner::Generic);
        assert_eq!(report.passed, 0);
        assert_eq!(report.failed, 0);
        assert!(
            report
                .failures
                .iter()
                .any(|f| f.text.contains("error: boom")),
            "{report:?}"
        );
        // Fallback không bịa số đếm: exit code quyết định.
        assert!(report.is_failure(Some(1)));
        assert!(!report.is_failure(Some(0)));
        assert_eq!(report.summary_line, "TESTS: generic: no counts parsed");

        // Runner tường minh nhưng output lạ vẫn rơi về generic cùng nhãn.
        let report = parse(Runner::Pytest, "totally unexpected output\n");
        assert_eq!(report.runner, Runner::Pytest);
        assert_eq!(report.summary_line, "TESTS: pytest: no counts parsed");
        assert!(report.is_failure(Some(2)));
        assert!(!report.is_failure(Some(0)));
    }

    #[test]
    fn parses_mocha_wrapped_by_npm() {
        let text = "\
  Suite\n\
    ✓ works\n\
  1 passing (10ms)\n\
  1 failing\n\
\n\
  1) Suite works:\n\
     AssertionError: expected 1 to equal 2\n";
        let report = parse(Runner::Mocha, text);
        assert_eq!(report.passed, 1);
        assert_eq!(report.failed, 1);
        assert_eq!(report.collected, 2);
        assert!(
            report.failures[0].text.contains("Suite works"),
            "{report:?}"
        );

        // npm bọc mocha: vẫn nhận ra số đếm, nhãn giữ npm.
        let report = parse(Runner::Npm, text);
        assert_eq!(report.runner, Runner::Npm);
        assert_eq!(report.failed, 1);
    }

    #[test]
    fn builds_narrow_commands() {
        assert_eq!(
            build_command(Runner::Pytest, Some("tests/test_x.py"), Some("alpha"), &[]),
            "python -m pytest tests/test_x.py -k alpha -q --tb=short"
        );
        assert_eq!(
            build_command(
                Runner::Pytest,
                None,
                None,
                &["tests/test_a.py".to_string(), "tests/test_b.py".to_string()]
            ),
            "python -m pytest tests/test_a.py tests/test_b.py -q --tb=short"
        );
        assert_eq!(
            build_command(
                Runner::Go,
                Some("pkg/widget/widget_test.go"),
                Some("TestX"),
                &[]
            ),
            "go test ./pkg/widget -run TestX -count=1"
        );
        assert_eq!(
            build_command(Runner::Cargo, Some("tests/widget.rs"), None, &[]),
            "cargo test widget"
        );
        assert_eq!(
            build_command(
                Runner::Jest,
                Some("src/widget.test.ts"),
                Some("renders"),
                &[]
            ),
            "npx jest src/widget.test.ts -t renders"
        );
        assert_eq!(
            build_command(Runner::Vitest, Some("src/widget.test.ts"), None, &[]),
            "npx vitest run src/widget.test.ts"
        );
        assert_eq!(build_command(Runner::Make, None, None, &[]), "make test");
        // Tên chứa khoảng trắng được trích nháy đơn.
        assert_eq!(
            build_command(Runner::Pytest, None, Some("alpha beta"), &[]),
            "python -m pytest -k 'alpha beta' -q --tb=short"
        );
    }

    #[test]
    fn first_failure_excerpt_starts_at_failure() {
        let text =
            "noise one\nFAILED tests/test_x.py test_alpha - boom\ndetail a\ndetail b\ntail\n";
        let failures = vec!["FAILED tests/test_x.py test_alpha - boom".to_string()];
        let excerpt = first_failure_excerpt(text, &failures, 3);
        assert_eq!(excerpt.len(), 3);
        assert!(
            excerpt[0].starts_with("FAILED tests/test_x.py"),
            "{excerpt:?}"
        );
        assert_eq!(excerpt[1], "detail a");
        assert!(first_failure_excerpt("clean\n", &failures, 12).is_empty());
    }

    #[test]
    fn subtracts_baseline_by_normalized_text() {
        let failure = |text: &str| Failure {
            text: text.to_string(),
        };
        let current = vec![
            failure("FAILED test_a - boom"),
            failure("FAILED test_b - boom"),
            failure("FAILED  test_c   - boom"),
        ];
        let pristine = vec![failure("FAILED test_b - boom")];
        let new = subtract_baseline(&current, &pristine);
        assert_eq!(new.len(), 2, "{new:?}");
        assert!(new.iter().any(|f| f.text.contains("test_a")));
        assert!(new.iter().any(|f| f.text.contains("test_c")));
    }
}
