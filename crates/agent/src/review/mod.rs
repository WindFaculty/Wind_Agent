//! Kiểu marker review (M4 CT-5): verdict, phát hiện và dòng marker mà
//! `request_review` trả cho phiên cha. Định nghĩa kiểu ở P0.1; packet/prompt
//! ở P5.1 (`packet`, `prompt`); parse rubric đầy đủ và marker findings thuộc
//! P5.2 — P5.1 chỉ parse tối thiểu dòng `VERDICT:` (xem [`parse_verdict_line`]).

pub mod packet;
pub mod prompt;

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
    /// đọc được không cần đổi định dạng.
    #[must_use]
    pub fn render_line(&self) -> String {
        let mut out = format!(
            "REVIEW rev={} verdict={} findings={} dropped={} pre_existing={} timeout={}",
            self.rev,
            verdict_label(self.verdict),
            self.findings.len(),
            self.dropped,
            self.pre_existing,
            self.timeout,
        );
        if let Some(raw) = self.raw.as_deref().filter(|raw| !raw.is_empty()) {
            out.push_str(&format!(" raw={raw}"));
        }
        for finding in &self.findings {
            out.push_str(&format!(
                "\nF{} severity={} path={} line={} confidence={} spec=\"{}\" claim=\"{}\"",
                finding.id,
                finding.severity,
                finding.path,
                finding.line,
                finding.confidence,
                finding.spec,
                finding.claim,
            ));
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

/// Parse tối thiểu ở P5.1: verdict từ dòng `VERDICT:` cuối cùng trong output
/// thô của reviewer (`VERDICT: ready` / `VERDICT: fix-first`, không phân biệt
/// hoa thường ở từ đầu). Không có dòng này hoặc giá trị lạ thì `None` — caller
/// map về `invalid`, không bao giờ đoán `ready`. Parser finding đầy đủ thuộc
/// P5.2.
#[must_use]
pub fn parse_verdict_line(text: &str) -> Option<ReviewVerdict> {
    let line = text
        .lines()
        .rev()
        .find(|line| line.trim_start().starts_with("VERDICT:"))?;
    let value = line.trim_start()["VERDICT:".len()..]
        .trim()
        .to_ascii_lowercase();
    if let Some(rest) = value.strip_prefix("ready") {
        // `ready` phải là một từ trọn vẹn, không phải tiền tố của từ khác.
        if rest.is_empty() || !rest.starts_with(|c: char| c.is_ascii_alphanumeric()) {
            return Some(ReviewVerdict::Ready);
        }
        None
    } else if value.starts_with("fix-first") || value.starts_with("fix first") {
        Some(ReviewVerdict::FixFirst)
    } else {
        None
    }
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
