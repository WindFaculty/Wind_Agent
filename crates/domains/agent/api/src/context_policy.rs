//! Resolved context policy values shared across context, session and tool API.

use crate::ContextProfile;

/// Trần byte mặc định cho phần đính kèm tệp của người dùng sau khi render
/// (`ContextPolicy.max_attachment_bytes`; 0 = tắt trần).
pub const DEFAULT_MAX_ATTACHMENT_BYTES: u64 = 16 * 1024;
/// Trần byte mặc định cho một ghi chú hệ thống (`Item::Note`) khi render
/// (`ContextPolicy.max_note_bytes`; 0 = tắt trần).
pub const DEFAULT_MAX_NOTE_BYTES: u64 = 8 * 1024;
/// Trần byte mặc định cho `company_context` trong system prompt
/// (`ContextPolicy.max_company_context_bytes`; 0 = tắt trần).
pub const DEFAULT_MAX_COMPANY_CONTEXT_BYTES: u64 = 8 * 1024;
/// Số bước không tiến triển mặc định trước khi nhắc lập lại kế hoạch (CT5).
pub const DEFAULT_NO_PROGRESS_STEPS: u64 = 8;

/// Chính sách ngữ cảnh đã resolve cho một phiên (M4 CT-2, type-only ở P0.1;
/// resolution thuộc P1.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextPolicy {
    pub profile: ContextProfile,
    pub prepare: Option<u64>,
    pub compact: Option<u64>,
    pub hard: Option<u64>,
    pub keep_recent_results: u64,
    pub mask_tranche_bytes: u64,
    pub repo_map_tokens: u64,
    pub tail_verbatim_tokens: u64,
    pub system_budget_bytes: Option<u64>,
    /// CT1: trần byte cho một file đính kèm của người dùng sau khi render;
    /// 0 = tắt trần. Mặc định 16 KiB.
    pub max_attachment_bytes: u64,
    /// CT1: trần byte cho text một `Item::Note` khi render; 0 = tắt trần.
    /// Mặc định 8 KiB.
    pub max_note_bytes: u64,
    /// CT1: trần byte cho `company_context` trong system prompt; 0 = tắt.
    /// Mặc định 8 KiB.
    pub max_company_context_bytes: u64,
    /// CT1: bỏ các dòng lỗi trùng khối `failures:` khỏi thân output
    /// `run_command`. Mặc định bật.
    pub dedupe_run_errors: bool,
    /// CT1: bỏ `### Task` khỏi pinned suffix autonomous khi task gốc vẫn
    /// đang hiển thị trong history. Mặc định bật.
    pub dedupe_pinned: bool,
    /// CT3a: catalog skill chỉ ghi tên + câu đầu của description; nạp đầy
    /// đủ qua `activate_skill`. Mặc định tắt.
    pub lazy_skills_catalog: bool,
    /// CT3a: bỏ repo map khỏi system prompt khi history đã có tool call
    /// `repo_map`. Mặc định tắt.
    pub repo_map_on_demand: bool,
    /// CT3a: chỉ tiêm các khối memory liên quan tới task của phiên. Mặc định tắt.
    pub memory_relevance: bool,
    /// CT3b: rút mô tả tool spec dài trước khi gửi model. Mặc định tắt.
    pub compact_tool_descriptions: bool,
    /// CT3b: ẩn nhóm tool giai đoạn cuối khỏi specs autonomous trước lần
    /// sửa đầu tiên. Mặc định tắt.
    pub narrow_tools_by_phase: bool,
    /// CT2: thu gọn arguments của lời gọi ghi đã áp dụng. Mặc định tắt.
    pub collapse_write_arguments: bool,
    /// CT2: che reasoning lượt cũ từ L1 thay vì L2. Mặc định tắt.
    pub reasoning_from_l1: bool,
    /// CT2: áp chiếu/masking cho profile interactive khi `keep_recent_results`
    /// > 0. Mặc định tắt.
    pub interactive_masking: bool,
    /// CT2: thay kết quả `read_file` lặp lại y hệt bằng marker. Mặc định tắt.
    pub dedupe_unchanged_reads: bool,
    /// CT4: request tóm tắt Autonomous chỉ gửi tóm tắt cũ + lịch sử cần tóm
    /// tắt (`plan.source_items`) kèm chỉ thị, thay vì gửi lại toàn bộ tiền tố
    /// chính (system đầy đủ + history đã chiếu). Mặc định tắt.
    pub summary_tail_only: bool,
    /// CT5: bật phát hiện bước không tiến triển trong lượt. Mặc định tắt.
    pub no_progress_detector: bool,
    /// CT5: số bước liên tiếp không tiến triển trước khi nhắc (0/1 kẹp về 2).
    /// Chỉ có tác dụng khi `no_progress_detector` bật.
    pub no_progress_steps: u64,
    /// Token đầu ra được giữ chỗ (đã kẹp qua [`output_reserve`]); `None` giữ
    /// công thức ngưỡng cũ.
    pub output_reserve: Option<u64>,
    /// Ước lượng 2,89 byte/token (số đo CT0.3) thay vì 3,5.
    pub dense_estimate: bool,
}

impl Default for ContextPolicy {
    fn default() -> Self {
        Self {
            profile: ContextProfile::Auto,
            prepare: None,
            compact: None,
            hard: None,
            keep_recent_results: 0,
            mask_tranche_bytes: 0,
            repo_map_tokens: 0,
            tail_verbatim_tokens: 0,
            system_budget_bytes: None,
            max_attachment_bytes: DEFAULT_MAX_ATTACHMENT_BYTES,
            max_note_bytes: DEFAULT_MAX_NOTE_BYTES,
            max_company_context_bytes: DEFAULT_MAX_COMPANY_CONTEXT_BYTES,
            dedupe_run_errors: true,
            dedupe_pinned: true,
            lazy_skills_catalog: false,
            repo_map_on_demand: false,
            memory_relevance: false,
            compact_tool_descriptions: false,
            narrow_tools_by_phase: false,
            collapse_write_arguments: false,
            reasoning_from_l1: false,
            interactive_masking: false,
            dedupe_unchanged_reads: false,
            summary_tail_only: false,
            no_progress_detector: false,
            no_progress_steps: DEFAULT_NO_PROGRESS_STEPS,
            output_reserve: None,
            dense_estimate: false,
        }
    }
}
