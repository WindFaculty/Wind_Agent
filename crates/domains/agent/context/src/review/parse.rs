//! Parser cho output thô của reviewer (M4 P5.2, A5 §3.2.3/§3.2.4): đọc khung
//! skeleton chính xác (`F<n> severity=…`, các dòng trường, phần Declined,
//! dòng `VERDICT:` cuối) thành [`ParsedReview`]. Parser chỉ đọc cấu trúc,
//! không kiểm chứng sự thật — mọi rule host (tồn tại tệp, spec được trích,
//! confidence, dedupe…) nằm ở [`super::validate`].
//!
//! Chịu được drift của model yếu: dòng trống thừa, markdown bold/backtick,
//! hoa thường của verdict/severity/key, trường nằm cùng dòng, dòng nối tiếp
//! không key. Không bao giờ đoán: verdict thiếu, lạ hay mâu thuẫn thì `None`
//! (caller map về `invalid`, không bao giờ `ready`); block finding không đọc
//! nổi các trường bắt buộc thì đếm `malformed`, không lặng lẽ thành finding.

use crate::review_marker::ReviewVerdict;

/// Một finding reviewer đưa ra, nguyên văn các trường skeleton (chưa lọc).
/// `id` là số thuần không kèm `F` (ví dụ `"1"`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RawFinding {
    pub id: String,
    pub severity: String,
    pub path: String,
    pub line: u64,
    pub confidence: u8,
    pub spec: String,
    pub claim: String,
    pub counterexample: String,
    pub fix: String,
    pub false_positive: String,
}

/// Kết quả đọc một output thô: verdict (nếu có duy nhất một giá trị hợp lệ),
/// các finding đọc được, số block finding hỏng cấu trúc, và các dòng
/// `Declined to judge` (validate sẽ cắt ở 20 dòng, rule 13).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedReview {
    pub verdict: Option<ReviewVerdict>,
    pub findings: Vec<RawFinding>,
    pub malformed: u32,
    pub declined: Vec<String>,
}

/// Key của skeleton và tên chuẩn hoá trong builder. `false-positive` có vài
/// cách viết, gom về một trường.
const KEYS: &[(&str, &str)] = &[
    ("false-positive", "false_positive"),
    ("false_positive", "false_positive"),
    ("falsepositive", "false_positive"),
    ("counterexample", "counterexample"),
    ("severity", "severity"),
    ("location", "location"),
    ("confidence", "confidence"),
    ("spec", "spec"),
    ("claim", "claim"),
    ("fix", "fix"),
    ("path", "path"),
    ("line", "line"),
];

/// Bỏ markdown trang trí đầu/cuối dòng: khoảng trắng, heading `#`, bullet
/// `-`/`*`, blockquote `>`, bold/backtick. Chỉ lột ký tự ASCII trang trí ở
/// biên, không đụng nội dung phía sau.
fn strip_markdown(line: &str) -> String {
    let mut s = line.trim();
    while let Some(first) = s.chars().next() {
        if matches!(first, '#' | '-' | '*' | '>' | '`' | ' ' | '\t') {
            s = s[first.len_utf8()..].trim_start();
        } else {
            break;
        }
    }
    s.trim_end_matches(['*', '`']).trim_end().to_string()
}

/// Giá trị thô sau `VERDICT:` của một dòng (đã lột markdown), `None` khi dòng
/// không phải dòng verdict. Chấp nhận `Verdict :` và liệt kê `1. VERDICT:`.
fn verdict_value(line: &str) -> Option<String> {
    let cleaned = strip_markdown(line);
    let cleaned = strip_enumeration(&cleaned);
    let lower = cleaned.to_ascii_lowercase();
    let rest = lower.strip_prefix("verdict")?;
    let rest = rest.trim_start();
    let value = rest.strip_prefix(':')?;
    Some(cleaned[cleaned.len() - value.len()..].to_string())
}

/// Bỏ tiền tố liệt kê kiểu `1.` / `2)` ở đầu dòng đã lột markdown.
fn strip_enumeration(s: &str) -> &str {
    let digits = s.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return s;
    }
    let rest = &s[digits..];
    if rest.starts_with('.') || rest.starts_with(')') {
        rest[1..].trim_start()
    } else {
        s
    }
}

/// Parse giá trị verdict thành enum. Chỉ chấp nhận một token verdict trọn
/// vẹn (đầu cuối lột bold/backtick/dấu câu): `ready`, `fix-first` /
/// `fix first` / `fix_first` / `fixfirst`, không phân biệt hoa thường.
/// Giá trị lạ hoặc kèm nội dung khác (`ready | fix-first` kiểu echo skeleton)
/// là mơ hồ → `None`.
fn parse_verdict_value(raw: &str) -> Option<ReviewVerdict> {
    let value = raw
        .trim()
        .trim_matches(|c| c == '*' || c == '`' || c == ' ')
        .trim()
        .trim_end_matches(['.', '!', ',', ';'])
        .trim()
        .to_ascii_lowercase();
    match value.as_str() {
        "ready" => Some(ReviewVerdict::Ready),
        "fix-first" | "fix_first" | "fix first" | "fixfirst" => Some(ReviewVerdict::FixFirst),
        _ => None,
    }
}

/// Verdict của cả output thô: thu mọi dòng verdict (không phân biệt vị trí),
/// chỉ trả `Some` khi có đúng một giá trị hợp lệ duy nhất. Thiếu dòng, một
/// dòng mơ hồ, hay hai giá trị mâu thuẫn đều là `None` — không đoán `ready`.
#[must_use]
pub fn verdict_of(text: &str) -> Option<ReviewVerdict> {
    let mut distinct: Vec<ReviewVerdict> = Vec::new();
    for line in text.lines() {
        let Some(raw) = verdict_value(line) else {
            continue;
        };
        let parsed = parse_verdict_value(&raw)?;
        if !distinct.contains(&parsed) {
            distinct.push(parsed);
        }
    }
    match distinct.as_slice() {
        [only] => Some(*only),
        _ => None,
    }
}

/// Heading markdown (hoặc dòng chữ đứng một mình kiểu `**Findings**`) →
/// phân loại vùng: findings, declined, hay vùng khác.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Findings,
    Declined,
    Other,
}

fn section_of(line: &str) -> Option<Section> {
    let trimmed = line.trim();
    let is_heading = trimmed.starts_with('#');
    let cleaned = strip_markdown(trimmed).to_ascii_lowercase();
    let word = cleaned.trim_end_matches(':').trim();
    if word == "findings" || word.starts_with("findings ") {
        return Some(Section::Findings);
    }
    if word == "declined to judge" || word.starts_with("declined ") {
        return Some(Section::Declined);
    }
    if is_heading {
        return Some(Section::Other);
    }
    None
}

/// Header block finding `F<n>` trên dòng đã lột markdown: trả id số thuần và
/// phần còn lại của dòng (có thể chứa các trường cùng dòng).
fn finding_header(cleaned: &str) -> Option<(String, String)> {
    let mut chars = cleaned.char_indices();
    let (_, first) = chars.next()?;
    if first != 'F' && first != 'f' {
        return None;
    }
    let mut end = first.len_utf8();
    for (idx, ch) in chars {
        if ch.is_ascii_digit() {
            end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if end == first.len_utf8() {
        return None;
    }
    let rest = &cleaned[end..];
    if let Some(next) = rest.chars().next()
        && !next.is_whitespace()
        && !matches!(next, ':' | '.' | ')' | '-' | '*' | '`' | '|')
    {
        return None;
    }
    let remainder = rest
        .trim_start_matches(|c: char| {
            c.is_whitespace() || matches!(c, ':' | '.' | ')' | '-' | '*' | '`')
        })
        .to_string();
    Some((cleaned[first.len_utf8()..end].to_string(), remainder))
}

/// Builder một block finding: các trường tuỳ chọn để phân biệt "thiếu" với
/// "rỗng" khi flush (thiếu trường bắt buộc → malformed; rỗng → validate bỏ).
#[derive(Debug, Default)]
struct FindingBuilder {
    id: String,
    severity: Option<String>,
    spec: Option<String>,
    location: Option<String>,
    path: Option<String>,
    line: Option<String>,
    claim: Option<String>,
    counterexample: Option<String>,
    fix: Option<String>,
    confidence: Option<String>,
    false_positive: Option<String>,
    last_field: Option<&'static str>,
}

impl FindingBuilder {
    fn slot(&mut self, field: &'static str) -> &mut Option<String> {
        match field {
            "severity" => &mut self.severity,
            "spec" => &mut self.spec,
            "location" => &mut self.location,
            "path" => &mut self.path,
            "line" => &mut self.line,
            "claim" => &mut self.claim,
            "counterexample" => &mut self.counterexample,
            "fix" => &mut self.fix,
            "confidence" => &mut self.confidence,
            _ => &mut self.false_positive,
        }
    }

    fn append(&mut self, field: &'static str, value: &str) {
        let value = value.trim();
        if value.is_empty() {
            // Ghi nhận trường tồn tại dù rỗng (validate sẽ bỏ vì rỗng).
            if self.slot(field).is_none() {
                *self.slot(field) = Some(String::new());
            }
            return;
        }
        let slot = self.slot(field);
        match slot {
            Some(existing) if !existing.is_empty() => {
                existing.push(' ');
                existing.push_str(value);
            }
            other => *other = Some(value.to_string()),
        }
    }

    /// Nối một đoạn không key (dòng nối tiếp) vào trường gần nhất.
    fn append_continuation(&mut self, text: &str) {
        if let (Some(field), text) = (self.last_field, text.trim())
            && !text.is_empty()
        {
            self.append(field, text);
        }
    }
}

/// Làm sạch một giá trị trường: lột khoảng trắng, bold, backtick hai đầu.
fn clean_value(raw: &str) -> String {
    raw.trim()
        .trim_matches(|c| c == '*' || c == '`')
        .trim()
        .to_string()
}

/// Tìm mọi vị trí `key=` trong một đoạn theo chuẩn [`KEYS`]: bắt đầu đoạn
/// hoặc sau khoảng trắng/bold/backtick, không phân biệt hoa thường. Trả
/// (offset byte, offset bắt đầu giá trị, key chuẩn).
fn key_hits(segment: &str) -> Vec<(usize, usize, &'static str)> {
    let bytes = segment.as_bytes();
    let boundary_ok =
        |pos: usize| -> bool { pos == 0 || matches!(bytes[pos - 1], b' ' | b'\t' | b'*' | b'`') };
    let mut hits: Vec<(usize, usize, &'static str)> = Vec::new();
    for (key, canonical) in KEYS {
        let mut start = 0;
        while start + key.len() < bytes.len() {
            let window = &bytes[start..start + key.len()];
            if window.eq_ignore_ascii_case(key.as_bytes())
                && bytes[start + key.len()] == b'='
                && boundary_ok(start)
            {
                hits.push((start, start + key.len() + 1, canonical));
                start += key.len() + 1;
            } else {
                start += 1;
            }
        }
    }
    hits.sort_by_key(|(pos, _, _)| *pos);
    // Bỏ các hit chồng lắp (ví dụ key ngắn nằm trong từ của key dài hơn).
    let mut kept: Vec<(usize, usize, &'static str)> = Vec::new();
    let mut covered_until = 0;
    for hit in hits {
        if hit.0 >= covered_until {
            covered_until = hit.1;
            kept.push(hit);
        }
    }
    kept
}

/// Áp một dòng của block vào builder: tách theo các mốc `key=`, đoạn trước
/// mốc đầu tiên là phần nối của trường trước.
fn apply_segment(builder: &mut FindingBuilder, segment: &str) {
    let hits = key_hits(segment);
    if hits.is_empty() {
        builder.append_continuation(segment);
        return;
    }
    let first_key_start = hits[0].0;
    if first_key_start > 0 {
        builder.append_continuation(&segment[..first_key_start]);
    }
    for (i, (_, value_start, canonical)) in hits.iter().enumerate() {
        let value_end = hits.get(i + 1).map_or(segment.len(), |(pos, _, _)| *pos);
        let value = clean_value(&segment[*value_start..value_end]);
        builder.append(canonical, &value);
        builder.last_field = Some(canonical);
    }
}

/// Lột một cặp ngoặc kép bao ngoài (đầu/cuối cùng một phía) của giá trị spec.
fn strip_outer_quotes(value: &str) -> String {
    let trimmed = value.trim();
    for (open, close) in [('"', '"'), ('“', '”'), ('\'', '\'')] {
        if trimmed.len() >= 2 && trimmed.starts_with(open) && trimmed.ends_with(close) {
            return trimmed[open.len_utf8()..trimmed.len() - close.len_utf8()].to_string();
        }
    }
    trimmed.to_string()
}

/// Chuẩn hoá severity về một trong ba nhãn chính tắc của skeleton.
fn canonical_severity(raw: &str) -> Option<&'static str> {
    let value = raw
        .trim()
        .trim_matches(|c| c == '*' || c == '`' || c == ' ')
        .trim_end_matches(['.', '!', ','])
        .trim()
        .to_ascii_lowercase();
    match value.as_str() {
        "critical" => Some("Critical"),
        "important" => Some("Important"),
        "minor" => Some("Minor"),
        _ => None,
    }
}

/// Flush một builder thành [`RawFinding`]; thiếu severity/confidence/location
/// đọc nổi hoặc spec thì `None` (malformed ở caller).
fn finish(builder: FindingBuilder) -> Option<RawFinding> {
    let severity = canonical_severity(builder.severity.as_deref()?)?;
    let confidence_raw = builder.confidence.as_deref()?;
    let confidence_token = confidence_raw.split_whitespace().next().unwrap_or_default();
    let confidence_token = confidence_token
        .strip_suffix("/10")
        .unwrap_or(confidence_token)
        .trim_end_matches(['.', ',']);
    let confidence: u32 = confidence_token.parse().ok()?;
    if confidence > 10 {
        return None;
    }
    let (path, line) = parse_location(&builder)?;
    Some(RawFinding {
        id: builder.id,
        severity: severity.to_string(),
        path,
        line,
        confidence: confidence as u8,
        spec: strip_outer_quotes(builder.spec.as_deref()?),
        claim: builder.claim.unwrap_or_default(),
        counterexample: builder.counterexample.unwrap_or_default(),
        fix: builder.fix.unwrap_or_default(),
        false_positive: builder.false_positive.unwrap_or_default(),
    })
}

/// Đọc `location=<path:line>` hoặc cặp `path=` + `line=`.
fn parse_location(builder: &FindingBuilder) -> Option<(String, u64)> {
    if let Some(location) = builder.location.as_deref().filter(|v| !v.trim().is_empty()) {
        let cleaned = location
            .trim()
            .trim_matches(|c| c == '<' || c == '>' || c == '`' || c == '*')
            .trim();
        if let Some((path, line)) = cleaned.rsplit_once(':') {
            let line = line.trim().trim_end_matches(['.', ',']);
            if !line.is_empty() && line.bytes().all(|b| b.is_ascii_digit()) {
                let path = path.trim().trim_matches(|c| c == '`' || c == '*');
                if !path.is_empty() {
                    return Some((path.to_string(), line.parse().ok()?));
                }
            }
        }
        // location hỏng thì path/line riêng vẫn cứu được block.
        builder.path.as_ref()?;
    }
    let path = builder.path.as_deref()?.trim();
    let line: u64 = builder.line.as_deref()?.trim().parse().ok()?;
    if path.is_empty() {
        return None;
    }
    Some((path.to_string(), line))
}

/// Đọc toàn bộ output thô của reviewer theo skeleton §3.2.3. Vùng findings
/// là phần sau heading `## Findings` (nếu có) tới heading Declined khác hoặc
/// dòng verdict; không có heading Findings thì quét toàn văn trừ vùng
/// Declined. Block `F<n>` thiếu trường bắt buộc đếm vào `malformed`.
#[must_use]
pub fn parse_review(text: &str) -> ParsedReview {
    let has_findings_heading = text
        .lines()
        .any(|line| section_of(line) == Some(Section::Findings));
    let mut in_findings = !has_findings_heading;
    let mut in_declined = false;
    let mut current: Option<FindingBuilder> = None;
    let mut findings: Vec<RawFinding> = Vec::new();
    let mut malformed: u32 = 0;
    let mut declined: Vec<String> = Vec::new();

    macro_rules! flush {
        () => {
            if let Some(builder) = current.take() {
                match finish(builder) {
                    Some(finding) => findings.push(finding),
                    None => malformed += 1,
                }
            }
        };
    }

    for line in text.lines() {
        if verdict_value(line).is_some() {
            flush!();
            in_findings = false;
            in_declined = false;
            continue;
        }
        if let Some(section) = section_of(line) {
            flush!();
            match section {
                Section::Findings => {
                    in_findings = true;
                    in_declined = false;
                }
                Section::Declined => {
                    in_findings = false;
                    in_declined = true;
                }
                Section::Other => {
                    in_findings = false;
                    in_declined = false;
                }
            }
            continue;
        }
        let cleaned = strip_markdown(line);
        if cleaned.is_empty() {
            continue;
        }
        if in_declined {
            declined.push(cleaned);
            continue;
        }
        if !in_findings {
            continue;
        }
        if let Some((id, remainder)) = finding_header(&cleaned) {
            flush!();
            let mut builder = FindingBuilder {
                id,
                ..FindingBuilder::default()
            };
            if !remainder.is_empty() {
                apply_segment(&mut builder, &remainder);
            }
            current = Some(builder);
            continue;
        }
        if let Some(builder) = current.as_mut() {
            apply_segment(builder, &cleaned);
        }
    }
    flush!();

    ParsedReview {
        verdict: verdict_of(text),
        findings,
        malformed,
        declined,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::validate::{ValidateCtx, validate_review};

    const GOLDEN: &str = "\
## Blind cases
B1 spec=\"must render with the default theme\" case=widget configured expected=theme=default
## Blind case results
B1 SURVIVES src/widget.rs:42
## Checklist rows
R1 PASS cmd=\"cargo test widget_default\" exit=0
## Probe audit
- widget_default: OK
## Findings
F1 severity=Critical
spec=\"it must render with the default theme\"
location=src/widget.rs:42
claim=Configured widget renders the wrong theme instead of the default.
counterexample=configured widget -> wrong theme=dark, expected theme=default
fix=Use the default theme when no theme is configured.
confidence=8
false-positive=The wrong reading is that dark is the configured default; the spec names the default theme.
F2 severity=Important
spec=\"raise WidgetError on an invalid name\"
location=src/widget.rs:77
claim=An invalid name is accepted silently instead of raising WidgetError.
counterexample=name=\"???\" -> wrong accepted, expected WidgetError
fix=Validate the name and raise WidgetError.
confidence=7
false-positive=The wrong reading is that validation lives in the caller; the spec sentence sits on the widget.
## Declined to judge
- Legacy theme migration - out of scope for this diff.
VERDICT: fix-first
";

    #[test]
    fn parses_golden_review() {
        let parsed = parse_review(GOLDEN);
        assert_eq!(parsed.verdict, Some(ReviewVerdict::FixFirst), "{parsed:?}");
        assert_eq!(parsed.malformed, 0, "{parsed:?}");
        assert_eq!(parsed.findings.len(), 2, "{parsed:?}");

        let first = &parsed.findings[0];
        assert_eq!(first.id, "1");
        assert_eq!(first.severity, "Critical");
        assert_eq!(first.path, "src/widget.rs");
        assert_eq!(first.line, 42);
        assert_eq!(first.confidence, 8);
        assert_eq!(first.spec, "it must render with the default theme");
        assert!(first.claim.contains("wrong theme"), "{first:?}");
        assert!(first.counterexample.contains("theme=dark"), "{first:?}");
        assert!(first.fix.contains("default theme"), "{first:?}");
        assert!(
            first.false_positive.contains("configured default"),
            "{first:?}"
        );

        let second = &parsed.findings[1];
        assert_eq!(second.severity, "Important");
        assert_eq!(second.line, 77);
        assert_eq!(second.confidence, 7);

        assert_eq!(parsed.declined.len(), 1, "{parsed:?}");
        assert!(parsed.declined[0].contains("Legacy theme"), "{parsed:?}");

        // Drift của model yếu: dòng trống thừa, bold quanh header/trường/
        // verdict, hoa thường lạ — vẫn đọc ra cùng một finding.
        let drifted = "\n\n## Findings\n\n**F1** severity=**critical**\n\
            spec=\"it must render with the default theme\"\n\
            location=`src/widget.rs:42`\n\
            claim=Configured widget renders the wrong theme.\n\n\
            counterexample=configured widget -> wrong theme=dark\n\
            fix=Use the default theme.\nconfidence=9/10\n\
            false-positive=Not the configured default.\n\n\
            **VERDICT: FIX-FIRST**\n";
        let parsed = parse_review(drifted);
        assert_eq!(parsed.verdict, Some(ReviewVerdict::FixFirst), "{parsed:?}");
        assert_eq!(parsed.findings.len(), 1, "{parsed:?}");
        assert_eq!(parsed.findings[0].severity, "Critical");
        assert_eq!(parsed.findings[0].path, "src/widget.rs");
        assert_eq!(parsed.findings[0].confidence, 9);
        assert_eq!(parsed.malformed, 0, "{parsed:?}");

        // Một block thiếu confidence là malformed, không thành finding.
        let broken = "\
## Findings
F1 severity=Critical
spec=\"it must render with the default theme\"
location=src/widget.rs:42
claim=Broken anyway.
counterexample=x -> wrong y
fix=Fix it.
VERDICT: ready
";
        let parsed = parse_review(broken);
        assert_eq!(parsed.findings.len(), 0, "{parsed:?}");
        assert_eq!(parsed.malformed, 1, "{parsed:?}");
    }

    #[test]
    fn missing_verdict_is_invalid() {
        // Không dòng VERDICT: parser không đoán, validate map về Invalid.
        let text = "\
## Findings
F1 severity=Critical
spec=\"must render\"
location=src/widget.rs:42
claim=Wrong theme.
counterexample=cfg -> dark
fix=Use default.
confidence=8
false-positive=No other reading.
";
        let parsed = parse_review(text);
        assert_eq!(parsed.verdict, None, "{parsed:?}");
        let dir = tempfile::tempdir().expect("temp dir");
        let validated = validate_review(
            &parsed,
            &ValidateCtx {
                workspace_root: dir.path(),
                requirements: "must render with the default theme",
                changed_files: &["src/widget.rs".to_string()],
            },
        );
        assert_eq!(validated.verdict, ReviewVerdict::Invalid);

        // Verdict lạ, echo skeleton và hai verdict mâu thuẫn đều mơ hồ → None,
        // không bao giờ thành ready.
        assert_eq!(parse_review("VERDICT: maybe").verdict, None);
        assert_eq!(parse_review("VERDICT: ready | fix-first").verdict, None);
        assert_eq!(
            parse_review("VERDICT: ready\nVERDICT: fix-first").verdict,
            None
        );
        assert_eq!(parse_review("no verdict anywhere").verdict, None);
        // Cùng một giá trị lặp lại thì không mâu thuẫn.
        assert_eq!(
            parse_review("VERDICT: ready\nVERDICT: READY").verdict,
            Some(ReviewVerdict::Ready)
        );
    }
}
