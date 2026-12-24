//! Validate host-side cho finding của reviewer (M4 P5.2, A5 §3.2.4 — đủ 13
//! rule): chuẩn hoá đường dẫn, tồn tại trong workspace, thuộc changed set
//! hay `pre_existing`, dòng trong khoảng, spec trích đúng nguyên văn,
//! trường bắt buộc không rỗng, confidence, dedupe, sort, cap 6,
//! ready-override, malformed (đã đếm ở parse) và cắt Declined ở 20 dòng.
//! Hàm thuần trên dữ liệu đã đọc: chỉ chạm filesystem qua `workspace_root`
//! để kiểm tồn tại + đếm dòng. Kết quả là danh sách finding chặn (blocking)
//! đã sắp xếp để dựng marker CT-5; finding `pre_existing` chỉ đếm số lượng,
//! không vào danh sách chặn và không bao giờ chặn `ready`.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::review::parse::{ParsedReview, RawFinding};
use crate::review_marker::{ReviewFinding, ReviewVerdict};

/// Số finding chặn tối đa trong marker (rule 10).
pub const MAX_FINDINGS: usize = 6;
/// Confidence tối thiểu để giữ finding (rule 7; skeleton: dưới 5 đừng báo).
pub const MIN_CONFIDENCE: u8 = 5;
/// Số dòng Declined giữ lại (rule 13).
pub const MAX_DECLINED_LINES: usize = 20;
/// spec/claim cắt theo ký tự khi vào marker (§3.2.5) để marker gọn ≤4 KiB.
pub const MARKER_SPEC_CHARS: usize = 120;
pub const MARKER_CLAIM_CHARS: usize = 160;

/// Ngữ cảnh validate: gốc workspace để kiểm tệp, requirements verbatim của
/// phiên cha để đối chiếu spec quote, và tập changed files (đã chuẩn hoá
/// hay chưa đều được — validate chuẩn hoá lại).
pub struct ValidateCtx<'a> {
    pub workspace_root: &'a Path,
    pub requirements: &'a str,
    pub changed_files: &'a [String],
}

/// Kết quả validate: verdict cuối (đã ready-override), finding chặn đã
/// sort/cap/renumber, tổng số bị loại (`dropped` gồm malformed ở parse),
/// số `pre_existing`, số dòng Declined bị cắt quá 20.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedReview {
    pub verdict: ReviewVerdict,
    pub findings: Vec<ReviewFinding>,
    pub dropped: u32,
    pub pre_existing: u32,
    pub declined_dropped: u32,
}

/// Chuẩn hoá một đường dẫn tương đối (rule 1): trim, `\` → `/`, bỏ `./` và
/// segment `.` thừa. Trả `None` khi rỗng, tuyệt đối (gồm drive `C:/` và UNC),
/// chứa segment `..`, chứa khoảng trắng/điều khiển (marker không biểu diễn
/// nổi đường có khoảng trắng), hoặc có ngoặc-angle bao ngoài.
#[must_use]
pub fn normalize_path(raw: &str) -> Option<String> {
    let trimmed = raw
        .trim()
        .trim_matches(|c| c == '`' || c == '*' || c == '<' || c == '>' || c == '"')
        .trim()
        .replace('\\', "/");
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return None;
    }
    let mut segments: Vec<&str> = Vec::new();
    for segment in trimmed.split('/') {
        match segment {
            "" | "." => {}
            ".." => return None,
            other => segments.push(other),
        }
    }
    if segments.is_empty() {
        return None;
    }
    Some(segments.join("/"))
}

/// Whitespace-normalised, lowercased form dùng để đối chiếu spec quote.
fn normalised_text(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// spec có được giữ không (rule 5): `spec-silent` (mọi cách viết hoa/thường,
/// có/không gạch nối) hoặc là substring đã chuẩn hoá của requirements.
fn spec_is_cited(spec: &str, requirements_norm: &str) -> bool {
    let spec = spec.trim().trim_matches('"').trim();
    let norm = normalised_text(spec);
    if norm.is_empty() {
        return false;
    }
    if norm == "spec-silent" || norm == "spec silent" {
        return true;
    }
    requirements_norm.contains(&norm)
}

/// Số dòng của tệp dưới workspace (gồm kiểm tồn tại, rule 2/4). Đọc cả tệp
/// vì finding thường trỏ vào source file vừa phải; `None` khi không tồn tại
/// hoặc không phải tệp.
// shortcut: đọc toàn bộ tệp để đếm dòng; nâng cấp đếm theo chunk khi repo
// xuất hiện finding trỏ vào tệp rất lớn.
fn line_count(root: &Path, rel: &str) -> Option<usize> {
    let path = root.join(rel);
    let metadata = std::fs::metadata(&path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let bytes = std::fs::read(&path).ok()?;
    if bytes.is_empty() {
        return Some(0);
    }
    let newlines = bytes.iter().filter(|byte| **byte == b'\n').count();
    Some(if bytes[bytes.len() - 1] == b'\n' {
        newlines
    } else {
        newlines + 1
    })
}

fn severity_rank(severity: &str) -> u8 {
    match severity {
        "Critical" => 0,
        "Important" => 1,
        "Minor" => 2,
        _ => 3,
    }
}

/// Cắt chuỗi theo số ký tự (biên UTF-8 theo char, không cắt nửa ký tự).
fn take_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

/// Validate một review đã parse theo đủ 13 rule của §3.2.4.
#[must_use]
pub fn validate_review(parsed: &ParsedReview, ctx: &ValidateCtx<'_>) -> ValidatedReview {
    let requirements_norm = normalised_text(ctx.requirements);
    let changed: HashSet<String> = ctx
        .changed_files
        .iter()
        .filter_map(|path| normalize_path(path))
        .collect();
    let mut line_counts: HashMap<String, Option<usize>> = HashMap::new();
    let mut dropped: u32 = parsed.malformed;
    let mut pre_existing: u32 = 0;
    let mut seen: HashSet<(String, u64, String)> = HashSet::new();
    let mut kept: Vec<RawFinding> = Vec::new();

    for finding in &parsed.findings {
        // Rule 1: chuẩn hoá đường dẫn, loại tuyệt đối/..
        let Some(path) = normalize_path(&finding.path) else {
            dropped += 1;
            continue;
        };
        // Rule 7: confidence dưới ngưỡng.
        if finding.confidence < MIN_CONFIDENCE {
            dropped += 1;
            continue;
        }
        // Rule 6: claim/counterexample/fix không được rỗng.
        if finding.claim.trim().is_empty()
            || finding.counterexample.trim().is_empty()
            || finding.fix.trim().is_empty()
        {
            dropped += 1;
            continue;
        }
        // Rule 5: spec phải trích được từ requirements (hoặc spec-silent).
        if !spec_is_cited(&finding.spec, &requirements_norm) {
            dropped += 1;
            continue;
        }
        // Rule 2 + 4: tệp phải tồn tại và dòng phải trong khoảng.
        let count = line_counts
            .entry(path.clone())
            .or_insert_with(|| line_count(ctx.workspace_root, &path));
        let Some(total) = *count else {
            dropped += 1;
            continue;
        };
        if finding.line == 0 || finding.line > total as u64 {
            dropped += 1;
            continue;
        }
        // Rule 3: ngoài changed set → pre_existing, không chặn.
        if !changed.contains(&path) {
            pre_existing += 1;
            continue;
        }
        // Rule 8: dedupe theo (path, line/5, 40 ký tự claim đầu đã chuẩn hoá).
        let claim_key: String = normalised_text(&finding.claim).chars().take(40).collect();
        let key = (path.clone(), finding.line / 5, claim_key);
        if !seen.insert(key) {
            dropped += 1;
            continue;
        }
        let mut finding = finding.clone();
        finding.path = path;
        kept.push(finding);
    }

    // Rule 9: Critical > Important > Minor, confidence giảm, rồi path/dòng.
    kept.sort_by(|a, b| {
        severity_rank(&a.severity)
            .cmp(&severity_rank(&b.severity))
            .then_with(|| b.confidence.cmp(&a.confidence))
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.line.cmp(&b.line))
            .then_with(|| a.claim.cmp(&b.claim))
    });

    // Rule 10: cap 6 finding chặn, phần thừa tính vào dropped.
    if kept.len() > MAX_FINDINGS {
        dropped += u32::try_from(kept.len() - MAX_FINDINGS).unwrap_or(u32::MAX);
        kept.truncate(MAX_FINDINGS);
    }

    // Rule 11: ready mà còn Critical/Important chặn thì override fix-first.
    let mut verdict = parsed.verdict.unwrap_or(ReviewVerdict::Invalid);
    if verdict == ReviewVerdict::Ready
        && kept
            .iter()
            .any(|f| matches!(f.severity.as_str(), "Critical" | "Important"))
    {
        verdict = ReviewVerdict::FixFirst;
    }

    // Đánh số lại F1..Fk theo thứ tự marker để ruling của cha khớp dòng đã
    // thấy; spec/claim cắt theo §3.2.5 cho marker gọn.
    let findings = kept
        .into_iter()
        .enumerate()
        .map(|(idx, finding)| ReviewFinding {
            id: (idx + 1).to_string(),
            severity: finding.severity,
            path: finding.path,
            line: finding.line,
            confidence: finding.confidence,
            spec: take_chars(finding.spec.trim(), MARKER_SPEC_CHARS),
            claim: take_chars(finding.claim.trim(), MARKER_CLAIM_CHARS),
        })
        .collect();

    // Rule 13: Declined giữ 20 dòng đầu, phần còn lại chỉ đếm.
    let declined_dropped =
        u32::try_from(parsed.declined.len().saturating_sub(MAX_DECLINED_LINES)).unwrap_or(u32::MAX);

    ValidatedReview {
        verdict,
        findings,
        dropped,
        pre_existing,
        declined_dropped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::parse::{ParsedReview, RawFinding, parse_review};

    const REQUIREMENTS: &str = "WHEN the widget is configured THEN it must render with the default theme \
         and raise WidgetError on an invalid name.";

    fn write_file(root: &Path, rel: &str, lines: usize) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        let body = (1..=lines)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&path, format!("{body}\n")).expect("write fixture");
    }

    fn raw(
        id: &str,
        severity: &str,
        path: &str,
        line: u64,
        confidence: u8,
        spec: &str,
        claim: &str,
    ) -> RawFinding {
        RawFinding {
            id: id.to_string(),
            severity: severity.to_string(),
            path: path.to_string(),
            line,
            confidence,
            spec: spec.to_string(),
            claim: claim.to_string(),
            counterexample: "input -> wrong output".to_string(),
            fix: "Apply the smallest fix.".to_string(),
            false_positive: "No other reading holds.".to_string(),
        }
    }

    fn parsed(findings: Vec<RawFinding>, verdict: Option<ReviewVerdict>) -> ParsedReview {
        ParsedReview {
            verdict,
            findings,
            malformed: 0,
            declined: Vec::new(),
        }
    }

    #[test]
    fn drops_uncited_spec_and_out_of_diff_paths() {
        let dir = tempfile::tempdir().expect("temp dir");
        write_file(dir.path(), "src/a.rs", 10);
        write_file(dir.path(), "src/out.rs", 10);
        let changed = vec!["src/a.rs".to_string()];
        let input = parsed(
            vec![
                // Spec không có trong requirements → dropped (uncited).
                raw(
                    "1",
                    "Critical",
                    "src/a.rs",
                    3,
                    8,
                    "the moon must be made of cheese",
                    "Widget renders the wrong theme.",
                ),
                // Ngoài changed set nhưng hợp lệ → pre_existing, không chặn.
                raw(
                    "2",
                    "Critical",
                    "src/out.rs",
                    3,
                    9,
                    "must render with the default theme",
                    "Untouched file renders the wrong theme.",
                ),
                // Hợp lệ trong diff → giữ.
                raw(
                    "3",
                    "Important",
                    "src/a.rs",
                    5,
                    7,
                    "raise WidgetError on an invalid name",
                    "Invalid name is accepted silently.",
                ),
                // Đường dẫn tuyệt đối và tệp không tồn tại → dropped.
                raw(
                    "4",
                    "Critical",
                    "../escape.rs",
                    1,
                    9,
                    "must render with the default theme",
                    "Escapes the workspace.",
                ),
                raw(
                    "5",
                    "Critical",
                    "src/missing.rs",
                    1,
                    9,
                    "must render with the default theme",
                    "File does not exist.",
                ),
                // Dòng ngoài khoảng → dropped.
                raw(
                    "6",
                    "Minor",
                    "src/a.rs",
                    99,
                    9,
                    "must render with the default theme",
                    "Line is out of range.",
                ),
            ],
            Some(ReviewVerdict::FixFirst),
        );
        let out = validate_review(
            &input,
            &ValidateCtx {
                workspace_root: dir.path(),
                requirements: REQUIREMENTS,
                changed_files: &changed,
            },
        );
        assert_eq!(out.findings.len(), 1, "{out:?}");
        assert_eq!(out.findings[0].path, "src/a.rs");
        assert_eq!(out.findings[0].severity, "Important");
        assert_eq!(out.pre_existing, 1, "{out:?}");
        assert_eq!(out.dropped, 4, "{out:?}");
        assert_eq!(out.verdict, ReviewVerdict::FixFirst);
    }

    #[test]
    fn dedupes_caps_and_overrides_ready_with_critical() {
        let dir = tempfile::tempdir().expect("temp dir");
        write_file(dir.path(), "src/a.rs", 50);
        let changed = vec!["src/a.rs".to_string()];
        let cited = "must render with the default theme";
        let mut findings = vec![
            raw(
                "1",
                "Critical",
                "src/a.rs",
                10,
                8,
                cited,
                "Wrong theme rendered.",
            ),
            raw(
                "2",
                "Important",
                "src/a.rs",
                20,
                7,
                cited,
                "Invalid name is accepted silently instead of raising.",
            ),
            // Trùng F2 theo (path, line/5, 40 ký tự claim đầu) → dedupe.
            raw(
                "3",
                "Important",
                "src/a.rs",
                22,
                9,
                cited,
                "Invalid name is accepted silently instead of raising. (again)",
            ),
            raw(
                "4",
                "Minor",
                "src/a.rs",
                30,
                6,
                cited,
                "Cosmetic drift only.",
            ),
            raw(
                "5",
                "Minor",
                "src/a.rs",
                35,
                5,
                cited,
                "Another cosmetic drift.",
            ),
            raw(
                "6",
                "Minor",
                "src/a.rs",
                40,
                6,
                cited,
                "Third cosmetic drift.",
            ),
            raw(
                "7",
                "Minor",
                "src/a.rs",
                45,
                5,
                cited,
                "Fourth cosmetic drift.",
            ),
            raw(
                "8",
                "Minor",
                "src/a.rs",
                50,
                5,
                cited,
                "Fifth cosmetic drift.",
            ),
        ];
        findings.shrink_to_fit();
        // 7 unique sau dedupe → cap 6 dropped 1; dedupe dropped 1.
        let input = parsed(findings, Some(ReviewVerdict::Ready));
        let out = validate_review(
            &input,
            &ValidateCtx {
                workspace_root: dir.path(),
                requirements: REQUIREMENTS,
                changed_files: &changed,
            },
        );
        assert_eq!(out.findings.len(), 6, "{out:?}");
        assert_eq!(out.dropped, 2, "{out:?}");
        assert_eq!(out.pre_existing, 0, "{out:?}");
        // ready + Critical sống sót → host-override thành fix-first.
        assert_eq!(out.verdict, ReviewVerdict::FixFirst, "{out:?}");
        // Sort: Critical trước, rồi Important, rồi Minor theo confidence giảm.
        assert_eq!(out.findings[0].severity, "Critical");
        assert_eq!(out.findings[0].id, "1");
        assert_eq!(out.findings[1].severity, "Important");
        assert!(out.findings[2..].iter().all(|f| f.severity == "Minor"));
        let minor_conf: Vec<u8> = out.findings[2..].iter().map(|f| f.confidence).collect();
        assert_eq!(minor_conf, vec![6, 6, 5, 5], "{minor_conf:?}");
    }

    #[test]
    fn low_confidence_dropped() {
        let dir = tempfile::tempdir().expect("temp dir");
        write_file(dir.path(), "src/a.rs", 10);
        let changed = vec!["src\\a.rs".to_string()];
        let input = parsed(
            vec![
                raw(
                    "1",
                    "Critical",
                    "./src/a.rs",
                    3,
                    4,
                    "must render with the default theme",
                    "Speculative wrong theme.",
                ),
                raw(
                    "2",
                    "Minor",
                    "src/a.rs",
                    4,
                    5,
                    "spec-silent",
                    "Borderline cosmetic concern.",
                ),
                // Claim/counterexample/fix rỗng → dropped (rule 6).
                RawFinding {
                    counterexample: "  ".to_string(),
                    ..raw(
                        "3",
                        "Important",
                        "src/a.rs",
                        5,
                        9,
                        "must render with the default theme",
                        "Missing counterexample.",
                    )
                },
            ],
            Some(ReviewVerdict::Ready),
        );
        let out = validate_review(
            &input,
            &ValidateCtx {
                workspace_root: dir.path(),
                requirements: REQUIREMENTS,
                changed_files: &changed,
            },
        );
        assert_eq!(out.dropped, 2, "{out:?}");
        assert_eq!(out.findings.len(), 1, "{out:?}");
        assert_eq!(out.findings[0].confidence, 5);
        // Chỉ Minor sống sót nên ready không bị override.
        assert_eq!(out.verdict, ReviewVerdict::Ready);
    }

    #[test]
    fn golden_review_validates_and_declined_truncates() {
        // Parse → validate trên skeleton vàng (đường qua cả hai tầng).
        let dir = tempfile::tempdir().expect("temp dir");
        write_file(dir.path(), "src/widget.rs", 100);
        let changed = vec!["src/widget.rs".to_string()];
        let text = "\
## Findings
F1 severity=Critical
spec=\"it must render with the default theme\"
location=src/widget.rs:42
claim=Configured widget renders the wrong theme.
counterexample=configured widget -> wrong theme=dark
fix=Use the default theme.
confidence=8
false-positive=Dark is not the configured default.
VERDICT: fix-first
";
        let parsed = parse_review(text);
        let out = validate_review(
            &parsed,
            &ValidateCtx {
                workspace_root: dir.path(),
                requirements: REQUIREMENTS,
                changed_files: &changed,
            },
        );
        assert_eq!(out.verdict, ReviewVerdict::FixFirst, "{out:?}");
        assert_eq!(out.findings.len(), 1, "{out:?}");
        assert_eq!(out.findings[0].id, "1");
        assert_eq!(out.dropped, 0, "{out:?}");

        // Rule 13: Declined quá 20 dòng bị cắt, đếm phần thừa.
        let mut input = ParsedReview {
            verdict: Some(ReviewVerdict::Ready),
            findings: Vec::new(),
            malformed: 0,
            declined: Vec::new(),
        };
        input.declined = (0..25).map(|n| format!("declined {n}")).collect();
        let out = validate_review(
            &input,
            &ValidateCtx {
                workspace_root: dir.path(),
                requirements: REQUIREMENTS,
                changed_files: &changed,
            },
        );
        assert_eq!(out.declined_dropped, 5, "{out:?}");
    }
}
