//! Kiểu marker review (M4 CT-5): verdict, phát hiện và dòng marker mà
//! `request_review` trả cho phiên cha. Định nghĩa kiểu ở P0.1; packet/prompt
//! ở P5.1 (`packet`, `prompt`); parse rubric và validate host 13 rule ở P5.2
//! (`parse`, `validate` — parse output thô thành finding rồi lọc trước khi
//! dựng marker).

pub mod packet;
pub mod parse;
pub mod prompt;
pub mod validate;

/// Trần byte của toàn bộ marker (dòng REVIEW + các dòng F) — kết quả tool
/// `request_review` không vượt quá (M4 P5.2 acceptance ≤4 KiB).
pub const MAX_MARKER_BYTES: usize = 4096;

use serde::{Deserialize, Serialize};

/// Kết luận của reviewer (M4 CT-5). `None` khi chưa có review nào.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewVerdict {
    #[default]
    None,
    Ready,
    FixFirst,
    Invalid,
}

/// Một phát hiện của reviewer (M4 CT-5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ReviewFinding {
    pub id: String,
    pub severity: String,
    pub path: String,
    pub line: u64,
    pub confidence: u8,
    pub spec: String,
    pub claim: String,
}

/// Marker tổng hợp một lần review (M4 CT-5): dòng
/// `REVIEW rev=<n> verdict=… findings=<k> dropped=<d> pre_existing=<p> timeout=<…>`
/// cộng các dòng finding và `raw` là đường dẫn bản thô đã lưu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ReviewMarker {
    pub rev: u32,
    pub verdict: ReviewVerdict,
    pub findings: Vec<ReviewFinding>,
    pub dropped: u32,
    pub pre_existing: u32,
    pub timeout: bool,
    pub raw: Option<String>,
}

impl ReviewMarker {
    /// Dòng chốt của marker kèm các dòng finding (M4 CT-5). `raw` nằm cùng
    /// dòng chốt để parser tối thiểu ở `context::parse_review_marker` (P1.2)
    /// đọc được không cần đổi định dạng. spec cắt 120 ký tự, claim 160 ký tự
    /// (§3.2.5); toàn marker không vượt [`MAX_MARKER_BYTES`] — finding không
    /// còn ngân sách thì dừng và header đếm đúng số dòng đã render.
    #[must_use]
    pub fn render_line(&self) -> String {
        fn take_chars(text: &str, max_chars: usize) -> String {
            text.chars().take(max_chars).collect()
        }
        fn sanitise(text: &str) -> String {
            text.replace('"', "'")
                .replace(['\n', '\r'], " ")
                .trim()
                .to_string()
        }
        let raw_suffix = match self.raw.as_deref().filter(|raw| !raw.is_empty()) {
            Some(raw) => format!(" raw={raw}"),
            None => String::new(),
        };
        let header = |count: usize| {
            format!(
                "REVIEW rev={} verdict={} findings={count} dropped={} pre_existing={} timeout={}{raw_suffix}",
                self.rev,
                verdict_label(self.verdict),
                self.dropped,
                self.pre_existing,
                self.timeout,
            )
        };
        let mut used = header(self.findings.len()).len();
        let mut lines: Vec<String> = Vec::new();
        for finding in &self.findings {
            if finding.id.is_empty() || finding.path.is_empty() {
                continue;
            }
            let line = format!(
                "\nF{} severity={} path={} line={} confidence={} spec=\"{}\" claim=\"{}\"",
                finding.id,
                finding.severity,
                finding.path,
                finding.line,
                finding.confidence,
                sanitise(&take_chars(finding.spec.trim(), 120)),
                sanitise(&take_chars(finding.claim.trim(), 160)),
            );
            if used + line.len() > MAX_MARKER_BYTES {
                break;
            }
            used += line.len();
            lines.push(line);
        }
        let mut out = header(lines.len());
        for line in lines {
            out.push_str(&line);
        }
        out
    }
}

/// Nhãn của verdict trên dòng marker (M4 CT-5).
#[must_use]
pub fn verdict_label(verdict: ReviewVerdict) -> &'static str {
    match verdict {
        ReviewVerdict::None => "none",
        ReviewVerdict::Ready => "ready",
        ReviewVerdict::FixFirst => "fix-first",
        ReviewVerdict::Invalid => "invalid",
    }
}

/// Verdict trong output thô của reviewer, dùng chung với parser đầy đủ ở
/// [`parse::verdict_of`] (P5.2): chịu drift hoa thường/bold/dòng trống,
/// nhưng thiếu dòng verdict, giá trị mơ hồ/lạ, hoặc hai verdict mâu thuẫn
/// đều là `None` — caller map về `invalid`, không bao giờ đoán `ready`.
#[must_use]
pub fn parse_verdict_line(text: &str) -> Option<ReviewVerdict> {
    parse::verdict_of(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_line_and_minimal_verdict_parse() {
        let marker = ReviewMarker {
            rev: 3,
            verdict: ReviewVerdict::FixFirst,
            findings: vec![ReviewFinding {
                id: "1".to_string(),
                severity: "Critical".to_string(),
                path: "src/x.rs".to_string(),
                line: 42,
                confidence: 8,
                spec: "must render".to_string(),
                claim: "renders the wrong theme".to_string(),
            }],
            dropped: 1,
            pre_existing: 0,
            timeout: false,
            raw: Some(".windagent/review/rev-3.md".to_string()),
        };
        let line = marker.render_line();
        assert!(
            line.starts_with(
                "REVIEW rev=3 verdict=fix-first findings=1 dropped=1 pre_existing=0 timeout=false raw=.windagent/review/rev-3.md"
            ),
            "{line}"
        );
        assert!(
            line.contains(
                "F1 severity=Critical path=src/x.rs line=42 confidence=8 spec=\"must render\" claim=\"renders the wrong theme\""
            ),
            "{line}"
        );
        // Parser tối thiểu của pinned state (P1.2) phải đọc lại được marker.
        let parsed = crate::context::parse_review_marker(&line).expect("pinned parser");
        assert_eq!(parsed.rev, 3);
        assert_eq!(parsed.verdict, ReviewVerdict::FixFirst);
        assert_eq!(parsed.raw.as_deref(), Some(".windagent/review/rev-3.md"));
        assert_eq!(parsed.findings.len(), 1);

        assert_eq!(
            parse_verdict_line("noise\nVERDICT: ready\n"),
            Some(ReviewVerdict::Ready)
        );
        assert_eq!(
            parse_verdict_line("VERDICT: fix-first"),
            Some(ReviewVerdict::FixFirst)
        );
        // Dòng VERDICT cuối cùng thắng; giá trị lạ không thành ready.
        assert_eq!(parse_verdict_line("VERDICT: ready\nVERDICT: maybe"), None);
        assert_eq!(parse_verdict_line("no verdict here"), None);
        assert_eq!(parse_verdict_line("VERDICT: readiness"), None);
    }
}
