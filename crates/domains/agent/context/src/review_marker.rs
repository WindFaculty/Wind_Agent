//! Review marker data types and minimal text parser.

use serde::{Deserialize, Serialize};

/// Trần byte của toàn bộ marker (dòng REVIEW + các dòng F) — kết quả tool
/// `request_review` không vượt quá (M4 P5.2 acceptance ≤4 KiB).
pub const MAX_MARKER_BYTES: usize = 4096;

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

/// Parse một marker review từ text (nằm trong `<untrusted>` wrapper hay thô
/// đều được): dòng `REVIEW rev=<n> verdict=<…> findings=<k> dropped=<d>
/// pre_existing=<p> timeout=<…> [raw=<path>]` và các dòng finding `F<id>
/// severity=… path=… line=… confidence=… spec="…" claim="…"`. Dòng finding
/// hỏng trường bắt buộc bị bỏ qua thay vì làm hỏng cả marker.
#[must_use]
pub fn parse_review_marker(text: &str) -> Option<ReviewMarker> {
    let marker_line = text
        .lines()
        .find(|line| line.trim().starts_with("REVIEW rev="))?;
    let field = |key: &str| -> Option<String> {
        marker_line.split_whitespace().find_map(|token| {
            token
                .strip_prefix(key)
                .map(|value| value.trim().to_string())
        })
    };
    let rev: u32 = field("rev=")?.parse().ok()?;
    let verdict = match field("verdict=")?.as_str() {
        "ready" => ReviewVerdict::Ready,
        "fix-first" => ReviewVerdict::FixFirst,
        "invalid" => ReviewVerdict::Invalid,
        _ => return None,
    };
    let number = |key: &str| field(key).and_then(|value| value.parse().ok()).unwrap_or(0);
    let mut findings = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix('F') else {
            continue;
        };
        let Some((id, tail)) = rest.split_once(' ') else {
            continue;
        };
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
            continue;
        }
        let token = |key: &str| -> Option<String> {
            tail.split_whitespace()
                .find_map(|token| token.strip_prefix(key).map(str::to_string))
        };
        let (Some(severity), Some(path), Some(line_no), Some(confidence)) = (
            token("severity="),
            token("path="),
            token("line=").and_then(|value| value.parse::<u64>().ok()),
            token("confidence=").and_then(|value| value.parse::<u8>().ok()),
        ) else {
            continue;
        };
        let quoted = |key: &str| -> String {
            let Some(start) = tail.find(&format!("{key}=\"")) else {
                return String::new();
            };
            let after = &tail[start + key.len() + 2..];
            match after.find('"') {
                Some(end) => after[..end].to_string(),
                None => after.trim().to_string(),
            }
        };
        findings.push(ReviewFinding {
            id: format!("F{id}"),
            severity,
            path,
            line: line_no,
            confidence,
            spec: quoted("spec"),
            claim: quoted("claim"),
        });
    }
    Some(ReviewMarker {
        rev,
        verdict,
        findings,
        dropped: number("dropped="),
        pre_existing: number("pre_existing="),
        timeout: field("timeout=").is_some_and(|value| value == "true"),
        raw: field("raw="),
    })
}
