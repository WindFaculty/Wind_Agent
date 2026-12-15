//! Kiểu dữ liệu workflow cho phiên autonomous (M4 CT-3/CT-9): hàng checklist
//! chuẩn hoá từ `todo_write` và khóa chốt lượt của finish gate. Chỉ định
//! nghĩa kiểu ở P0.1; parse/validate/join thuộc P4.1–P4.3.
//!
//! `TodoEntry`/`TodoStatus` ở đây là schema chuẩn mới, khác schema tối thiểu
//! trong `tools::todo` (giữ nguyên cho interactive tới P4.2).

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::verification::VerificationSource;

/// Trạng thái một hàng checklist (M4 CT-3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    #[default]
    Pending,
    InProgress,
    Completed,
    Blocked,
    Cancelled,
}

/// Loại yêu cầu của một hàng (M4 CT-3), cho required-kind checks ở P4.2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RowKind {
    Spec,
    Falsy,
    Whitespace,
    Namespace,
    Error,
    Api,
    Entry,
    Unsupported,
    Interaction,
    Regression,
}

/// Một hàng `todo_write` như model gửi (M4 CT-3). `evidence` không bao giờ
/// do model viết: bằng chứng được suy từ ledger kiểm chứng (xem
/// [`RowEvidence`]). `verify` là alias cũ của `probe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TodoEntry {
    pub text: String,
    pub status: TodoStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
    #[serde(default, alias = "verify", skip_serializing_if = "Option::is_none")]
    pub probe: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<RowKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exemption: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Hàng checklist sau chuẩn hoá (M4 CT-3): cùng trường với [`TodoEntry`]
/// nhưng `id` luôn có giá trị.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ChecklistRow {
    pub id: String,
    pub text: String,
    pub status: TodoStatus,
    pub spec_ref: Option<String>,
    pub expected: Option<String>,
    pub probe: Option<String>,
    pub kind: Option<RowKind>,
    pub exemption: Option<String>,
    pub reason: Option<String>,
}

/// Bằng chứng một hàng đã được kiểm chứng, suy từ ledger (M4 CT-3/CT-4).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct RowEvidence {
    /// Seq của lần chạy đỏ đầu tiên khớp probe của hàng.
    pub red_seq: Option<u64>,
    /// Seq của lần chạy xanh (và không masked) sau lần đỏ đó.
    pub green_seq: Option<u64>,
    /// Seq của lần chạy khớp probe gần nhất.
    pub last_seq: Option<u64>,
    pub last_exit: Option<i64>,
    pub last_masked: bool,
    pub runs: u32,
    pub failed_tests: Vec<String>,
    pub sources: Vec<VerificationSource>,
}

/// Khóa của một lần bounce finish gate (M4 CT-9): tập stale đã sắp, seq của
/// review gần nhất, các hàng còn mở và mã blocker đã sắp.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct FinishKey {
    pub stale: Vec<String>,
    pub review_seq: Option<u64>,
    pub open: Vec<String>,
    pub blockers: Vec<String>,
}

/// Số lần đã bounce theo khóa và tổng số review bounce (M4 CT-9).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct FinishGateState {
    pub bounces: BTreeMap<String, u8>,
    pub review_bounces: u8,
}
