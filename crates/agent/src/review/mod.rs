//! Kiểu marker review (M4 CT-5): verdict, phát hiện và dòng marker mà
//! `request_review` trả cho phiên cha. Định nghĩa kiểu ở P0.1; packet/prompt
//! ở P5.1 (`packet`, `prompt`); parse rubric và validate host 13 rule ở P5.2
//! (`parse`, `validate` — parse output thô thành finding rồi lọc trước khi
//! dựng marker).

pub mod packet;
pub mod parse;
pub mod prompt;
pub mod validate;

use crate::review_marker::ReviewVerdict;
#[cfg(test)]
use crate::review_marker::{ReviewFinding, ReviewMarker};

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
        let parsed = crate::review_marker::parse_review_marker(&line).expect("pinned parser");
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
