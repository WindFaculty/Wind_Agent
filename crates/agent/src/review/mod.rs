//! Kiểu marker review (M4 CT-5): verdict, phát hiện và dòng marker mà
//! `request_review` trả cho phiên cha. Chỉ định nghĩa kiểu ở P0.1; build
//! packet/parse marker thuộc P5.1–P5.3.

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
