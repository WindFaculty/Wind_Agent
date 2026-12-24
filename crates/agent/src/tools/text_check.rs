//! `text_check` (FW3): kiểm các ràng buộc đếm được của một bản nháp bằng mã.
//!
//! Model liệt kê ràng buộc theo kiểu có sẵn; tool đếm và chỉ chỗ sai đầu
//! tiên. Kiểu hoặc đơn vị không biết trả `UNSUPPORTED`, không bao giờ tính là
//! đạt. Regex dùng crate `regex` (thời gian tuyến tính) nên không cần timeout.

use std::collections::HashMap;

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use unicode_normalization::UnicodeNormalization as _;
use windagent_session_api::ToolKind;
use windagent_workspace::read::{ReadResult, read_text};

use crate::tool_api::{
    DefaultPolicy, FileActionKind, Tool, ToolContext, ToolManifest, ToolOutcome, file_action,
    params_schema,
};
use crate::tools::solution_check::checks_done;

pub const TOOL_NAME: &str = "text_check";
/// Số lần kiểm tối đa cho một lượt người dùng (hoặc một phiên worker).
pub const MAX_CHECKS: usize = 3;
const MAX_CONSTRAINTS: usize = 40;
const MAX_TEXT_BYTES: usize = 200 * 1024;
const MAX_PATTERN_BYTES: usize = 500;
const REPORT_LIMIT: usize = 3_000;
const EXCERPT_CHARS: usize = 60;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TextCheckParams {
    /// Draft to check (give `text` or `path`).
    #[serde(default)]
    pub text: Option<String>,
    /// Workspace file holding the draft.
    #[serde(default)]
    pub path: Option<String>,
    pub constraints: Vec<Constraint>,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Constraint {
    /// count, phrase, starts_with, ends_with, case, forbidden_chars, regex,
    /// order, max_word_repeat, json_valid.
    #[serde(rename = "type")]
    pub kind: String,
    /// count: chars, words, sentences, paragraphs, lines, list_items,
    /// headings, code_blocks.
    #[serde(default)]
    pub unit: Option<String>,
    /// Text the type works on. regex: Rust syntax (no lookaround or
    /// backreferences); ^ and $ match at every line, \A and \z only at the
    /// ends of the whole text.
    #[serde(default)]
    pub value: Option<String>,
    /// order: phrases in the required order.
    #[serde(default)]
    pub values: Option<Vec<String>>,
    #[serde(default)]
    pub min: Option<u64>,
    #[serde(default)]
    pub max: Option<u64>,
    #[serde(default)]
    pub exact: Option<u64>,
    #[serde(default)]
    pub case_sensitive: Option<bool>,
    /// all (default), each_paragraph, each_sentence, each_line.
    #[serde(default)]
    pub scope: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Verdict {
    Pass(String),
    Fail(String),
    Unsupported(String),
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split_whitespace()
        .filter(|word| word.chars().any(char::is_alphanumeric))
}

fn paragraphs(text: &str) -> Vec<&str> {
    let mut blocks = Vec::new();
    let mut start = None;
    let mut end = 0;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        if line.trim().is_empty() {
            if let Some(from) = start.take() {
                blocks.push(text[from..end].trim_end());
            }
        } else {
            start.get_or_insert(offset);
            end = offset + line.len();
        }
        offset += line.len();
    }
    if let Some(from) = start {
        blocks.push(text[from..end].trim_end());
    }
    blocks
}

fn non_empty_lines(text: &str) -> Vec<&str> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .collect()
}

fn list_marker_len(line: &str) -> Option<usize> {
    let trimmed = line.trim_start();
    let indent = line.len() - trimmed.len();
    for marker in ["- ", "* ", "+ ", "• "] {
        if trimmed.starts_with(marker) {
            return Some(indent + marker.len());
        }
    }
    let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
    let rest = &trimmed[digits..];
    (digits > 0 && (rest.starts_with(". ") || rest.starts_with(") "))).then(|| indent + digits + 2)
}

/// Câu kết thúc ở `. ! ? …` theo sau là khoảng trắng hoặc hết đoạn; hết đoạn
/// văn cũng kết thúc câu. Số thứ tự của danh sách không tính là câu.
fn sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for paragraph in paragraphs(text) {
        let cleaned: Vec<&str> = paragraph
            .lines()
            .map(|line| list_marker_len(line).map_or(line, |len| &line[len..]))
            .collect();
        let joined = cleaned.join("\n");
        let mut current = String::new();
        let mut chars = joined.chars().peekable();
        while let Some(ch) = chars.next() {
            current.push(ch);
            if !matches!(ch, '.' | '!' | '?' | '…') {
                continue;
            }
            while let Some(&next) = chars.peek() {
                if matches!(
                    next,
                    '.' | '!' | '?' | '…' | '"' | '\'' | '”' | '’' | ')' | ']'
                ) {
                    current.push(next);
                    chars.next();
                } else {
                    break;
                }
            }
            if chars.peek().is_none_or(|next| next.is_whitespace()) {
                out.push(std::mem::take(&mut current));
            }
        }
        out.push(current);
    }
    out.into_iter()
        .map(|sentence| sentence.trim().to_string())
        .filter(|sentence| sentence.chars().any(char::is_alphanumeric))
        .collect()
}

fn count_unit(unit: &str, text: &str) -> Option<u64> {
    let count = match unit {
        "chars" => text.trim().chars().count(),
        "words" => words(text).count(),
        "sentences" => sentences(text).len(),
        "paragraphs" => paragraphs(text).len(),
        "lines" => non_empty_lines(text).len(),
        "list_items" => text
            .lines()
            .filter(|line| list_marker_len(line).is_some())
            .count(),
        "headings" => text
            .lines()
            .filter(|line| line.trim_start().starts_with('#'))
            .count(),
        "code_blocks" => {
            text.lines()
                .filter(|line| line.trim_start().starts_with("```"))
                .count()
                / 2
        }
        _ => return None,
    };
    Some(count as u64)
}

/// Số lần `needle` xuất hiện nguyên từ (biên không phải chữ/số).
fn phrase_positions(haystack: &str, needle: &str) -> Vec<usize> {
    let word_edge = |ch: Option<char>| ch.is_none_or(|ch| !ch.is_alphanumeric());
    let starts_alnum = needle.chars().next().is_some_and(char::is_alphanumeric);
    let ends_alnum = needle.chars().last().is_some_and(char::is_alphanumeric);
    haystack
        .match_indices(needle)
        .filter(|(at, found)| {
            (!starts_alnum || word_edge(haystack[..*at].chars().next_back()))
                && (!ends_alnum || word_edge(haystack[at + found.len()..].chars().next()))
        })
        .map(|(at, _)| at)
        .collect()
}

fn excerpt(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(EXCERPT_CHARS) {
        Some((cut, _)) => format!("{}…", &flat[..cut]),
        None => flat,
    }
}

fn position(text: &str, at: usize) -> String {
    let line = text[..at].matches('\n').count() + 1;
    let from = text[..at].rfind('\n').map_or(0, |index| index + 1);
    let to = text[at..].find('\n').map_or(text.len(), |index| at + index);
    format!("line {line}: \"{}\"", excerpt(&text[from..to]))
}

fn bounds(constraint: &Constraint) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(exact) = constraint.exact {
        parts.push(format!("exactly {exact}"));
    }
    if let Some(min) = constraint.min {
        parts.push(format!("at least {min}"));
    }
    if let Some(max) = constraint.max {
        parts.push(format!("at most {max}"));
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

fn within(constraint: &Constraint, count: u64) -> bool {
    constraint.exact.is_none_or(|exact| count == exact)
        && constraint.min.is_none_or(|min| count >= min)
        && constraint.max.is_none_or(|max| count <= max)
}

fn counted(constraint: &Constraint, count: u64, what: &str, note: Option<String>) -> Verdict {
    let want = bounds(constraint).unwrap_or_default();
    let mut detail = format!("{what} = {count} (want {want})");
    if within(constraint, count) {
        Verdict::Pass(detail)
    } else {
        if let Some(note) = note {
            detail.push_str("; ");
            detail.push_str(&note);
        }
        Verdict::Fail(detail)
    }
}

/// Đánh giá một ràng buộc trên một đơn vị văn bản.
fn check_unit(constraint: &Constraint, text: &str) -> Verdict {
    let sensitive = constraint.case_sensitive.unwrap_or(false);
    let fold = |value: &str| {
        let value: String = value.nfc().collect();
        if sensitive {
            value
        } else {
            value.to_lowercase()
        }
    };
    let value = constraint.value.as_deref().filter(|v| !v.is_empty());
    let need_value = || Verdict::Unsupported("needs a non-empty value".to_string());
    match constraint.kind.as_str() {
        "count" => {
            let Some(unit) = constraint.unit.as_deref() else {
                return Verdict::Unsupported("count needs a unit".to_string());
            };
            let Some(count) = count_unit(unit, text) else {
                return Verdict::Unsupported(format!("unknown unit {unit}"));
            };
            if bounds(constraint).is_none() {
                return Verdict::Unsupported("needs min, max or exact".to_string());
            }
            counted(constraint, count, unit, None)
        }
        "phrase" => {
            let Some(value) = value else {
                return need_value();
            };
            let folded = fold(text);
            let found = phrase_positions(&folded, &fold(value));
            let mut constraint = constraint.clone();
            if bounds(&constraint).is_none() {
                constraint.min = Some(1);
            }
            let note = found.first().map(|&at| position(&folded, at));
            counted(
                &constraint,
                found.len() as u64,
                &format!("occurrences of \"{}\"", excerpt(value)),
                note,
            )
        }
        kind @ ("starts_with" | "ends_with") => {
            let Some(value) = value else {
                return need_value();
            };
            let body = fold(text.trim());
            let wanted = fold(value.trim());
            let chars = wanted.chars().count();
            let (ok, actual) = if kind == "starts_with" {
                (body.starts_with(&wanted), excerpt(&body))
            } else {
                let skip = body.chars().count().saturating_sub(chars.max(20));
                (body.ends_with(&wanted), body.chars().skip(skip).collect())
            };
            if ok {
                Verdict::Pass(format!("{kind} \"{}\"", excerpt(value)))
            } else {
                Verdict::Fail(format!(
                    "{kind} \"{}\"; actual \"{}\"",
                    excerpt(value),
                    excerpt(&actual)
                ))
            }
        }
        "case" => {
            let upper = match constraint.value.as_deref() {
                Some("upper") => true,
                Some("lower") => false,
                _ => return Verdict::Unsupported("case value is upper or lower".to_string()),
            };
            let wrong = text.char_indices().find(|(_, ch)| {
                if upper {
                    ch.is_lowercase()
                } else {
                    ch.is_uppercase()
                }
            });
            match wrong {
                None => Verdict::Pass("case".to_string()),
                Some((at, _)) => Verdict::Fail(format!("wrong case at {}", position(text, at))),
            }
        }
        "forbidden_chars" => {
            let Some(value) = value else {
                return need_value();
            };
            let banned: Vec<char> = value.nfc().collect();
            let found: Vec<usize> = text
                .char_indices()
                .filter(|(_, ch)| banned.contains(ch))
                .map(|(at, _)| at)
                .collect();
            match found.first() {
                None => Verdict::Pass("no forbidden characters".to_string()),
                Some(&at) => Verdict::Fail(format!(
                    "{} forbidden characters; first at {}",
                    found.len(),
                    position(text, at)
                )),
            }
        }
        "regex" => {
            let Some(pattern) = value else {
                return need_value();
            };
            if pattern.len() > MAX_PATTERN_BYTES {
                return Verdict::Unsupported("pattern too long".to_string());
            }
            let pattern: String = pattern.nfc().collect();
            let regex = match regex::RegexBuilder::new(&pattern)
                .case_insensitive(!sensitive)
                .multi_line(true)
                .size_limit(1 << 20)
                .build()
            {
                Ok(regex) => regex,
                Err(error) => {
                    return Verdict::Unsupported(format!(
                        "bad pattern: {}",
                        excerpt(&error.to_string())
                    ));
                }
            };
            let mut found = regex.find_iter(text);
            let first = found.next().map(|m| m.start());
            let count = first.map_or(0, |_| 1 + found.count() as u64);
            let mut constraint = constraint.clone();
            if bounds(&constraint).is_none() {
                constraint.min = Some(1);
            }
            let note = first.map(|at| position(text, at));
            counted(&constraint, count, "regex matches", note)
        }
        "order" => {
            let Some(values) = constraint.values.as_ref().filter(|v| !v.is_empty()) else {
                return Verdict::Unsupported("order needs values".to_string());
            };
            let folded = fold(text);
            let mut from = 0;
            for wanted in values {
                let needle = fold(wanted);
                match folded[from..].find(&needle) {
                    Some(at) => from += at + needle.len(),
                    None => {
                        return Verdict::Fail(format!(
                            "\"{}\" is missing or out of order",
                            excerpt(wanted)
                        ));
                    }
                }
            }
            Verdict::Pass("order".to_string())
        }
        "max_word_repeat" => {
            let Some(max) = constraint.max else {
                return Verdict::Unsupported("needs max".to_string());
            };
            let mut counts: HashMap<String, u64> = HashMap::new();
            for word in words(&fold(text)) {
                let word = word.trim_matches(|ch: char| !ch.is_alphanumeric());
                *counts.entry(word.to_string()).or_default() += 1;
            }
            let worst = counts
                .into_iter()
                .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)));
            match worst {
                Some((word, count)) if count > max => {
                    Verdict::Fail(format!("\"{word}\" appears {count} times (max {max})"))
                }
                _ => Verdict::Pass(format!("no word above {max}")),
            }
        }
        "json_valid" => {
            let body = text.trim();
            let body = body
                .strip_prefix("```")
                .and_then(|rest| rest.split_once('\n'))
                .and_then(|(_, rest)| rest.strip_suffix("```"))
                .unwrap_or(body);
            match serde_json::from_str::<Value>(body) {
                Ok(_) => Verdict::Pass("valid JSON".to_string()),
                Err(error) => Verdict::Fail(format!("invalid JSON: {error}")),
            }
        }
        other => Verdict::Unsupported(format!("unknown type {}", excerpt(other))),
    }
}

fn check(constraint: &Constraint, text: &str) -> Verdict {
    let scope = constraint.scope.as_deref().unwrap_or("all");
    let units: Vec<String> = match scope {
        "all" => return check_unit(constraint, text),
        "each_paragraph" => paragraphs(text).iter().map(|s| s.to_string()).collect(),
        "each_sentence" => sentences(text),
        "each_line" => non_empty_lines(text)
            .iter()
            .map(|s| s.to_string())
            .collect(),
        other => return Verdict::Unsupported(format!("unknown scope {}", excerpt(other))),
    };
    if units.is_empty() {
        return Verdict::Fail(format!("{scope}: the text has no unit to check"));
    }
    for (index, unit) in units.iter().enumerate() {
        match check_unit(constraint, unit) {
            Verdict::Pass(_) => {}
            Verdict::Fail(detail) => {
                return Verdict::Fail(format!(
                    "{scope} #{} of {}: {detail}; unit \"{}\"",
                    index + 1,
                    units.len(),
                    excerpt(unit)
                ));
            }
            unsupported => return unsupported,
        }
    }
    Verdict::Pass(format!("{scope}: all {} units", units.len()))
}

/// Báo cáo và cờ "không ràng buộc nào trượt".
#[must_use]
pub fn report(text: &str, constraints: &[Constraint]) -> (String, bool) {
    let text: String = text.replace("\r\n", "\n").nfc().collect();
    let mut lines = Vec::new();
    let (mut failed, mut unsupported) = (0usize, 0usize);
    for (index, constraint) in constraints.iter().enumerate() {
        let (label, detail) = match check(constraint, &text) {
            Verdict::Pass(detail) => ("PASS", detail),
            Verdict::Fail(detail) => {
                failed += 1;
                ("FAIL", detail)
            }
            Verdict::Unsupported(detail) => {
                unsupported += 1;
                ("UNSUPPORTED", detail)
            }
        };
        lines.push(format!(
            "{}. {label} {}: {detail}",
            index + 1,
            constraint.kind
        ));
    }
    let mut summary = format!(
        "{} passed, {failed} failed, {unsupported} unsupported.",
        constraints.len() - failed - unsupported
    );
    if unsupported > 0 {
        summary.push_str(" Unsupported items are NOT verified; check them yourself.");
    }
    // Trượt trước để phần bị cắt (nếu có) chỉ là dòng đạt.
    lines.sort_by_key(|line| line.contains(". PASS "));
    let mut out = summary;
    for line in lines {
        if out.len() + line.len() + 1 > REPORT_LIMIT {
            out.push_str("\n[more lines omitted]");
            break;
        }
        out.push('\n');
        out.push_str(&line);
    }
    (out, failed == 0)
}

pub struct TextCheck;

impl TextCheck {
    fn draft(ctx: &ToolContext, params: &TextCheckParams) -> Result<String, String> {
        match (&params.text, &params.path) {
            (Some(text), None) => Ok(text.clone()),
            (None, Some(path)) => {
                let resolved = ctx.resolve(path).map_err(|error| error.to_string())?;
                match read_text(ctx.workspace.as_ref(), &resolved) {
                    Ok(ReadResult::Text(read)) => Ok(read.text),
                    Ok(_) => Err(format!("{path} is not a text file")),
                    Err(error) => Err(error.to_string()),
                }
            }
            _ => Err("give exactly one of `text` or `path`".to_string()),
        }
    }
}

impl Tool for TextCheck {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: TOOL_NAME.to_string(),
            description: "Check a draft against typed constraints by counting in code. Words are whitespace-separated clusters with a letter or digit (a Vietnamese syllable is one word); chars are Unicode scalars after NFC; sentences end at . ! ? … before a space or paragraph end; paragraphs are split by blank lines; matching ignores case unless case_sensitive. Unknown types return UNSUPPORTED: verify those yourself. At most 3 calls per task.".to_string(),
            parameters: params_schema::<TextCheckParams>(),
            kind: ToolKind::Read,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(
        &self,
        args: &Value,
        ctx: &ToolContext,
    ) -> Result<Vec<windagent_policy_api::Action>, String> {
        match args.get("path").and_then(Value::as_str) {
            Some(path) => Ok(vec![file_action(
                &ctx.workspace,
                path,
                FileActionKind::Read,
            )?]),
            None => Ok(vec![windagent_policy_api::Action::Other]),
        }
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: TextCheckParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => return ToolOutcome::error(format!("Invalid parameters: {error}")),
            };
            let done = checks_done(ctx, TOOL_NAME);
            if done >= MAX_CHECKS {
                return ToolOutcome::error(format!(
                    "No checks left ({MAX_CHECKS} used). Reply with the draft that passed the most constraints, not necessarily the latest one."
                ));
            }
            if params.constraints.is_empty() || params.constraints.len() > MAX_CONSTRAINTS {
                return ToolOutcome::error(format!("Give 1 to {MAX_CONSTRAINTS} constraints."));
            }
            let text = match Self::draft(ctx, &params) {
                Ok(text) => text,
                Err(message) => return ToolOutcome::error(message),
            };
            if text.len() > MAX_TEXT_BYTES {
                return ToolOutcome::error("Draft is larger than 200 KiB.");
            }
            let (body, ok) = report(&text, &params.constraints);
            let mut body = format!("[check {}/{MAX_CHECKS}]\n{body}", done + 1);
            if done + 1 == MAX_CHECKS {
                body.push_str("\nThat was the last check: reply with the draft that passed the most constraints, not necessarily the latest one.");
            }
            if ok {
                ToolOutcome::ok(body)
            } else {
                ToolOutcome::error(body)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn one(text: &str, constraint: Value) -> Verdict {
        let constraint: Constraint = serde_json::from_value(constraint).expect("constraint");
        let text: String = text.nfc().collect();
        check(&constraint, &text)
    }

    fn passes(text: &str, constraint: Value) {
        let verdict = one(text, constraint.clone());
        assert!(
            matches!(verdict, Verdict::Pass(_)),
            "{constraint} {verdict:?}"
        );
    }

    fn fails(text: &str, constraint: Value) {
        let verdict = one(text, constraint.clone());
        assert!(
            matches!(verdict, Verdict::Fail(_)),
            "{constraint} {verdict:?}"
        );
    }

    const DOC: &str =
        "# Tiêu đề\n\nXin chào bạn. Hôm nay trời đẹp!\n\n- một\n- hai\n\n```\nx = 1\n```";

    #[test]
    fn counts_each_unit_at_its_boundaries() {
        for (unit, count) in [
            ("paragraphs", 4),
            ("lines", 7),
            ("list_items", 2),
            ("headings", 1),
            ("code_blocks", 1),
        ] {
            let exact = |n: u64| json!({"type": "count", "unit": unit, "exact": n});
            passes(DOC, exact(count));
            fails(DOC, exact(count + 1));
        }
        let text = "Giá là 3.14 đồng. Thật không?! Vâng…";
        passes(
            text,
            json!({"type": "count", "unit": "sentences", "exact": 3}),
        );
        passes(
            text,
            json!({"type": "count", "unit": "words", "min": 7, "max": 7}),
        );
        fails(text, json!({"type": "count", "unit": "words", "max": 6}));
        passes(
            "1. Một.\n2. Hai.",
            json!({"type": "count", "unit": "sentences", "exact": 2}),
        );
        passes("", json!({"type": "count", "unit": "words", "exact": 0}));
    }

    #[test]
    fn vietnamese_counts_do_not_depend_on_normalization_form() {
        let composed = "Tiếng Việt";
        let decomposed: String = composed.nfd().collect();
        assert_ne!(composed, decomposed);
        for text in [composed, decomposed.as_str()] {
            passes(text, json!({"type": "count", "unit": "chars", "exact": 10}));
            passes(text, json!({"type": "phrase", "value": "việt", "exact": 1}));
        }
    }

    #[test]
    fn phrase_edges_and_case() {
        let text = "Mèo và mèo con. Mèocon.";
        passes(text, json!({"type": "phrase", "value": "mèo", "exact": 2}));
        passes(
            text,
            json!({"type": "phrase", "value": "mèo", "case_sensitive": true, "exact": 1}),
        );
        passes(text, json!({"type": "phrase", "value": "chó", "max": 0}));
        fails(text, json!({"type": "phrase", "value": "chó"}));
        passes(text, json!({"type": "starts_with", "value": "mèo và"}));
        fails(text, json!({"type": "starts_with", "value": "và"}));
        passes(text, json!({"type": "ends_with", "value": "mèocon."}));
        fails(text, json!({"type": "ends_with", "value": "mèo"}));
        passes("ĐẸP QUÁ 1!", json!({"type": "case", "value": "upper"}));
        fails("ĐẸp", json!({"type": "case", "value": "upper"}));
        passes("đẹp", json!({"type": "case", "value": "lower"}));
        fails("Đẹp", json!({"type": "case", "value": "lower"}));
    }

    #[test]
    fn chars_regex_order_repeat_json_and_scope() {
        passes("abc", json!({"type": "forbidden_chars", "value": ",;"}));
        fails("a, b", json!({"type": "forbidden_chars", "value": ",;"}));
        passes(
            "a1 b2",
            json!({"type": "regex", "value": "[a-z][0-9]", "exact": 2}),
        );
        fails("ab", json!({"type": "regex", "value": "[0-9]"}));
        passes("a\nXin chào", json!({"type": "regex", "value": "^Xin"}));
        fails("a\nXin chào", json!({"type": "regex", "value": "\\AXin"}));
        passes(
            "Mở bài, thân bài, kết bài",
            json!({"type": "order", "values": ["mở", "thân", "kết"]}),
        );
        fails(
            "kết rồi mở",
            json!({"type": "order", "values": ["mở", "kết"]}),
        );
        passes("a b a", json!({"type": "max_word_repeat", "max": 2}));
        fails("a b a, a", json!({"type": "max_word_repeat", "max": 2}));
        passes("```json\n{\"a\": 1}\n```", json!({"type": "json_valid"}));
        fails("{a: 1}", json!({"type": "json_valid"}));
        let text = "Một hai ba.\n\nMột hai.";
        passes(
            text,
            json!({"type": "count", "unit": "words", "max": 3, "scope": "each_paragraph"}),
        );
        fails(
            text,
            json!({"type": "count", "unit": "words", "min": 3, "scope": "each_sentence"}),
        );
        fails(
            "",
            json!({"type": "phrase", "value": "a", "scope": "each_line"}),
        );
    }

    #[test]
    fn unknown_or_incomplete_constraints_are_never_passes() {
        for constraint in [
            json!({"type": "rhymes"}),
            json!({"type": "count", "unit": "pages", "max": 1}),
            json!({"type": "count", "unit": "words"}),
            json!({"type": "regex", "value": "("}),
            json!({"type": "phrase", "value": "a", "scope": "each_page"}),
        ] {
            assert!(
                matches!(one("a", constraint.clone()), Verdict::Unsupported(_)),
                "{constraint}"
            );
        }
        let constraint: Constraint = serde_json::from_value(json!({"type": "rhymes"})).expect("c");
        let (text, ok) = report("a", &[constraint]);
        assert!(ok);
        assert!(text.contains("1 unsupported"), "{text}");
        assert!(text.contains("NOT verified"), "{text}");
    }

    #[test]
    fn report_is_bounded_and_lists_failures_first() {
        let mut constraints: Vec<Constraint> = (0..39)
            .map(|_| serde_json::from_value(json!({"type": "phrase", "value": "a"})).expect("c"))
            .collect();
        constraints
            .push(serde_json::from_value(json!({"type": "phrase", "value": "z"})).expect("c"));
        let long = "a ".repeat(2_000);
        let (text, ok) = report(&long, &constraints);
        assert!(!ok);
        assert!(text.len() <= REPORT_LIMIT + 30, "{}", text.len());
        assert!(
            text.lines().nth(1).expect("line").contains("40. FAIL"),
            "{text}"
        );
    }
}
