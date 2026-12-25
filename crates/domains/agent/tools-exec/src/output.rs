//! Định dạng kết quả `run_command` (M4 P3.2, A3 §4 Phase A3-2): dòng
//! `exit code:` luôn đứng đầu, bỏ ANSI/CR, tách stderr khi có cả hai luồng,
//! thêm dòng tóm tắt test một dòng khi nhận diện được, trích tối đa 40 dòng
//! lỗi khi exit khác 0, và cắt head/tail kèm tổng byte + gợi ý
//! `read_artifact` khi output đầy đủ đã spill ra CAS (tham số `artifact`).
//! Phần đầu (`header`: `shell:`/`sandbox:` và các ghi chú của caller) được
//! giữ nguyên từng dòng; caller (`exec_tool`) sở hữu việc spill và điền
//! `ToolOutcome.summary` từ các số liệu của [`ShapedOutput`].

use std::borrow::Cow;

/// Giới hạn mặc định của text kết quả đã định hình, khớp `INLINE_TOOL_LIMIT`
/// của vòng lặp (16 KiB).
pub const DEFAULT_LIMIT: usize = 16 * 1024;

const MAX_FAILURE_LINES: usize = 40;
const FAILURE_LINE_MAX_CHARS: usize = 300;
/// Mẫu dòng lỗi được trích lên khối `failures:` khi exit khác 0.
const FAILURE_PATTERNS: &[&str] = &[
    "FAILED",
    "--- FAIL",
    "Traceback",
    "AssertionError",
    "panic:",
    "error:",
    "ERROR",
    "Exception",
];
/// Chừa chỗ cho dòng dấu cắt khi tính ngân sách body.
const MARKER_RESERVE: usize = 128;
/// Marker một lần thay cho các dòng lỗi đã được nêu trong khối `failures:`
/// (CT1, khi bật dedupe).
const DEDUPED_FAILURES_MARKER: &str = "[... dòng lỗi đã nêu ở trên ...]";

/// Kết quả định hình kèm số liệu cho `ToolOutcome.summary` (M4 CT-6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShapedOutput {
    /// Text sẵn sàng đưa cho model; dòng đầu luôn là `exit code: ...`.
    pub text: String,
    pub exit_code: Option<i64>,
    /// Tổng byte thô của output (stdout + stderr) như dòng trạng thái ghi.
    pub total_bytes: u64,
    /// Byte có trong output nguồn (sau khi bỏ ANSI) nhưng không hiện trong
    /// text. Phần giữa đã mất ở tầng exec của đường host do caller cộng thêm.
    pub omitted_bytes: u64,
    /// Output bị cắt ở tầng định hình.
    pub truncated: bool,
}

/// Bỏ chuỗi ANSI (CSI/OSC/APC/PM/SOS, charset, ESC đơn) và sụp đổ các dòng
/// tiến trình dùng `\r` ghi đè: giữ đoạn cuối của mỗi dòng, `\r\n` thành `\n`.
/// Chuỗi thuần không chứa ESC/`\r` được trả về dạng mượn, không cấp phát.
#[must_use]
pub fn strip_ansi(input: &str) -> Cow<'_, str> {
    let bytes = input.as_bytes();
    if !bytes.iter().any(|byte| *byte == 0x1b || *byte == b'\r') {
        return Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len());
    let mut run_start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            0x1b => {
                out.push_str(&input[run_start..i]);
                i += escape_len(bytes, i);
                run_start = i;
            }
            0x07 => {
                // BEL lẻ ngoài OSC: bỏ, giữ nguyên các đoạn quanh nó.
                out.push_str(&input[run_start..i]);
                i += 1;
                run_start = i;
            }
            byte => i += utf8_len(byte),
        }
    }
    out.push_str(&input[run_start..]);
    Cow::Owned(collapse_carriage_returns(&out))
}

/// Độ dài theo byte của ký tự UTF-8 bắt đầu bằng `lead` (đầu vào là `&str`
/// hợp lệ nên không cần kiểm tra các byte tiếp theo).
fn utf8_len(lead: u8) -> usize {
    if lead < 0x80 {
        1
    } else if lead >> 5 == 0b110 {
        2
    } else if lead >> 4 == 0b1110 {
        3
    } else {
        4
    }
}

/// Độ dài của chuỗi escape bắt đầu tại `bytes[i] == ESC`.
fn escape_len(bytes: &[u8], i: usize) -> usize {
    if i + 1 >= bytes.len() {
        return 1;
    }
    match bytes[i + 1] {
        // CSI: tham số/trung gian 0x20..=0x3F rồi byte cuối 0x40..=0x7E.
        b'[' => {
            let mut j = i + 2;
            while j < bytes.len() && !(0x40..=0x7e).contains(&bytes[j]) {
                j += 1;
            }
            (j + 1).min(bytes.len()) - i
        }
        // OSC/APC/PM/SOS: chạy tới BEL hoặc ST (ESC '\'), hết chuỗi thì tới cuối.
        b']' | b'_' | b'^' | b'X' => {
            let mut j = i + 2;
            while j < bytes.len() {
                if bytes[j] == 0x07 {
                    return j + 1 - i;
                }
                if bytes[j] == 0x1b && bytes.get(j + 1) == Some(&b'\\') {
                    return j + 2 - i;
                }
                j += 1;
            }
            bytes.len() - i
        }
        // Chỉ định charset (ESC ( B ...): ESC + ký tự trung gian + ký tự cuối.
        b'(' | b')' | b'*' | b'+' | b'-' | b'.' | b'/' => {
            let mut consumed = 2;
            if i + 2 < bytes.len() {
                consumed += utf8_len(bytes[i + 2]);
            }
            consumed.min(bytes.len() - i)
        }
        // ESC + một ký tự (các dãy đơn như ESC c, ESC \ hay ESC 7).
        other => 1 + utf8_len(other),
    }
}

/// `\r\n` -> `\n`; `\r` ở giữa dòng (tiến trình ghi đè) giữ đoạn sau `\r` cuối.
fn collapse_carriage_returns(text: &str) -> String {
    if !text.contains('\r') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
        }
        let line = line.strip_suffix('\r').unwrap_or(line);
        let segment = match line.rfind('\r') {
            Some(pos) => &line[pos + 1..],
            None => line,
        };
        out.push_str(segment);
    }
    out
}

/// Đầu + đuôi của `text` trong ngân sách `limit` byte, cắt trên biên ký tự;
/// dấu lược ghi số byte bị bỏ.
#[must_use]
pub fn head_tail(text: &str, limit: usize) -> String {
    let (head, tail, omitted) = split_head_tail(text, limit);
    if omitted == 0 {
        return text.to_string();
    }
    let marker = format!("[... đã lược bớt {omitted} byte ...]");
    if head.is_empty() && tail.is_empty() {
        return truncate_to_boundary(text, limit);
    }
    let mut out = String::with_capacity(limit.min(text.len() + marker.len()));
    out.push_str(head);
    if !head.is_empty() && !head.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&marker);
    if !tail.is_empty() {
        out.push('\n');
        out.push_str(tail);
    }
    truncate_to_boundary(&out, limit)
}

/// Chia `text` thành đầu/đuôi vừa `budget` byte (không tính dấu lược); trả
/// về (đầu, đuôi, số byte bị bỏ). Cắt luôn trên biên ký tự UTF-8.
fn split_head_tail(text: &str, budget: usize) -> (&str, &str, usize) {
    if text.len() <= budget {
        return (text, "", 0);
    }
    let half = budget / 2;
    let mut head_end = half.min(text.len());
    while head_end > 0 && !text.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = text.len().saturating_sub(half);
    while tail_start < text.len() && !text.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    if tail_start < head_end {
        tail_start = head_end;
    }
    (
        &text[..head_end],
        &text[tail_start..],
        text.len() - head_end - (text.len() - tail_start),
    )
}

fn truncate_to_boundary(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

/// Số đếm đứng ngay trước hậu tố kiểu `" passed"` (chấp nhận dấu phẩy nghìn).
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

/// Ghép các mục đếm có mặt thành `tests: 118 passed, 3 failed (pytest)`.
fn compose_summary(parts: Vec<(u64, &str)>, runner: &str) -> String {
    let body = parts
        .into_iter()
        .map(|(value, kind)| format!("{value} {kind}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!("tests: {body} ({runner})")
}

fn present<'a>(line: &str, kinds: &[&'a str]) -> Vec<(u64, &'a str)> {
    kinds
        .iter()
        .filter_map(|kind| count_kind(line, kind).map(|value| (value, *kind)))
        .collect()
}

/// Dòng tóm tắt test một dòng khi nhận diện được: cargo (`test result:`,
/// cộng dồn mọi binary), pytest (dòng `== ... ==` cuối), jest/vitest
/// (`Tests:`), go (`ok`/`FAIL`). Nhận diện tối thiểu; P3.3 đào sâu hơn.
#[must_use]
pub fn parse_summary(text: &str) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();

    // Cargo: cộng dồn mọi dòng `test result:`.
    let mut passed = 0u64;
    let mut failed = 0u64;
    let mut ignored = 0u64;
    let mut cargo_seen = false;
    for line in &lines {
        if !line.trim_start().starts_with("test result:") {
            continue;
        }
        cargo_seen = true;
        passed += count_kind(line, "passed").unwrap_or(0);
        failed += count_kind(line, "failed").unwrap_or(0);
        ignored += count_kind(line, "ignored").unwrap_or(0);
    }
    if cargo_seen {
        let mut parts = vec![(passed, "passed"), (failed, "failed")];
        if ignored > 0 {
            parts.push((ignored, "ignored"));
        }
        return Some(compose_summary(parts, "cargo"));
    }

    // Pytest: dòng `== ... passed/failed ... ==` cuối cùng.
    let pytest_line = lines
        .iter()
        .rev()
        .find(|line| {
            let trimmed = line.trim_start();
            trimmed.starts_with('=')
                && (trimmed.contains(" passed")
                    || trimmed.contains(" failed")
                    || trimmed.contains(" error"))
        })
        .copied();
    // pytest -q in dòng đếm trần không có `===`: `1 failed, 2 passed in 0.34s`.
    let pytest_line = pytest_line.or_else(|| {
        lines
            .iter()
            .rev()
            .find(|line| {
                let trimmed = line.trim_start();
                trimmed.chars().next().is_some_and(|ch| ch.is_ascii_digit())
                    && trimmed.contains(" in ")
                    && (count_kind(trimmed, "passed").is_some()
                        || count_kind(trimmed, "failed").is_some())
            })
            .copied()
    });
    if let Some(line) = pytest_line {
        let mut parts = present(
            line,
            &["passed", "failed", "skipped", "errors", "error", "xfailed"],
        );
        // `error`/`errors` là cùng một mục; giữ dạng số nhiều khi có.
        if parts.iter().any(|(_, kind)| *kind == "errors") {
            parts.retain(|(_, kind)| *kind != "error");
        }
        if !parts.is_empty() {
            return Some(compose_summary(parts, "pytest"));
        }
    }

    // Jest/Vitest: dòng `Tests:` cuối cùng.
    if let Some(line) = lines
        .iter()
        .rev()
        .find(|line| line.trim_start().starts_with("Tests:"))
    {
        let parts = present(line, &["passed", "failed", "skipped", "todo", "total"]);
        if !parts.is_empty() {
            let runner = if lines
                .iter()
                .any(|line| line.trim_start().starts_with("Test Files"))
            {
                "vitest"
            } else {
                "jest"
            };
            return Some(compose_summary(parts, runner));
        }
    }

    // Go: `ok`/`FAIL` kèm package; ưu tiên FAIL cuối, không thì ok cuối.
    let is_go_ok = |line: &str| {
        let trimmed = line.trim();
        trimmed == "ok" || trimmed.starts_with("ok ") || trimmed.starts_with("ok\t")
    };
    let is_go_fail = |line: &str| {
        let trimmed = line.trim();
        trimmed == "FAIL" || trimmed.starts_with("FAIL ") || trimmed.starts_with("FAIL\t")
    };
    if let Some(line) = lines.iter().rev().find(|line| is_go_fail(line)) {
        return Some(format!("tests: {} (go)", line.trim()));
    }
    if let Some(line) = lines.iter().rev().find(|line| is_go_ok(line)) {
        return Some(format!("tests: {} (go)", line.trim()));
    }

    None
}

/// Các dòng lỗi trong `text` (tối đa `MAX_FAILURE_LINES`, mỗi dòng cắt
/// 300 ký tự), theo thứ tự xuất hiện. Dòng `test result:` của cargo thuộc về
/// dòng tóm tắt nên không lặp lại trong khối lỗi.
fn failure_lines(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        if out.len() >= MAX_FAILURE_LINES {
            break;
        }
        if line.trim_start().starts_with("test result:") {
            continue;
        }
        if FAILURE_PATTERNS.iter().any(|pat| line.contains(pat)) {
            out.push(clip_line(line));
        }
    }
    out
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

fn failure_total(text: &str) -> usize {
    text.lines()
        .filter(|line| {
            !line.trim_start().starts_with("test result:")
                && FAILURE_PATTERNS.iter().any(|pat| line.contains(pat))
        })
        .count()
}

fn artifact_hint(hash: &str, total_bytes: u64) -> String {
    format!(
        "[windagent] full output: ref={hash} ({total_bytes} byte). \
         Read it with read_artifact {{\"ref\":\"{hash}\"}}."
    )
}

/// Định hình output của một lệnh đã chạy.
///
/// - Dòng đầu luôn là trạng thái: `exit code: N{status_suffix}` (hoặc
///   `(hết thời gian)`/`(không rõ)`), rồi các dòng `header` nguyên vẹn.
/// - Sau đó là dòng tóm tắt test (khi nhận diện được) và khối `failures:`
///   tối đa 40 dòng khi exit khác 0 hoặc hết thời gian.
/// - Thân output tách `--- stderr ---` khi cả hai luồng đều có nội dung;
///   ANSI và tiến trình `\r` bị bỏ trước khi ghép.
/// - Khi text vượt `limit`, thân bị cắt head/tail với dấu lược nêu tổng byte;
///   gợi ý `ref=<hash>` + `read_artifact` chỉ hiện khi `artifact` có giá trị
///   (caller đã spill output đầy đủ) và output bị cắt.
///
/// `total_bytes` là tổng byte thô để ghi ở dòng trạng thái và dấu lược
/// (đường host truyền tổng của tầng exec; đường VM truyền tổng hai luồng).
///
/// `dedupe_failures` (CT1, cờ `ContextPolicy.dedupe_run_errors`): khi có
/// khối `failures:`, loại khỏi thân output các dòng trùng nguyên văn (sau
/// trim) với dòng đã liệt kê, chèn một marker ngắn một lần thay chỗ đó.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn shape_output(
    exit: Option<i32>,
    timed_out: bool,
    status_suffix: &str,
    header: &str,
    stdout: &[u8],
    stderr: &[u8],
    total_bytes: u64,
    artifact: Option<&str>,
    limit: usize,
    dedupe_failures: bool,
) -> ShapedOutput {
    let stdout_text = strip_ansi(&String::from_utf8_lossy(stdout)).into_owned();
    let stderr_text = strip_ansi(&String::from_utf8_lossy(stderr)).into_owned();

    // Văn bản nguồn để nhận diện tóm tắt/lỗi: stdout trước, stderr sau.
    let mut source = stdout_text.clone();
    if !stderr_text.is_empty() {
        if !source.is_empty() && !source.ends_with('\n') {
            source.push('\n');
        }
        source.push_str(&stderr_text);
    }

    let status = match exit {
        Some(code) => format!("exit code: {code}"),
        None if timed_out => "exit code: (hết thời gian)".to_string(),
        None => "exit code: (không rõ)".to_string(),
    };
    let mut head_lines: Vec<String> = vec![format!("{status}{status_suffix}")];
    let header_trimmed = header.trim_end_matches('\n');
    if !header_trimmed.is_empty() {
        head_lines.extend(header_trimmed.lines().map(ToString::to_string));
    }
    if let Some(summary) = parse_summary(&source) {
        head_lines.push(summary);
    }

    // Khối lỗi chỉ khi exit khác 0 (hoặc hết thời gian): lỗi đầu tiên nằm
    // ngay sau phần đầu nên sống sót qua cắt ở mọi giới hạn thực tế.
    let show_failures = exit.is_some_and(|code| code != 0) || timed_out;
    let mut failures: Vec<String> = if show_failures {
        failure_lines(&source)
    } else {
        Vec::new()
    };
    let total_failures = if show_failures {
        failure_total(&source)
    } else {
        0
    };

    let header_block = |failures: &[String]| -> String {
        let mut block = head_lines.join("\n");
        block.push('\n');
        if !failures.is_empty() {
            if total_failures > failures.len() {
                block.push_str(&format!(
                    "failures (showing {} of {total_failures}):\n",
                    failures.len()
                ));
            } else {
                block.push_str("failures:\n");
            }
            for line in failures {
                block.push_str("  ");
                block.push_str(line);
                block.push('\n');
            }
        }
        block
    };

    // Thân output: tách stderr bằng marker khi stderr có nội dung thật,
    // kể cả khi stdout rỗng (lỗi chỉ ở stderr vẫn được gắn nhãn rõ ràng).
    let separate = !stderr_text.trim().is_empty();
    let mut body = String::new();
    if separate {
        body.push_str(&stdout_text);
        if !body.is_empty() && !body.ends_with('\n') {
            body.push('\n');
        }
        body.push_str("--- stderr ---\n");
        body.push_str(&stderr_text);
    } else {
        body.push_str(&stdout_text);
        body.push_str(&stderr_text);
    }

    let exit_code = exit.map(i64::from);
    let mut prefix = header_block(&failures);
    let raw_uncut_len = prefix.len() + "--- output ---\n".len() + body.len();
    if raw_uncut_len > limit {
        // Chừng nào phần đầu còn chật chỗ tối thiểu cho body, bỏ dòng lỗi cuối
        // (giữ các lỗi đầu) TRƯỚC khi dedupe body: chỉ được xoá khỏi body các
        // dòng tương ứng với failures còn thực sự nằm trong header.
        while !failures.is_empty()
            && prefix.len() + "--- output ---\n".len() + MARKER_RESERVE + 512 > limit
        {
            failures.pop();
            prefix = header_block(&failures);
        }
    }

    if dedupe_failures && !failures.is_empty() {
        let listed: std::collections::HashSet<&str> =
            failures.iter().map(|line| line.trim()).collect();
        let mut deduped = String::with_capacity(body.len());
        let mut marker_written = false;
        for line in body.split_inclusive('\n') {
            let content = line.strip_suffix('\n').unwrap_or(line);
            let content = content.strip_suffix('\r').unwrap_or(content);
            if listed.contains(content.trim()) {
                if !marker_written {
                    if !deduped.is_empty() && !deduped.ends_with('\n') {
                        deduped.push('\n');
                    }
                    deduped.push_str(DEDUPED_FAILURES_MARKER);
                    deduped.push('\n');
                    marker_written = true;
                }
                continue;
            }
            deduped.push_str(line);
        }
        body = deduped;
    }

    let uncut_len = prefix.len() + "--- output ---\n".len() + body.len();
    if uncut_len <= limit {
        prefix.push_str("--- output ---\n");
        prefix.push_str(&body);
        return ShapedOutput {
            text: prefix,
            exit_code,
            total_bytes,
            omitted_bytes: 0,
            truncated: false,
        };
    }

    // Ngân sách body lặp lại vì độ dài dấu lược phụ thuộc số byte bị bỏ.
    let hint = artifact.map(|hash| artifact_hint(hash, total_bytes));
    let hint_len = hint.as_ref().map_or(0, |text| text.len() + 1);
    let prefix_len = prefix.len() + "--- output ---\n".len();
    let mut budget = limit.saturating_sub(prefix_len + hint_len + MARKER_RESERVE);
    let (mut head, mut tail, mut omitted) = split_head_tail(&body, budget);
    for _ in 0..3 {
        let marker = format!("[... đã lược bớt {omitted} byte (tổng {total_bytes} byte) ...]");
        // +2 cho hai newline tách đầu/dấu lược và dấu lược/đuôi.
        let new_budget = limit.saturating_sub(prefix_len + hint_len + marker.len() + 2);
        if new_budget == budget {
            break;
        }
        budget = new_budget;
        (head, tail, omitted) = split_head_tail(&body, budget);
    }
    let marker = format!("[... đã lược bớt {omitted} byte (tổng {total_bytes} byte) ...]");

    let mut text = String::with_capacity(limit.min(prefix_len + body.len()) + MARKER_RESERVE);
    text.push_str(&prefix);
    text.push_str("--- output ---\n");
    text.push_str(head);
    if !head.is_empty() && !head.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&marker);
    if !tail.is_empty() {
        text.push('\n');
        text.push_str(tail);
    }
    if let Some(hint) = &hint {
        if !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(hint);
    }
    // Chốt chặn cuối cho `limit` quá nhỏ: cắt đầu trên biên ký tự.
    let text = truncate_to_boundary(&text, limit);
    ShapedOutput {
        text,
        exit_code,
        total_bytes,
        omitted_bytes: omitted as u64,
        truncated: true,
    }
}

/// What the command itself printed, taken back out of a result shaped by
/// [`shape_output`]. Text of another shape comes back whole.
#[must_use]
pub fn printed(shaped: &str) -> Cow<'_, str> {
    // Lines of the header are indented when they quote the command, so the
    // first full line that reads like the separator is the separator.
    let Some((header, body)) = shaped
        .split_once("\n--- output ---\n")
        .filter(|(header, _)| header.starts_with("exit code:"))
    else {
        return Cow::Borrowed(shaped);
    };
    let marker = format!("{DEDUPED_FAILURES_MARKER}\n");
    if !body.contains(&marker) {
        return Cow::Borrowed(body);
    }
    let failures: String = header
        .lines()
        .skip_while(|line| !line.starts_with("failures"))
        .filter_map(|line| line.strip_prefix("  "))
        .fold(String::new(), |all, line| all + line + "\n");
    Cow::Owned(body.replacen(&marker, &failures, 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    /// Định hình kiểu đường VM: header `shell: sh`/`sandbox: vm`, hậu tố
    /// trạng thái suy từ tổng byte thô của hai luồng.
    fn vm_shape(
        exit: Option<i32>,
        timed_out: bool,
        stdout: &[u8],
        stderr: &[u8],
        artifact: Option<&str>,
        limit: usize,
    ) -> ShapedOutput {
        let total = (stdout.len() + stderr.len()) as u64;
        let suffix = format!("; 0.0s; {total} byte");
        shape_output(
            exit,
            timed_out,
            &suffix,
            "shell: sh\nsandbox: vm\n",
            stdout,
            stderr,
            total,
            artifact,
            limit,
            true,
        )
    }

    #[test]
    fn strips_csi_osc_and_carriage_returns() {
        let colored = "\x1b[31mred\x1b[0m plain \x1b[1;2Hpos";
        assert_eq!(strip_ansi(colored), "red plain pos");

        // OSC 8 hyperlink và OSC tiêu đề kết thúc bằng BEL; APC kết bằng ST.
        let osc = "\x1b]8;;https://example.com\x07link\x1b]8;;\x07 \
                   \x1b]0;window title\x07after\x1b_Gdata\x1b\\end";
        assert_eq!(strip_ansi(osc), "link afterend");

        // Charset và ESC đơn.
        assert_eq!(strip_ansi("\x1b(Babc\x1bcdef"), "abcdef");

        // Tiến trình ghi đè bằng \r: giữ đoạn cuối; CRLF thành LF thuần.
        let progress = "building 10%\rbuilding 55%\rbuilding 100%\ndone\r\nnext\r\n";
        assert_eq!(strip_ansi(progress), "building 100%\ndone\nnext\n");
        assert_eq!(strip_ansi("a\rb\nc"), "b\nc");

        // Không có ESC/CR: giữ nguyên (và mượn, không cấp phát).
        let plain = "không có gì để bỏ";
        assert!(matches!(strip_ansi(plain), Cow::Borrowed(_)));
        assert_eq!(strip_ansi(plain), plain);
    }

    #[test]
    fn keeps_first_failure_and_last_summary() {
        let mut stdout = String::from("..........F..........\n");
        stdout.push_str("== 999 failed, 1 passed in 0.01s ==\n"); // decoy cũ
        stdout.push_str("FAILED tests/test_x.py::test_alpha - AssertionError: 1 != 2\n");
        stdout.push_str("noise line\n");
        stdout.push_str(&"x".repeat(40_000));
        stdout.push_str("\n== 2 failed, 118 passed, 1 skipped in 3.21s ==\n");
        let total = stdout.len() as u64;
        let suffix = format!("; 42.3s; {total} byte");
        let shaped = shape_output(
            Some(1),
            false,
            &suffix,
            "shell: sh\nsandbox: vm\n",
            stdout.as_bytes(),
            b"",
            total,
            Some(HASH),
            DEFAULT_LIMIT,
            true,
        );
        assert!(
            shaped.text.starts_with("exit code: 1; 42.3s; "),
            "{}",
            shaped.text
        );
        // Tóm tắt lấy từ dòng cuối, không phải decoy đầu.
        assert!(
            shaped
                .text
                .contains("tests: 118 passed, 2 failed, 1 skipped (pytest)"),
            "{}",
            shaped.text
        );
        assert!(!shaped.text.contains("tests: 999"), "{}", shaped.text);
        // Lỗi đầu đứng trước thân output và sống sót qua cắt.
        let failures_at = shaped.text.find("failures:").expect("failures block");
        let body_at = shaped.text.find("--- output ---").expect("body");
        let failed_at = shaped
            .text
            .find("FAILED tests/test_x.py::test_alpha")
            .expect("first failure kept");
        assert!(
            failures_at < failed_at && failed_at < body_at,
            "{}",
            shaped.text
        );
        assert!(shaped.text.len() <= DEFAULT_LIMIT, "{}", shaped.text.len());
        assert!(shaped.truncated);
        assert_eq!(shaped.exit_code, Some(1));
    }

    #[test]
    fn head_tail_on_char_boundary() {
        // 'ế' là 3 byte trong UTF-8; điểm cắt nửa chừng ký tự không được panics.
        let text = "ế".repeat(300);
        let shaped = head_tail(&text, 100);
        assert!(shaped.len() <= 100, "{} bytes", shaped.len());
        assert!(shaped.contains("đã lược bớt"), "{shaped}");
        assert!(shaped.is_char_boundary(shaped.len()));

        let shaped = vm_shape(Some(0), false, text.as_bytes(), b"", None, 200);
        assert!(shaped.text.len() <= 200, "{}", shaped.text.len());
        assert!(shaped.text.contains("đã lược bớt"), "{}", shaped.text);
        assert!(shaped.text.contains(&format!("tổng {} byte", text.len())));
    }

    #[test]
    fn non_utf8_lossy() {
        let stdout: &[u8] = b"ok \xff\xfe\x80 bad bytes\n\xc3\x28 tail\n";
        let shaped = vm_shape(Some(0), false, stdout, b"", None, 1024);
        assert!(shaped.text.starts_with("exit code: 0;"), "{}", shaped.text);
        assert!(shaped.text.contains('\u{fffd}'), "{}", shaped.text);
        assert!(shaped.text.contains("bad bytes"));
        assert!(!shaped.truncated);
    }

    #[test]
    fn artifact_hint_present_only_when_spilled() {
        let big = "y".repeat(50_000);
        let with_ref = vm_shape(Some(1), false, big.as_bytes(), b"", Some(HASH), 4096);
        assert!(
            with_ref.text.contains(&format!("ref={HASH}")),
            "{}",
            with_ref.text
        );
        assert!(
            with_ref
                .text
                .contains(&format!("read_artifact {{\"ref\":\"{HASH}\"}}")),
            "{}",
            with_ref.text
        );

        // Chưa spill: vẫn báo tổng byte bị lược nhưng không gợi ý ref treo.
        let without_ref = vm_shape(Some(1), false, big.as_bytes(), b"", None, 4096);
        assert!(
            without_ref.text.contains("tổng 50000 byte"),
            "{}",
            without_ref.text
        );
        assert!(
            !without_ref.text.contains("read_artifact"),
            "{}",
            without_ref.text
        );
        assert!(!without_ref.text.contains("ref="), "{}", without_ref.text);

        // Đã spill nhưng output vừa khít: không cần gợi ý.
        let fits = vm_shape(Some(0), false, b"tiny\n", b"", Some(HASH), 4096);
        assert!(!fits.text.contains("read_artifact"), "{}", fits.text);
        assert!(!fits.truncated);
    }

    #[test]
    fn separates_stderr_and_keeps_header_lines() {
        let shaped = shape_output(
            Some(2),
            false,
            "; 1.0s; 30 byte",
            "shell: sh\nsandbox: vm\nsandbox note: output vượt trần thu thập 50 MiB trong máy ảo, phần cuối bị lược.\n",
            b"out line\n",
            b"err line\nerror: boom\n",
            30,
            None,
            4096,
            true,
        );
        let lines: Vec<&str> = shaped.text.lines().collect();
        assert_eq!(lines[0], "exit code: 2; 1.0s; 30 byte");
        assert_eq!(lines[1], "shell: sh");
        assert_eq!(lines[2], "sandbox: vm");
        assert!(
            lines[3].starts_with("sandbox note: output vượt trần thu thập 50 MiB"),
            "{lines:?}"
        );
        let stderr_at = shaped.text.find("--- stderr ---").expect("stderr section");
        let out_at = shaped.text.find("out line").expect("stdout kept");
        let err_at = shaped.text.find("err line").expect("stderr kept");
        assert!(out_at < stderr_at && stderr_at < err_at, "{}", shaped.text);
        assert!(shaped.text.contains("error: boom"), "{}", shaped.text);
        assert_eq!(shaped.total_bytes, 30);
        assert_eq!(shaped.omitted_bytes, 0);
    }

    #[test]
    fn failures_capped_at_40_and_absent_on_success() {
        let mut stdout = String::new();
        for index in 0..50 {
            stdout.push_str(&format!("FAILED test_{index} - AssertionError\n"));
        }
        let shaped = vm_shape(Some(1), false, stdout.as_bytes(), b"", None, 8192);
        // Chỉ đếm dòng lỗi trong khối `failures:` (trước thân output).
        let block = shaped
            .text
            .split("--- output ---")
            .next()
            .expect("header before body");
        let failure_entries: Vec<&str> = block
            .lines()
            .filter(|line| line.trim_start().starts_with("FAILED test_"))
            .collect();
        assert_eq!(failure_entries.len(), 40, "{}", shaped.text);
        assert!(failure_entries[0].contains("test_0"), "{failure_entries:?}");
        assert!(
            shaped.text.contains("failures (showing 40 of 50):"),
            "{}",
            shaped.text
        );

        let ok = vm_shape(
            Some(0),
            false,
            b"error: this line mentions errors but exit is 0\n",
            b"",
            None,
            4096,
        );
        assert!(!ok.text.contains("failures:"), "{}", ok.text);
    }

    #[test]
    fn parses_cargo_jest_and_go_summaries() {
        let cargo = "test result: ok. 10 passed; 0 failed; 1 ignored; 0 measured\n\
                     test result: FAILED. 3 passed; 2 failed; 0 ignored; 0 measured\n";
        let shaped = vm_shape(Some(1), false, cargo.as_bytes(), b"", None, 4096);
        assert!(
            shaped
                .text
                .contains("tests: 13 passed, 2 failed, 1 ignored (cargo)"),
            "{}",
            shaped.text
        );
        // Dòng test result không lặp lại trong khối lỗi.
        assert!(!shaped.text.contains("failures:"), "{}", shaped.text);

        let jest = "Test Suites: 1 failed, 2 passed, 3 total\nTests:       2 failed, 10 passed, 12 total\n";
        let shaped = vm_shape(Some(1), false, jest.as_bytes(), b"", None, 4096);
        assert!(
            shaped
                .text
                .contains("tests: 10 passed, 2 failed, 12 total (jest)"),
            "{}",
            shaped.text
        );

        let go = "ok\tgithub.com/x/y\t0.123s\nFAIL\tgithub.com/x/z\t0.456s\n";
        let shaped = vm_shape(Some(1), false, go.as_bytes(), b"", None, 4096);
        assert!(shaped.text.contains("(go)"), "{}", shaped.text);
        assert!(shaped.text.contains("FAIL"), "{}", shaped.text);
    }

    #[test]
    fn timeout_status_line_is_explicit() {
        let shaped = shape_output(
            None,
            true,
            "; 120.0s; 8 byte",
            "shell: sh\nsandbox: vm\n",
            b"partial\n",
            b"",
            8,
            None,
            4096,
            true,
        );
        assert_eq!(
            shaped.text.lines().next(),
            Some("exit code: (hết thời gian); 120.0s; 8 byte")
        );
        assert_eq!(shaped.exit_code, None);
        assert!(shaped.text.contains("partial"));
    }

    #[test]
    fn popped_failure_lines_stay_in_body_after_dedupe() {
        let mut stdout = String::new();
        for index in 0..30 {
            stdout.push_str(&format!("error: E{index:02}\n"));
        }
        stdout.push_str(&"noise ".repeat(5_000));
        let shaped = vm_shape(Some(1), false, stdout.as_bytes(), b"", None, 1_000);
        assert!(shaped.truncated, "{}", shaped.text);
        let (header, body) = shaped
            .text
            .split_once("--- output ---\n")
            .expect("sections");
        assert!(header.contains("failures (showing "), "{header}");
        let kept = (0..30)
            .filter(|index| header.contains(&format!("error: E{index:02}")))
            .count();
        assert!(
            kept > 0 && kept < 30,
            "limit phải ép pop một phần failures, còn {kept}: {header}"
        );
        let mut popped_in_body = 0;
        for index in 0..30 {
            let label = format!("error: E{index:02}");
            if header.contains(&label) {
                assert!(
                    !body.contains(&label),
                    "dòng còn trong failures không được lặp trong body: {body}"
                );
            } else if body.contains(&label) {
                popped_in_body += 1;
            }
        }
        assert!(
            popped_in_body > 0,
            "dòng bị pop khỏi failures phải còn trong body:\n{body}"
        );
        assert!(
            body.contains(DEDUPED_FAILURES_MARKER),
            "marker chỉ cho các dòng còn trong header:\n{body}"
        );
    }

    #[test]
    fn dedupes_body_error_lines_listed_in_failures_block() {
        let stdout = "start\n\
                      error: alpha failed\n\
                      keep this context line\n\
                      error: beta failed\n\
                      tail line\n";
        let shaped = vm_shape(Some(1), false, stdout.as_bytes(), b"", None, 4096);
        let (header, body) = shaped
            .text
            .split_once("--- output ---\n")
            .expect("sections");
        assert_eq!(
            header.matches("error: alpha failed").count(),
            1,
            "khối failures: nêu lỗi đúng một lần:\n{header}"
        );
        assert_eq!(
            header.matches("error: beta failed").count(),
            1,
            "khối failures: nêu lỗi đúng một lần:\n{header}"
        );
        assert!(
            body.contains("start")
                && body.contains("keep this context line")
                && body.contains("tail line"),
            "giữ nguyên các dòng khác:\n{body}"
        );
        assert!(
            !body.contains("error: alpha failed") && !body.contains("error: beta failed"),
            "thân output không lặp lại dòng đã nêu:\n{body}"
        );
        assert_eq!(
            body.matches(DEDUPED_FAILURES_MARKER).count(),
            1,
            "marker một lần:\n{body}"
        );

        // Tắt cờ: thân output giữ nguyên dòng lỗi như trước.
        let total = stdout.len() as u64;
        let suffix = format!("; 0.0s; {total} byte");
        let disabled = shape_output(
            Some(1),
            false,
            &suffix,
            "shell: sh\nsandbox: vm\n",
            stdout.as_bytes(),
            b"",
            total,
            None,
            4096,
            false,
        );
        let (_, body) = disabled
            .text
            .split_once("--- output ---\n")
            .expect("sections");
        assert!(
            body.contains("error: alpha failed") && body.contains("error: beta failed"),
            "{body}"
        );
        assert!(!body.contains(DEDUPED_FAILURES_MARKER), "{body}");
    }

    #[test]
    fn printed_takes_the_output_back_out() {
        let own = "một\n--- output ---\nhai\n";
        assert_eq!(
            printed(&format!(
                "exit code: 3; 0.0s; 8 byte\nshell: bash\n--- output ---\n{own}"
            )),
            own
        );
        assert_eq!(
            printed("đang chạy\n--- output ---\n"),
            "đang chạy\n--- output ---\n"
        );
        assert_eq!(
            printed("exit code: 1\nTESTS: 1 failed"),
            "exit code: 1\nTESTS: 1 failed"
        );
        let deduped = format!(
            "exit code: 1; 0.1s; 9 byte\nfailures:\n  error: hỏng\n--- output ---\ntrước\n{DEDUPED_FAILURES_MARKER}\nsau\n"
        );
        assert_eq!(printed(&deduped), "trước\nerror: hỏng\nsau\n");
    }
}
