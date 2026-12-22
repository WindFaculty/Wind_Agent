//! Prompt building, token accounting and compaction (DES-G3-031).

use windagent_gateway::{Message, ModelRequest, Part, Role, ToolChoice};
use windagent_protocol::v3::{
    CallId, ContentBlock, ContentRef, ContextSettings, ModelRef, SafeU64, SessionMode, TurnId,
};
use windagent_store::{ContextBreakdown, ContextMeasure, ToolMeasure};
use windagent_workspace::paths;
use windagent_workspace::read::{ReadResult, read_text, read_text_range};
use windagent_workspace::registry::Workspace;

use crate::session::item::Item;
use crate::verification::{VerificationEntry, session_edited_paths, session_verification_entries};

/// Assumed window when the catalogue has no entry (matches the gateway).
/// "128K" in DES-G3-031 (TC-M1-008 uses 128,000).
pub const DEFAULT_CONTEXT_WINDOW: u64 = 128_000;
/// Hard upper bound for the compact threshold.
pub const MAX_COMPACT_TOKENS: u64 = 475_000;
/// Hard upper bound for the prepare threshold.
pub const MAX_PREPARE_TOKENS: u64 = 400_000;
const COMPACT_RESERVE: u64 = 6_000;
/// Larger reserve for small windows, whose fixed system/tool overhead is a
/// bigger share of the window and leaves less room before the hard limit.
const COMPACT_RESERVE_SMALL_WINDOW: u64 = 16_000;
const SMALL_WINDOW_MAX: u64 = 131_072;
const COMPACT_GAP: u64 = 50_000;
/// Dự phòng cho sai số ước lượng khi phiên khai báo ngân sách đầu ra.
pub const OUTPUT_SAFETY_TOKENS: u64 = 4_096;
/// Cửa sổ nhỏ hơn mức này thì không trừ đầu ra khỏi ngưỡng (không còn chỗ
/// chia cho cả đầu vào lẫn đầu ra).
pub const MIN_OUTPUT_BUDGET_WINDOW: u64 = 8_192;

/// Số token đầu ra được giữ chỗ trong cửa sổ: kẹp theo trần của model trong
/// catalog, và không quá nửa phần cửa sổ còn lại sau dự phòng để đầu vào
/// luôn còn chỗ. `None` khi cửa sổ quá nhỏ.
#[must_use]
pub fn output_reserve(requested: u64, catalog_max: Option<u64>, window: u64) -> Option<u64> {
    if window < MIN_OUTPUT_BUDGET_WINDOW {
        return None;
    }
    let room = (window - OUTPUT_SAFETY_TOKENS) / 2;
    Some(
        requested
            .min(catalog_max.unwrap_or(u64::MAX))
            .min(room)
            .max(1),
    )
}

fn compact_reserve(window: u64) -> u64 {
    if window <= SMALL_WINDOW_MAX {
        COMPACT_RESERVE_SMALL_WINDOW
    } else {
        COMPACT_RESERVE
    }
}

/// Compaction thresholds for one context window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Thresholds {
    pub compact: u64,
    pub prepare: u64,
    /// Ngưỡng cứng (M4 CT-2); với `for_window` hôm nay bằng `compact`.
    pub hard: u64,
}

/// Ngưỡng tuyệt đối của profile autonomous trên cửa sổ lớn (M4 CT-2).
pub const AUTONOMOUS_PREPARE_TOKENS: u64 = 90_000;
pub const AUTONOMOUS_COMPACT_TOKENS: u64 = 130_000;
pub const AUTONOMOUS_HARD_TOKENS: u64 = 150_000;
pub const AUTONOMOUS_KEEP_RECENT_RESULTS: u64 = 8;
pub const AUTONOMOUS_MASK_TRANCHE_BYTES: u64 = 65_536;
pub const AUTONOMOUS_REPO_MAP_TOKENS: u64 = 2_000;
pub const AUTONOMOUS_TAIL_VERBATIM_TOKENS: u64 = 24_000;
pub const AUTONOMOUS_SYSTEM_BUDGET_BYTES: u64 = 65_536;
/// Cửa sổ dưới ngưỡng này thì ngưỡng autonomous thu theo tỉ lệ (CT-2).
const AUTONOMOUS_SCALED_BELOW_WINDOW: u64 = 200_000;

impl Thresholds {
    /// Ngưỡng khi phiên giữ chỗ `output` token cho đầu ra: cứng = cửa sổ −
    /// đầu ra − dự phòng; nén ở 85% và che ở 60% ngưỡng cứng. Giá trị tường
    /// minh thắng mặc định nhưng vẫn bị kẹp dưới ngưỡng cứng.
    #[must_use]
    pub fn for_output(
        window: u64,
        output: u64,
        prepare: Option<u64>,
        compact: Option<u64>,
        hard: Option<u64>,
    ) -> Self {
        let max_hard = window
            .saturating_sub(output)
            .saturating_sub(OUTPUT_SAFETY_TOKENS);
        let hard = hard.unwrap_or(max_hard).min(max_hard);
        let compact = compact
            .unwrap_or_else(|| MAX_COMPACT_TOKENS.min(hard.saturating_mul(85) / 100))
            .min(hard);
        let prepare = prepare
            .unwrap_or_else(|| MAX_PREPARE_TOKENS.min(hard.saturating_mul(60) / 100))
            .min(compact.saturating_sub(1));
        Self {
            prepare,
            compact,
            hard,
        }
    }

    #[must_use]
    pub fn for_window(window: u64) -> Self {
        let compact = MAX_COMPACT_TOKENS.min(window.saturating_sub(compact_reserve(window)));
        let prepare = MAX_PREPARE_TOKENS.min(compact.saturating_sub(COMPACT_GAP));
        Self {
            compact,
            prepare,
            hard: compact,
        }
    }

    /// Ngưỡng theo chính sách đã resolve (M4 CT-2). `None` (hoặc profile
    /// `Auto` chưa resolve theo mode — caller phải resolve trước) đi đường
    /// interactive `for_window` nguyên vẹn. Autonomous dùng số tuyệt đối
    /// 90k/130k/150k bất kể cửa sổ lớn, thu tỉ lệ khi `window < 200k`, rồi
    /// luôn kẹp: `hard ≤ window − reserve`, `compact ≤ hard`,
    /// `prepare ≤ compact − 10_000`. Ghi đè tường minh (`Some`) thắng mặc
    /// định nhưng vẫn chịu kẹp.
    #[must_use]
    pub fn for_policy(window: u64, policy: Option<&ContextPolicy>) -> Self {
        let Some(policy) = policy else {
            return Self::for_window(window);
        };
        if let Some(output) = policy.output_reserve {
            return Self::for_output(window, output, policy.prepare, policy.compact, policy.hard);
        }
        let max_hard = window.saturating_sub(compact_reserve(window));
        let (mut prepare, mut compact, mut hard) = match policy.profile {
            ContextProfile::Autonomous => {
                if window < AUTONOMOUS_SCALED_BELOW_WINDOW {
                    (
                        max_hard.saturating_mul(60) / 100,
                        max_hard.saturating_mul(85) / 100,
                        max_hard,
                    )
                } else {
                    (
                        AUTONOMOUS_PREPARE_TOKENS,
                        AUTONOMOUS_COMPACT_TOKENS,
                        AUTONOMOUS_HARD_TOKENS,
                    )
                }
            }
            ContextProfile::Interactive | ContextProfile::Auto => {
                let base = Self::for_window(window);
                let compact = policy.compact.unwrap_or(base.compact);
                // Interactive hôm nay đặt hard = compact.
                let hard = policy.hard.unwrap_or(compact);
                let prepare = policy
                    .prepare
                    .unwrap_or_else(|| base.prepare.min(compact.saturating_sub(COMPACT_GAP)));
                (prepare, compact, hard)
            }
        };
        if policy.profile == ContextProfile::Autonomous {
            if let Some(value) = policy.prepare {
                prepare = value;
            }
            if let Some(value) = policy.compact {
                compact = value;
            }
            if let Some(value) = policy.hard {
                hard = value;
            }
        }
        hard = hard.min(max_hard);
        compact = compact.min(hard);
        prepare = prepare.min(compact.saturating_sub(10_000));
        Self {
            prepare,
            compact,
            hard,
        }
    }
}

/// Profile ngữ cảnh của phiên (M4 CT-1); kiểu chuẩn sống ở protocol
/// (`HostSettings.context`), re-export để code agent dùng một đường.
pub use windagent_protocol::v3::ContextProfile;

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
const DEFAULT_NO_PROGRESS_STEPS: u64 = 8;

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

/// Ngân sách lời gọi model của phiên, dùng khi resolve [`ContextPolicy`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CallBudget {
    /// Đã kẹp qua [`output_reserve`].
    pub output_reserve: Option<u64>,
    /// Phiên đặt trần đầu ra hoặc trần cửa sổ: ước lượng dày và bật các cờ
    /// CT2/CT5.
    pub budgeted: bool,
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

/// Env ghi đè chính sách ngữ cảnh (chỉ cho test/ablation, M4 CT-10).
pub const CONTEXT_PROFILE_ENV: &str = "WINDAGENT_CONTEXT_PROFILE";
pub const CONTEXT_PREPARE_TOKENS_ENV: &str = "WINDAGENT_CONTEXT_PREPARE_TOKENS";
pub const CONTEXT_COMPACT_TOKENS_ENV: &str = "WINDAGENT_CONTEXT_COMPACT_TOKENS";
pub const CONTEXT_HARD_TOKENS_ENV: &str = "WINDAGENT_CONTEXT_HARD_TOKENS";
pub const CONTEXT_KEEP_RESULTS_ENV: &str = "WINDAGENT_CONTEXT_KEEP_RESULTS";
pub const CONTEXT_MASK_TRANCHE_BYTES_ENV: &str = "WINDAGENT_CONTEXT_MASK_TRANCHE_BYTES";
pub const CONTEXT_REPO_MAP_TOKENS_ENV: &str = "WINDAGENT_CONTEXT_REPO_MAP_TOKENS";
pub const CONTEXT_SYSTEM_BUDGET_BYTES_ENV: &str = "WINDAGENT_CONTEXT_SYSTEM_BUDGET_BYTES";
pub const CONTEXT_MAX_ATTACHMENT_BYTES_ENV: &str = "WINDAGENT_CONTEXT_MAX_ATTACHMENT_BYTES";
pub const CONTEXT_MAX_NOTE_BYTES_ENV: &str = "WINDAGENT_CONTEXT_MAX_NOTE_BYTES";
pub const CONTEXT_MAX_COMPANY_CONTEXT_BYTES_ENV: &str =
    "WINDAGENT_CONTEXT_MAX_COMPANY_CONTEXT_BYTES";
pub const CONTEXT_DEDUPE_RUN_ERRORS_ENV: &str = "WINDAGENT_CONTEXT_DEDUPE_RUN_ERRORS";
pub const CONTEXT_DEDUPE_PINNED_ENV: &str = "WINDAGENT_CONTEXT_DEDUPE_PINNED";
pub const CONTEXT_LAZY_SKILLS_CATALOG_ENV: &str = "WINDAGENT_CONTEXT_LAZY_SKILLS_CATALOG";
pub const CONTEXT_REPO_MAP_ON_DEMAND_ENV: &str = "WINDAGENT_CONTEXT_REPO_MAP_ON_DEMAND";
pub const CONTEXT_MEMORY_RELEVANCE_ENV: &str = "WINDAGENT_CONTEXT_MEMORY_RELEVANCE";
pub const CONTEXT_COMPACT_TOOL_DESCRIPTIONS_ENV: &str =
    "WINDAGENT_CONTEXT_COMPACT_TOOL_DESCRIPTIONS";
pub const CONTEXT_NARROW_TOOLS_ENV: &str = "WINDAGENT_CONTEXT_NARROW_TOOLS";
pub const CONTEXT_COLLAPSE_WRITE_ARGS_ENV: &str = "WINDAGENT_CONTEXT_COLLAPSE_WRITE_ARGS";
pub const CONTEXT_REASONING_FROM_L1_ENV: &str = "WINDAGENT_CONTEXT_REASONING_FROM_L1";
pub const CONTEXT_INTERACTIVE_MASKING_ENV: &str = "WINDAGENT_CONTEXT_INTERACTIVE_MASKING";
pub const CONTEXT_DEDUPE_READS_ENV: &str = "WINDAGENT_CONTEXT_DEDUPE_READS";
pub const CONTEXT_SUMMARY_TAIL_ONLY_ENV: &str = "WINDAGENT_CONTEXT_SUMMARY_TAIL_ONLY";
pub const CONTEXT_NO_PROGRESS_DETECTOR_ENV: &str = "WINDAGENT_CONTEXT_NO_PROGRESS_DETECTOR";
pub const CONTEXT_NO_PROGRESS_STEPS_ENV: &str = "WINDAGENT_CONTEXT_NO_PROGRESS_STEPS";

fn env_flag(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// Overlay các cờ CT1 của policy từ env. Tách khỏi [`overlay_context_env`]
/// vì `ContextSettings` thuộc protocol (không đổi); các trần này chỉ sống ở
/// policy nên env áp thẳng lên policy đã resolve.
fn overlay_policy_env(policy: &mut ContextPolicy, get: impl Fn(&str) -> Option<String>) {
    let number = |name: &str| get(name).and_then(|raw| raw.trim().parse::<u64>().ok());
    if let Some(value) = number(CONTEXT_MAX_ATTACHMENT_BYTES_ENV) {
        policy.max_attachment_bytes = value;
    }
    if let Some(value) = number(CONTEXT_MAX_NOTE_BYTES_ENV) {
        policy.max_note_bytes = value;
    }
    if let Some(value) = number(CONTEXT_MAX_COMPANY_CONTEXT_BYTES_ENV) {
        policy.max_company_context_bytes = value;
    }
    if let Some(raw) = get(CONTEXT_DEDUPE_RUN_ERRORS_ENV)
        && let Some(flag) = env_flag(&raw)
    {
        policy.dedupe_run_errors = flag;
    }
    if let Some(raw) = get(CONTEXT_DEDUPE_PINNED_ENV)
        && let Some(flag) = env_flag(&raw)
    {
        policy.dedupe_pinned = flag;
    }
    for (name, slot) in [
        (
            CONTEXT_LAZY_SKILLS_CATALOG_ENV,
            &mut policy.lazy_skills_catalog,
        ),
        (
            CONTEXT_REPO_MAP_ON_DEMAND_ENV,
            &mut policy.repo_map_on_demand,
        ),
        (CONTEXT_MEMORY_RELEVANCE_ENV, &mut policy.memory_relevance),
    ] {
        if let Some(raw) = get(name)
            && let Some(flag) = env_flag(&raw)
        {
            *slot = flag;
        }
    }
    if let Some(raw) = get(CONTEXT_COMPACT_TOOL_DESCRIPTIONS_ENV)
        && let Some(flag) = env_flag(&raw)
    {
        policy.compact_tool_descriptions = flag;
    }
    if let Some(raw) = get(CONTEXT_NARROW_TOOLS_ENV)
        && let Some(flag) = env_flag(&raw)
    {
        policy.narrow_tools_by_phase = flag;
    }
    for (name, slot) in [
        (
            CONTEXT_COLLAPSE_WRITE_ARGS_ENV,
            &mut policy.collapse_write_arguments,
        ),
        (CONTEXT_REASONING_FROM_L1_ENV, &mut policy.reasoning_from_l1),
        (
            CONTEXT_INTERACTIVE_MASKING_ENV,
            &mut policy.interactive_masking,
        ),
        (CONTEXT_DEDUPE_READS_ENV, &mut policy.dedupe_unchanged_reads),
    ] {
        if let Some(raw) = get(name)
            && let Some(flag) = env_flag(&raw)
        {
            *slot = flag;
        }
    }
    if let Some(raw) = get(CONTEXT_SUMMARY_TAIL_ONLY_ENV)
        && let Some(flag) = env_flag(&raw)
    {
        policy.summary_tail_only = flag;
    }
    if let Some(raw) = get(CONTEXT_NO_PROGRESS_DETECTOR_ENV)
        && let Some(flag) = env_flag(&raw)
    {
        policy.no_progress_detector = flag;
    }
    if let Some(value) = number(CONTEXT_NO_PROGRESS_STEPS_ENV) {
        policy.no_progress_steps = value.max(2);
    }
}

fn overlay_context_env(
    settings: Option<&ContextSettings>,
    get: impl Fn(&str) -> Option<String>,
) -> ContextSettings {
    let mut effective = settings.cloned().unwrap_or_default();
    if let Some(raw) = get(CONTEXT_PROFILE_ENV) {
        match raw.trim().to_ascii_lowercase().as_str() {
            "autonomous" => effective.profile = ContextProfile::Autonomous,
            "interactive" => effective.profile = ContextProfile::Interactive,
            "auto" => effective.profile = ContextProfile::Auto,
            _ => {}
        }
    }
    let number = |name: &str| get(name).and_then(|raw| raw.trim().parse::<u64>().ok());
    if let Some(value) = number(CONTEXT_PREPARE_TOKENS_ENV) {
        effective.prepare = Some(SafeU64::saturating(value));
    }
    if let Some(value) = number(CONTEXT_COMPACT_TOKENS_ENV) {
        effective.compact = Some(SafeU64::saturating(value));
    }
    if let Some(value) = number(CONTEXT_HARD_TOKENS_ENV) {
        effective.hard = Some(SafeU64::saturating(value));
    }
    if let Some(value) = number(CONTEXT_KEEP_RESULTS_ENV) {
        effective.keep_recent_results = Some(SafeU64::saturating(value));
    }
    if let Some(value) = number(CONTEXT_MASK_TRANCHE_BYTES_ENV) {
        effective.mask_tranche_bytes = Some(SafeU64::saturating(value));
    }
    if let Some(value) = number(CONTEXT_REPO_MAP_TOKENS_ENV) {
        effective.repo_map_tokens = Some(SafeU64::saturating(value));
    }
    if let Some(value) = number(CONTEXT_SYSTEM_BUDGET_BYTES_ENV) {
        effective.system_budget_bytes = Some(SafeU64::saturating(value));
    }
    effective
}

impl ContextPolicy {
    /// Resolve `HostSettings.context` + mode phiên thành chính sách cụ thể
    /// (profile không còn `Auto`, ngưỡng đã kẹp theo `window`). `Auto` chỉ
    /// thành `Autonomous` khi mode phiên là `Autonomous` (CT-1), không theo
    /// finish gate. Trường vắng trong settings nhận mặc định của profile:
    /// autonomous 90k/130k/150k, giữ 8 kết quả, tranche 64 KiB, repo map
    /// 2k, tail 24k, ngân sách system 64 KiB; interactive giữ `for_window`,
    /// chiếu tắt (keep/tranche/repo = 0), tail không kẹp (`u64::MAX` =
    /// quy tắc 30% hôm nay), system không giới hạn (`None`).
    #[must_use]
    pub fn from_settings(
        settings: Option<&ContextSettings>,
        mode: SessionMode,
        window: u64,
    ) -> Self {
        let profile = settings
            .map_or(ContextProfile::Auto, |settings| settings.profile)
            .resolve(mode);
        let autonomous = profile == ContextProfile::Autonomous;
        let number = |value: Option<SafeU64>| value.map(SafeU64::get);
        let (prepare, compact, hard, keep, tranche, repo, tail, system) = match settings {
            Some(settings) => (
                number(settings.prepare),
                number(settings.compact),
                number(settings.hard),
                number(settings.keep_recent_results),
                number(settings.mask_tranche_bytes),
                number(settings.repo_map_tokens),
                number(settings.tail_verbatim_tokens),
                number(settings.system_budget_bytes),
            ),
            None => (None, None, None, None, None, None, None, None),
        };
        let mut policy = Self {
            profile,
            prepare,
            compact,
            hard,
            keep_recent_results: keep.unwrap_or(if autonomous {
                AUTONOMOUS_KEEP_RECENT_RESULTS
            } else {
                0
            }),
            mask_tranche_bytes: tranche.unwrap_or(if autonomous {
                AUTONOMOUS_MASK_TRANCHE_BYTES
            } else {
                0
            }),
            repo_map_tokens: repo.unwrap_or(if autonomous {
                AUTONOMOUS_REPO_MAP_TOKENS
            } else {
                0
            }),
            tail_verbatim_tokens: tail.unwrap_or(if autonomous {
                AUTONOMOUS_TAIL_VERBATIM_TOKENS
            } else {
                u64::MAX
            }),
            system_budget_bytes: system.or(if autonomous {
                Some(AUTONOMOUS_SYSTEM_BUDGET_BYTES)
            } else {
                None
            }),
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
        };
        let thresholds = Thresholds::for_policy(window, Some(&policy));
        policy.prepare = Some(thresholds.prepare);
        policy.compact = Some(thresholds.compact);
        policy.hard = Some(thresholds.hard);
        policy
    }

    /// Như [`Self::from_settings`] nhưng env (CT-10) thắng settings: profile
    /// và từng ngưỡng/knob có env hợp lệ sẽ thay giá trị trong settings.
    #[must_use]
    pub fn from_settings_with_env(
        settings: Option<&ContextSettings>,
        mode: SessionMode,
        window: u64,
    ) -> Self {
        Self::from_settings_with_env_get(settings, mode, window, |name| std::env::var(name).ok())
    }

    /// Như [`Self::from_settings_with_env`] nhưng nhận getter env để test
    /// không phải set biến môi trường toàn cục. Thứ tự áp: settings → env
    /// chung (`overlay_context_env`) → env CT1 (`overlay_policy_env`), nên
    /// env luôn thắng settings/default; giá trị lỗi bị bỏ qua.
    #[must_use]
    pub fn from_settings_with_env_get(
        settings: Option<&ContextSettings>,
        mode: SessionMode,
        window: u64,
        get: impl Fn(&str) -> Option<String>,
    ) -> Self {
        Self::from_settings_with_budget(settings, mode, window, CallBudget::default(), get)
    }

    /// Như [`Self::from_settings_with_env_get`] kèm ngân sách lời gọi của
    /// phiên. Cờ do trần cửa sổ bật được áp trước env nên env vẫn thắng.
    #[must_use]
    pub fn from_settings_with_budget(
        settings: Option<&ContextSettings>,
        mode: SessionMode,
        window: u64,
        budget: CallBudget,
        get: impl Fn(&str) -> Option<String>,
    ) -> Self {
        let effective = overlay_context_env(settings, |name| get(name));
        let mut policy = Self::from_settings(Some(&effective), mode, window);
        if let Some(output) = budget.output_reserve {
            // Tính lại từ giá trị tường minh: `from_settings` đã điền ngưỡng
            // theo công thức cũ nên không phân biệt được mặc định.
            let thresholds = Thresholds::for_output(
                window,
                output,
                effective.prepare.map(SafeU64::get),
                effective.compact.map(SafeU64::get),
                effective.hard.map(SafeU64::get),
            );
            policy.output_reserve = Some(output);
            policy.prepare = Some(thresholds.prepare);
            policy.compact = Some(thresholds.compact);
            policy.hard = Some(thresholds.hard);
        }
        if budget.budgeted {
            policy.dense_estimate = true;
            policy.collapse_write_arguments = true;
            policy.dedupe_unchanged_reads = true;
            policy.summary_tail_only = true;
            policy.no_progress_detector = true;
        }
        overlay_policy_env(&mut policy, get);
        policy
    }
}

/// Mức chiếu (projection) của một request (M4 P1.2): `Full` là đường cũ,
/// L1/L2/L3 là các mức che kết quả tool cũ dần theo ngân sách.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ProjectionLevel {
    #[default]
    Full,
    L1,
    L2,
    L3,
}

/// Trạng thái chiếu của phiên (M4 P1.2): mức hiện tại và các item đã bị
/// che/rơi, để một lượt không bao giờ tự "gỡ che" làm tiền tố cache nhảy
/// loạn. Tập đã che chỉ lớn lên trong một phiên (đơn điệu) cho tới khi nén
/// xong thì đặt lại ở L1 (xem `session::persist_compaction`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectionState {
    pub level: ProjectionLevel,
    /// Seq của các tool result đang bị che ở mức hiện tại.
    pub masked_seqs: std::collections::BTreeSet<u64>,
    /// Tổng byte bị lược bởi các kết quả đã che/rơi ở tranche gần nhất.
    pub masked_bytes: u64,
    /// Byte ước lượng của phần nhìn thấy được tại tranche gần nhất; tranche
    /// mới chỉ tính lại khi phần này tăng ít nhất `mask_tranche_bytes`
    /// (hợp đồng ổn định cache) — trừ khi buộc L3.
    pub tranche_bytes: u64,
    /// Lượt mà trạng thái này thuộc về; đổi lượt là một trigger tính lại.
    pub turn_id: Option<TurnId>,
    /// Seq của các cặp assistant/tool-result đã rơi ở L3 (gồm cả seq của
    /// assistant lẫn các result của nó; không bao giờ để lại mồ côi).
    pub dropped_seqs: std::collections::BTreeSet<u64>,
    /// CT2: seq của AssistantMessage chứa lời gọi ghi đã áp dụng có arguments
    /// được thu gọn (đơn điệu; chỉ dùng khi cờ bật).
    pub collapsed_write_seqs: std::collections::BTreeSet<u64>,
}

impl ProjectionLevel {
    #[must_use]
    pub fn rank(self) -> u8 {
        match self {
            Self::Full => 0,
            Self::L1 => 1,
            Self::L2 => 2,
            Self::L3 => 3,
        }
    }

    #[must_use]
    pub fn max(self, other: Self) -> Self {
        if other.rank() > self.rank() {
            other
        } else {
            self
        }
    }
}

/// Ngân sách ký tự của khối pinned ở autonomous (M4 CT-7).
pub const PINNED_RENDER_MAX_CHARS_AUTONOMOUS: usize = 12_000;
/// Giới hạn tối thiểu để một tool result được xét che; kết quả nhỏ che đi
/// không tiết kiệm được bao nhiêu mà chỉ gây nhiễu.
const MIN_MASK_BYTES: usize = 512;
/// Mục bảo vệ: review findings được pin tối đa chừng này ký tự.
const PINNED_REVIEW_MAX_CHARS: usize = 1_500;

/// `ceil(utf8_bytes / 3.5)`.
#[must_use]
pub fn estimate_tokens(bytes: u64) -> u64 {
    bytes.saturating_mul(2).saturating_add(6) / 7
}

/// [`estimate_tokens`], hoặc `ceil(utf8_bytes / 2.89)` khi `dense`.
#[must_use]
pub fn estimate_tokens_with(bytes: u64, dense: bool) -> u64 {
    if dense {
        bytes.saturating_mul(100).saturating_add(288) / 289
    } else {
        estimate_tokens(bytes)
    }
}

/// Provider token accounting: the last call's `input_tokens` plus an estimate of
/// items added since that call.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TokenState {
    last_input: u64,
    bytes_since: u64,
    /// Ước lượng hiện tại đã gộp phần cố định (system + tool specs): số của
    /// provider sau một call, hoặc bytes sau compaction. Chỉ ước lượng thuần
    /// item (phiên mới/tải lại chưa nén) mới cần cộng overhead — xem
    /// [`Self::tokens_with_overhead`].
    includes_overhead: bool,
}

impl TokenState {
    pub fn add_bytes(&mut self, bytes: u64) {
        self.bytes_since = self.bytes_since.saturating_add(bytes);
    }

    /// Resets to the provider number after a completed model call.
    pub fn observe_usage(&mut self, input_tokens: u64) {
        self.last_input = input_tokens;
        self.bytes_since = 0;
        self.includes_overhead = true;
    }

    #[must_use]
    pub fn from_bytes(bytes: u64) -> Self {
        Self {
            last_input: 0,
            bytes_since: bytes,
            includes_overhead: true,
        }
    }

    #[must_use]
    pub fn tokens(&self) -> u64 {
        self.tokens_with(false)
    }

    /// Như [`Self::tokens`] với hệ số ước lượng chọn được.
    #[must_use]
    pub fn tokens_with(&self, dense: bool) -> u64 {
        self.last_input
            .saturating_add(estimate_tokens_with(self.bytes_since, dense))
    }

    /// Ước lượng kích thước request kế tiếp: `tokens()` khi ước lượng đã gồm
    /// overhead (provider/post-compaction), cộng `estimate_tokens(overhead)`
    /// khi chưa (item-only sau tải lại) — tránh cộng trùng hai lần.
    #[must_use]
    pub fn tokens_with_overhead(&self, overhead_bytes: u64) -> u64 {
        self.tokens_with_overhead_and(overhead_bytes, false)
    }

    /// Như [`Self::tokens_with_overhead`] với hệ số ước lượng chọn được.
    #[must_use]
    pub fn tokens_with_overhead_and(&self, overhead_bytes: u64, dense: bool) -> u64 {
        if self.includes_overhead {
            self.tokens_with(dense)
        } else {
            self.tokens_with(dense)
                .saturating_add(estimate_tokens_with(overhead_bytes, dense))
        }
    }

    /// Approximate tokens of a full item list, used when loading a session.
    #[must_use]
    pub fn from_items(items: &[(u64, Item)]) -> Self {
        let bytes = items.iter().map(|(_, item)| item.context_bytes()).sum();
        Self::from_item_bytes(bytes)
    }

    /// Như [`Self::from_items`] nhưng nhận tổng byte đã tính sẵn (dùng ước
    /// lượng policy-aware cho Note/File mà vẫn giữ `includes_overhead = false`).
    #[must_use]
    pub fn from_item_bytes(bytes: u64) -> Self {
        Self {
            last_input: 0,
            bytes_since: bytes,
            includes_overhead: false,
        }
    }
}

/// Latest persisted compaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionRecord {
    pub summary: String,
    pub covers_until_seq: u64,
    pub tokens_before: u64,
    pub tokens_after: u64,
}

/// Task text kept in [`PinnedState::task`] is head+tail capped at this length.
pub const PINNED_TASK_MAX_CHARS: usize = 8_000;
/// Rendered pinned block never exceeds this many chars (Brief K: ~6,000).
pub const PINNED_RENDER_MAX_CHARS: usize = 6_000;
/// Verification entries kept in [`PinnedState::last_checks`].
pub const PINNED_CHECKS_KEPT: usize = 8;
/// Changed files kept in [`PinnedState::changed_files`].
pub const PINNED_CHANGED_FILES_KEPT: usize = 30;

/// One checklist row from the latest `todo_write` call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedChecklistItem {
    pub text: String,
    /// `pending` / `in_progress` / `completed` as persisted in the call.
    pub status: String,
    pub done: bool,
    /// Chuẩn hoá bởi `workflow::parse_checklist` (hàng thiếu id nhận R<n>).
    pub id: String,
    /// Spec IDs mentioned by the checklist step, independent of evidence.
    pub covers: Vec<String>,
    pub reason: Option<String>,
    /// Loại yêu cầu của hàng (M4 P4.2), khi model ghi; render kèm id.
    pub kind: Option<crate::workflow::RowKind>,
    /// Lệnh probe asserting của hàng, khi model ghi (alias `verify` cũ).
    pub probe: Option<String>,
    /// Kết quả kỳ vọng của hàng, khi model ghi.
    pub expected: Option<String>,
}

/// State that must survive compaction/continuation (Brief K): derived purely
/// from persisted items, no new storage. Rendered into the prompt after a
/// compaction summary (see [`build_system`]) and into the resume note.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PinnedState {
    /// First non-system user message text, verbatim (head+tail capped).
    pub task: Option<String>,
    /// Seq of the item [`Self::task`] came from, so `build_messages` can keep
    /// that exact message even when a compaction record covers it.
    pub task_seq: Option<u64>,
    /// Items of the current `todo_write` checklist (latest full list plus
    /// later `update`s).
    pub checklist: Vec<PinnedChecklistItem>,
    /// Rows of the target spec rebuilt from every successful `spec_write`
    /// (empty when the session has no spec).
    pub spec: Vec<PinnedChecklistItem>,
    /// Last [`PINNED_CHECKS_KEPT`] verification entries of the whole session.
    pub last_checks: Vec<VerificationEntry>,
    /// Paths edited after the last green check, sorted and de-duplicated.
    pub stale: Vec<String>,
    /// All edited paths of the session, de-duplicated by last edit (last 30).
    pub changed_files: Vec<String>,
    /// Ghi chú làm việc mới nhất của lần `scratchpad_write` gần nhất
    /// (M4 P1.4); `None` khi chưa có hoặc args hỏng.
    pub scratchpad: Option<String>,
    /// Marker review gần nhất (`request_review`), suy từ tool result mới
    /// nhất còn marker (M4 CT-5/P1.2); `None` khi chưa có review.
    pub last_review: Option<crate::review::ReviewMarker>,
}

impl PinnedState {
    /// Renders the pinned block (≤ [`PINNED_RENDER_MAX_CHARS`] chars); empty
    /// state renders as an empty string. Sections with no data are omitted.
    #[must_use]
    pub fn render(&self) -> String {
        self.render_capped(PINNED_RENDER_MAX_CHARS)
    }

    /// Render với trần ký tự do policy quyết (M4 CT-7: 12k autonomous / 6k
    /// interactive). Giảm dung lượng theo thứ tự cố định: bỏ changed files →
    /// bỏ các hàng checklist đã completed cũ nhất → giữ ít checks hơn → cắt
    /// scratchpad → ưu tiên bước đang làm khi đề bài hoặc spec quá dài.
    /// Cuối cùng mới cắt cứng kèm marker `[pinned truncated: …]`
    /// ghi rõ số ký tự bị lược và cách lấy lại (state đầy đủ ở history).
    /// Thuần và xác định: cùng items luôn cho cùng khối.
    #[must_use]
    pub fn render_capped(&self, cap_chars: usize) -> String {
        let fitting = |state: &PinnedState| {
            let rendered = render_pinned(state, false);
            (rendered.chars().count() <= cap_chars).then_some(rendered)
        };
        if let Some(rendered) = fitting(self) {
            return rendered;
        }
        let mut view = self.clone();
        view.changed_files.clear();
        if let Some(rendered) = fitting(&view) {
            return rendered;
        }
        // Bỏ dần hàng completed cũ nhất (hàng đang mở bao giờ cũng ở lại):
        // checklist việc trước, rồi tới spec.
        while let Some(pos) = view.checklist.iter().position(|item| item.done) {
            view.checklist.remove(pos);
            if let Some(rendered) = fitting(&view) {
                return rendered;
            }
        }
        while let Some(pos) = view.spec.iter().position(|item| item.done) {
            view.spec.remove(pos);
            if let Some(rendered) = fitting(&view) {
                return rendered;
            }
        }
        // Giữ lần lượt 4 rồi 2 checks cuối.
        for keep in [4usize, 2, 1] {
            if view.last_checks.len() > keep {
                let drop = view.last_checks.len() - keep;
                view.last_checks.drain(..drop);
            }
            if let Some(rendered) = fitting(&view) {
                return rendered;
            }
        }
        view.scratchpad = view
            .scratchpad
            .as_deref()
            .map(|text| head_tail_chars(text, 500));
        let shrunk = render_pinned(&view, false);
        let total = shrunk.chars().count();
        if total <= cap_chars {
            return shrunk;
        }
        // Cắt cứng cuối cùng, kèm marker nêu số ký tự đã lược.
        let marker = format!(
            "\n[pinned truncated: {} chars omitted; full state in history]",
            total
        );
        let marker_len = marker.chars().count();
        let budget = cap_chars.saturating_sub(marker_len);
        // Under pressure a long task or a single large probe could hide all
        // remaining steps. Only change the order in this last-resort view.
        let compact = if view.checklist.is_empty() && view.spec.is_empty() {
            shrunk
        } else {
            view.task = view
                .task
                .as_deref()
                .map(|task| head_tail_chars(task, budget / 3));
            let priority = |item: &PinnedChecklistItem| match item.status.as_str() {
                "in_progress" => 0,
                "blocked" => 1,
                "pending" => 2,
                _ => 3,
            };
            view.checklist.sort_by_key(priority);
            view.spec.sort_by_key(priority);
            render_pinned(&view, true)
        };
        let mut head: String = compact.chars().take(budget).collect();
        // Never present a partial command as the exact probe to run.
        if head.len() < compact.len()
            && let Some((prefix, line)) = head.rsplit_once('\n')
            && line.starts_with("  probe:")
        {
            head.truncate(prefix.len());
        }
        let omitted = total - head.chars().count();
        let marker =
            format!("\n[pinned truncated: {omitted} chars omitted; full state in history]");
        format!("{head}{marker}").chars().take(cap_chars).collect()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.task.is_none()
            && self.checklist.is_empty()
            && self.spec.is_empty()
            && self.last_checks.is_empty()
            && self.stale.is_empty()
            && self.changed_files.is_empty()
            && self.scratchpad.is_none()
            && self.last_review.is_none()
    }
}

impl std::fmt::Display for PinnedState {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.render())
    }
}

fn status_mark(status: &str) -> &'static str {
    match status {
        "completed" => "[x]",
        "in_progress" => "[~]",
        "blocked" => "[!]",
        "cancelled" => "[-]",
        _ => "[ ]",
    }
}

fn render_row_details(out: &mut String, item: &PinnedChecklistItem) {
    if item.status == "blocked"
        && let Some(reason) = &item.reason
    {
        out.push_str(&format!("  blocked: {reason}\n"));
    }
    if let Some(probe) = &item.probe {
        out.push_str(&format!("  probe: `{probe}`\n"));
    }
    if let Some(expected) = &item.expected
        && expected != &item.text
    {
        out.push_str(&format!("  expected: {expected}\n"));
    }
}

fn render_checklist(out: &mut String, state: &PinnedState) {
    if !state.checklist.is_empty() {
        out.push_str("\n### Checklist\n");
        for item in &state.checklist {
            let mark = status_mark(&item.status);
            out.push_str(&format!("- {mark} {}", item.text));
            // Keep IDs available for short status patches after compaction.
            if let Some(kind) = item.kind {
                out.push_str(&format!(" ({}, {})", item.id, kind.label()));
            } else {
                out.push_str(&format!(" ({})", item.id));
            }
            if !item.covers.is_empty() {
                out.push_str(&format!(" covers {}", item.covers.join(", ")));
            }
            out.push('\n');
            render_row_details(out, item);
        }
    }
}

fn render_pinned(state: &PinnedState, checklist_first: bool) -> String {
    if state.is_empty() {
        return String::new();
    }
    let mut out = String::from("## Pinned state (survives compaction/continuation)\n");
    if let Some(task) = state.task.as_deref().filter(|task| !task.is_empty()) {
        out.push_str("\n### Task\n");
        out.push_str(task);
        out.push('\n');
    }
    if checklist_first {
        render_checklist(&mut out, state);
    }
    if !state.spec.is_empty() {
        out.push_str("\n### Spec (verification targets)\n");
        for item in &state.spec {
            out.push_str(&format!("- {} {}", status_mark(&item.status), item.id));
            if let Some(kind) = item.kind {
                out.push_str(&format!(" ({})", kind.label()));
            }
            out.push_str(&format!(": {}\n", item.text));
            render_row_details(&mut out, item);
        }
    }
    if !checklist_first {
        render_checklist(&mut out, state);
    }
    if let Some(scratchpad) = state.scratchpad.as_deref().filter(|text| !text.is_empty()) {
        out.push_str("\n### Scratchpad\n");
        out.push_str(scratchpad);
        out.push('\n');
    }
    if !state.last_checks.is_empty() {
        out.push_str("\n### Last checks\n");
        for entry in &state.last_checks {
            let label = if entry.masked {
                "MASKED"
            } else if entry.is_green() {
                "PASS"
            } else {
                "FAIL"
            };
            let exit = entry
                .exit_code
                .map_or_else(|| "unknown".to_string(), |code| code.to_string());
            // P4.3/CT-4: lệnh lưu đầy đủ, chỉ cắt khi render pinned.
            out.push_str(&format!(
                "- {label} (exit {exit}): {}\n",
                crate::verification::render_command(&entry.command)
            ));
        }
    }
    if !state.stale.is_empty() {
        out.push_str("\n### Stale (edited after last passing check)\n");
        for path in &state.stale {
            out.push_str(&format!("- {path}\n"));
        }
    }
    if !state.changed_files.is_empty() {
        out.push_str("\n### Changed files\n");
        for path in &state.changed_files {
            out.push_str(&format!("- {path}\n"));
        }
    }
    if let Some(marker) = state.last_review.as_ref() {
        out.push_str("\n### Review findings (latest reviewer, capped)\n");
        let header = format!(
            "- rev={} verdict={} findings={} dropped={} pre_existing={} timeout={}\n",
            marker.rev,
            match marker.verdict {
                crate::review::ReviewVerdict::Ready => "ready",
                crate::review::ReviewVerdict::FixFirst => "fix-first",
                crate::review::ReviewVerdict::Invalid => "invalid",
                crate::review::ReviewVerdict::None => "none",
            },
            marker.findings.len(),
            marker.dropped,
            marker.pre_existing,
            marker.timeout
        );
        out.push_str(&header);
        let mut used = header.chars().count();
        for finding in &marker.findings {
            let line = format!(
                "- {} [{}] {}:{} ({}%): {}\n",
                finding.id,
                finding.severity,
                finding.path,
                finding.line,
                finding.confidence,
                finding.claim
            );
            if used + line.chars().count() > PINNED_REVIEW_MAX_CHARS {
                break;
            }
            used += line.chars().count();
            out.push_str(&line);
        }
        if let Some(raw) = marker.raw.as_deref() {
            out.push_str(&format!("- raw: {raw}\n"));
        }
    }
    out.trim_end().to_string()
}

/// First non-system user message with text: (seq, verbatim text).
pub(crate) fn pinned_task_item(items: &[(u64, Item)]) -> Option<(u64, String)> {
    for (seq, item) in items {
        let Item::UserMessage {
            content, system, ..
        } = item
        else {
            continue;
        };
        if *system {
            continue;
        }
        let text: String = content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text { text } => Some(text.as_str()),
                ContentBlock::File { .. } => None,
            })
            .collect();
        if !text.trim().is_empty() {
            return Some((*seq, text));
        }
    }
    None
}

pub(crate) fn pinned_task(items: &[(u64, Item)]) -> Option<(u64, String)> {
    pinned_task_item(items).map(|(seq, text)| (seq, head_tail_chars(&text, PINNED_TASK_MAX_CHARS)))
}

fn pinned_items(rows: Vec<crate::workflow::ChecklistRow>) -> Vec<PinnedChecklistItem> {
    rows.into_iter()
        .map(|row| {
            let done = row.status == crate::workflow::TodoStatus::Completed;
            PinnedChecklistItem {
                text: row.text,
                status: row.status.label().to_string(),
                done,
                id: row.id,
                covers: row.covers,
                reason: row.reason,
                kind: row.kind,
                probe: row.probe,
                expected: row.expected,
            }
        })
        .collect()
}

/// Marker review (`REVIEW rev=…`) mới nhất còn trong history, suy từ tool
/// result của `request_review` (M4 CT-5/P1.2). Parse tối thiểu ở đây; parser
/// đầy đủ thuộc P5.2/P5.3 và sẽ thay chỗ này khi landed. `None` khi chưa có
/// review hoặc marker hỏng — mục pinned bị bỏ qua, không đoán.
fn pinned_last_review(items: &[(u64, Item)]) -> Option<crate::review::ReviewMarker> {
    for (_, item) in items.iter().rev() {
        let Item::ToolResult { tool, text, .. } = item else {
            continue;
        };
        if tool != "request_review" {
            continue;
        }
        return parse_review_marker(text);
    }
    None
}

/// Parse một marker review từ text (nằm trong `<untrusted>` wrapper hay thô
/// đều được): dòng `REVIEW rev=<n> verdict=<…> findings=<k> dropped=<d>
/// pre_existing=<p> timeout=<…> [raw=<path>]` và các dòng finding `F<id>
/// severity=… path=… line=… confidence=… spec="…" claim="…"`. Dòng finding
/// hỏng trường bắt buộc bị bỏ qua thay vì làm hỏng cả marker.
#[must_use]
pub fn parse_review_marker(text: &str) -> Option<crate::review::ReviewMarker> {
    use crate::review::{ReviewFinding, ReviewMarker, ReviewVerdict};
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

/// Computes the pinned state from items only (Brief K, pure). All sections
/// degrade independently: unparseable `todo_write` arguments omit the
/// checklist, a missing task omits the task, and so on.
#[must_use]
pub fn pinned_state(items: &[(u64, Item)]) -> PinnedState {
    let (task_seq, task) = pinned_task(items).unzip();
    let calls = crate::workflow::WorkflowCalls::from_items(items);
    let checklist = pinned_items(calls.todo_rows().unwrap_or_default());
    let spec = pinned_items(calls.spec_rows().unwrap_or_default());

    // Stale is measured from the last green check of the whole session,
    // even when it falls outside the last-8 window kept for display.
    let mut last_checks = session_verification_entries(items);
    let last_green = last_checks
        .iter()
        .filter(|entry| entry.is_green())
        .map(|entry| entry.seq)
        .max();
    if last_checks.len() > PINNED_CHECKS_KEPT {
        last_checks.drain(..last_checks.len() - PINNED_CHECKS_KEPT);
    }

    let edits = session_edited_paths(items);
    let mut stale: Vec<String> = edits
        .iter()
        .filter(|(_, seq)| last_green.is_none_or(|green| *seq > green))
        .map(|(path, _)| path.clone())
        .collect();
    stale.sort();
    stale.dedup();

    // De-dup by last edit: re-edited paths move to their latest position.
    let mut changed_files: Vec<String> = Vec::new();
    for (path, _) in &edits {
        if let Some(pos) = changed_files.iter().position(|seen| seen == path) {
            changed_files.remove(pos);
        }
        changed_files.push(path.clone());
    }
    if changed_files.len() > PINNED_CHANGED_FILES_KEPT {
        changed_files.drain(..changed_files.len() - PINNED_CHANGED_FILES_KEPT);
    }

    let scratchpad = crate::tools::scratchpad::latest_scratchpad(items);
    let last_review = pinned_last_review(items);

    PinnedState {
        task,
        task_seq,
        checklist,
        spec,
        last_checks,
        stale,
        changed_files,
        scratchpad,
        last_review,
    }
}

/// Context-relevant entry from the append-only session log (DES-G5-211).
#[derive(Debug, Clone, PartialEq)]
pub enum ContextLogEntry {
    Item { seq: u64, item: Item },
    Rewound { seq: u64, cutoff_seq: u64 },
}

/// Result of replaying [`ContextLogEntry`] records in log order.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplayedContext {
    pub items: Vec<(u64, Item)>,
    pub compaction: Option<CompactionRecord>,
}

/// Applies one `Rewound { cutoff_seq }` event to accumulated items and active
/// compaction summary (DES-G5-004, DES-G5-211): drops accumulated items with
/// `seq > cutoff_seq` and discards any compaction whose `covers_until_seq`
/// exceeds `cutoff_seq` (falling back to the newest surviving compaction, if any).
pub fn apply_rewound(
    items: &mut Vec<(u64, Item)>,
    compaction: &mut Option<CompactionRecord>,
    cutoff_seq: u64,
) {
    items.retain(|(seq, _)| *seq <= cutoff_seq);
    if compaction
        .as_ref()
        .is_some_and(|record| record.covers_until_seq > cutoff_seq)
    {
        *compaction = items.iter().rev().find_map(|(_, item)| match item {
            Item::Compaction {
                summary,
                covers_until_seq,
                tokens_before,
                tokens_after,
                ..
            } if *covers_until_seq <= cutoff_seq => Some(CompactionRecord {
                summary: summary.clone(),
                covers_until_seq: *covers_until_seq,
                tokens_before: *tokens_before,
                tokens_after: *tokens_after,
            }),
            _ => None,
        });
    }
}

/// Replays context-relevant log entries in order so multiple `Rewound` events
/// compose sequentially without resurrecting items dropped by an earlier rewind.
#[must_use]
pub fn replay_context(entries: &[ContextLogEntry]) -> ReplayedContext {
    let mut items = Vec::new();
    let mut compaction = None;
    for entry in entries {
        match entry {
            ContextLogEntry::Item { seq, item } => {
                if let Item::Compaction {
                    summary,
                    covers_until_seq,
                    tokens_before,
                    tokens_after,
                    ..
                } = item
                {
                    compaction = Some(CompactionRecord {
                        summary: summary.clone(),
                        covers_until_seq: *covers_until_seq,
                        tokens_before: *tokens_before,
                        tokens_after: *tokens_after,
                    });
                }
                items.push((*seq, item.clone()));
            }
            ContextLogEntry::Rewound { cutoff_seq, .. } => {
                apply_rewound(&mut items, &mut compaction, *cutoff_seq);
            }
        }
    }
    ReplayedContext { items, compaction }
}

/// Rebuilds the active compaction record and gateway messages by replaying the
/// session log in order (DES-G5-211).
#[must_use]
pub fn build_messages_from_log(
    workspace: &Workspace,
    entries: &[ContextLogEntry],
) -> (Option<CompactionRecord>, Vec<Message>) {
    let replayed = replay_context(entries);
    let messages = build_messages(workspace, &replayed.items, replayed.compaction.as_ref());
    (replayed.compaction, messages)
}

/// The boundary between summarised history and the verbatim tail.
#[derive(Debug, Clone, PartialEq)]
pub struct CompactionPlan {
    pub covers_until_seq: u64,
    pub source_items: Vec<(u64, Item)>,
}

/// [`plan_compaction_with`] với hệ số ước lượng mặc định (3,5 byte/token).
#[must_use]
pub fn plan_compaction(
    items: &[(u64, Item)],
    estimated_tokens: u64,
    previous: Option<&CompactionRecord>,
    tail_cap: u64,
) -> Option<CompactionPlan> {
    plan_compaction_with(items, estimated_tokens, previous, tail_cap, false)
}

/// Chooses the verbatim tail: the larger of the last two turns and the newest
/// 30% of tokens, capped at `tail_cap` tokens (M4 P1.2; `u64::MAX` = quy tắc
/// 30% hôm nay, không kẹp — đường interactive).
///
/// Incremental: chỉ các item sau `previous.covers_until_seq` (và không phải
/// `Item::Compaction`) mới là nguồn lần này; bản tóm tắt trước không bị tóm
/// tắt lại. `cut` luôn được lùi về ranh giới cặp call/result và không bao
/// giờ phủ mất user message mới nhất.
#[must_use]
pub fn plan_compaction_with(
    items: &[(u64, Item)],
    estimated_tokens: u64,
    previous: Option<&CompactionRecord>,
    tail_cap: u64,
    dense: bool,
) -> Option<CompactionPlan> {
    let floor_seq = previous.map_or(0, |record| record.covers_until_seq);
    let eligible: Vec<&(u64, Item)> = items
        .iter()
        .filter(|(seq, item)| *seq > floor_seq && !matches!(item, Item::Compaction { .. }))
        .collect();
    if eligible.len() < 2 {
        return None;
    }
    let mut turns: Vec<TurnId> = Vec::new();
    for (_, item) in &eligible {
        if turns.last() != Some(item.turn_id()) {
            turns.push(item.turn_id().clone());
        }
    }
    let mut turn_cut = None;
    if turns.len() >= 2 {
        let keep_turn = &turns[turns.len() - 2];
        if let Some((seq, _)) = eligible
            .iter()
            .find(|(_, item)| item.turn_id() == keep_turn)
        {
            turn_cut = Some(seq.saturating_sub(1));
        }
    }

    let target = estimate_tokens_with(
        eligible
            .iter()
            .map(|(_, item)| item.context_bytes())
            .sum::<u64>(),
        dense,
    )
    .max(estimated_tokens);
    let target = target.saturating_mul(30) / 100;
    let mut accumulated = 0u64;
    let mut token_cut = floor_seq;
    for (seq, item) in eligible.iter().rev() {
        if accumulated >= target {
            break;
        }
        accumulated = accumulated.saturating_add(estimate_tokens_with(item.context_bytes(), dense));
        token_cut = seq.saturating_sub(1);
    }
    // token_cut/turn_cut có thể rơi xuống dưới floor khi eligible bắt đầu
    // muộn; nguồn chỉ tính từ floor trở đi nên kẹp lại ở floor.
    let token_cut = token_cut.max(floor_seq);
    let turn_cut = turn_cut.map(|cut| cut.max(floor_seq));
    // The tail is the LARGER region, so the summary stops at the older of the
    // two boundaries. With fewer than two turns only the token boundary counts.
    let cut = match turn_cut {
        Some(turn_cut) => turn_cut.min(token_cut),
        None => token_cut,
    };

    let last_seq = eligible.last().map(|(seq, _)| *seq).unwrap_or(0);
    let first_seq = eligible.first().map(|(seq, _)| *seq).unwrap_or(0);
    let newest_user_seq = eligible.iter().rev().find_map(|(seq, item)| match item {
        Item::UserMessage { .. } => Some(*seq),
        _ => None,
    });
    let mut cut = cut.max(first_seq);
    if cut >= last_seq {
        cut = last_seq.saturating_sub(1);
    }
    // Kẹp đuôi verbatim ở `tail_cap`: tiến cut về phía trước (phủ thêm các
    // item cũ) cho tới khi đuôi vừa ngân sách, nhưng không bao giờ phủ mất
    // user message mới nhất.
    if tail_cap < u64::MAX {
        let tail_tokens = |cut: u64| -> u64 {
            eligible
                .iter()
                .filter(|(seq, _)| *seq > cut)
                .map(|(_, item)| estimate_tokens_with(item.context_bytes(), dense))
                .sum()
        };
        while tail_tokens(cut) > tail_cap {
            let Some(next) = eligible
                .iter()
                .find(|(seq, _)| *seq > cut)
                .map(|(seq, _)| *seq)
            else {
                break;
            };
            if newest_user_seq.is_some_and(|user_seq| next >= user_seq) {
                break;
            }
            cut = next;
        }
    }
    // Không cắt giữa một assistant mang tool call và tool result của nó:
    // nếu không, lịch sử sau tóm tắt bắt đầu bằng tool result mồ côi mà
    // API kiểu OpenAI từ chối (400). Lùi `cut` về trước assistant đó;
    // lặp lại vì việc lùi có thể mở thêm một cặp khác.
    {
        use std::collections::HashMap;
        let mut call_seq: HashMap<String, u64> = HashMap::new();
        for (seq, item) in items {
            if let Item::AssistantMessage { tool_calls, .. } = item {
                for call in tool_calls {
                    call_seq.insert(call.tool_call_id.to_string(), *seq);
                }
            }
        }
        loop {
            let offender = items
                .iter()
                .filter(|(seq, _)| *seq > cut)
                .filter_map(|(_, item)| match item {
                    Item::ToolResult { tool_call_id, .. } => {
                        call_seq.get(&tool_call_id.to_string()).copied()
                    }
                    _ => None,
                })
                .filter(|assistant_seq| *assistant_seq <= cut)
                .min();
            match offender {
                Some(assistant_seq) => {
                    // Không lùi xuống dưới ranh giới của bản nén trước: covers
                    // không được thụt lùi. Cặp bị cắt bởi bản nén cũ đã được
                    // `build_messages` bỏ result mồ côi ở tầng hai.
                    if assistant_seq <= floor_seq {
                        break;
                    }
                    cut = assistant_seq.saturating_sub(1).max(floor_seq);
                }
                None => break,
            }
        }
    }
    if cut < first_seq || cut >= last_seq {
        return None;
    }
    let source_items: Vec<(u64, Item)> = eligible
        .iter()
        .filter(|(seq, _)| *seq <= cut)
        .map(|(seq, item)| (*seq, (*item).clone()))
        .collect();
    if source_items.is_empty() {
        return None;
    }
    Some(CompactionPlan {
        covers_until_seq: cut,
        source_items,
    })
}

/// Renders items after `covers_until_seq` (all items when there is no
/// compaction) as gateway messages. With a compaction record the pinned
/// task message is kept even when covered (Brief K); see module docs of
/// [`pinned_state`].
pub fn build_messages(
    workspace: &Workspace,
    items: &[(u64, Item)],
    compaction: Option<&CompactionRecord>,
) -> Vec<Message> {
    render_messages(
        workspace,
        items,
        compaction,
        None,
        &ContextPolicy::default(),
    )
}

/// Như [`build_messages`] nhưng áp các trần CT1 theo policy của phiên (file
/// đính kèm, ghi chú hệ thống) cho cả đường interactive.
#[must_use]
pub fn build_messages_with_policy(
    workspace: &Workspace,
    items: &[(u64, Item)],
    compaction: Option<&CompactionRecord>,
    policy: &ContextPolicy,
) -> Vec<Message> {
    render_messages(workspace, items, compaction, None, policy)
}

/// Tuỳ chọn chiếu cho [`render_messages`]: tập đã che/rơi và các lượt mà
/// reasoning bị thay bằng placeholder (L1 khi `reasoning_from_l1` bật, ngược
/// lại L2).
struct RenderProjection<'a> {
    masked_seqs: &'a std::collections::BTreeSet<u64>,
    dropped_seqs: &'a std::collections::BTreeSet<u64>,
    collapsed_write_seqs: &'a std::collections::BTreeSet<u64>,
    reasoning_masked_turns: std::collections::BTreeSet<TurnId>,
    call_arguments: std::collections::HashMap<String, String>,
}

/// Vị trí một lời gọi trong items: seq của AssistantMessage + chỉ số call
/// trong `tool_calls` (id có thể lặp giữa các bước nên không dùng id làm khoá).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct CallOccurrence {
    assistant_seq: u64,
    call_index: usize,
}

/// Ghép mỗi ToolResult với lời gọi chưa ghép cùng `tool_call_id` theo hàng đợi
/// FIFO như `measure_request` (id có thể lặp giữa các bước), bỏ item ngoài
/// history đã render. Trả về seq result -> (vị trí lời gọi, lời gọi gốc).
fn pair_tool_results<'a>(
    items: &'a [(u64, Item)],
    compaction: Option<&CompactionRecord>,
    dropped: Option<&std::collections::BTreeSet<u64>>,
) -> std::collections::HashMap<u64, (CallOccurrence, &'a crate::session::item::PersistedToolCall)> {
    use std::collections::{HashMap, VecDeque};
    let mut queues: HashMap<
        String,
        VecDeque<(CallOccurrence, &'a crate::session::item::PersistedToolCall)>,
    > = HashMap::new();
    let mut pairs = HashMap::new();
    for (seq, item) in items {
        if compaction.is_some_and(|record| *seq <= record.covers_until_seq)
            || dropped.is_some_and(|set| set.contains(seq))
        {
            continue;
        }
        match item {
            Item::AssistantMessage { tool_calls, .. } => {
                for (call_index, call) in tool_calls.iter().enumerate() {
                    queues
                        .entry(call.tool_call_id.to_string())
                        .or_default()
                        .push_back((
                            CallOccurrence {
                                assistant_seq: *seq,
                                call_index,
                            },
                            call,
                        ));
                }
            }
            Item::ToolResult { tool_call_id, .. } => {
                if let Some(pair) = queues
                    .get_mut(tool_call_id.to_string().as_str())
                    .and_then(VecDeque::pop_front)
                {
                    pairs.insert(*seq, pair);
                }
            }
            _ => {}
        }
    }
    pairs
}

fn render_messages(
    workspace: &Workspace,
    items: &[(u64, Item)],
    compaction: Option<&CompactionRecord>,
    projection: Option<&RenderProjection<'_>>,
    policy: &ContextPolicy,
) -> Vec<Message> {
    // Brief K: the pinned task survives compaction — keep that exact first
    // user message even when the summary covers its seq (once: when it is
    // past the cut it is included by the normal path below).
    let pinned_task_seq = pinned_task_item(items).map(|(seq, _)| seq);
    let pairs = if policy.collapse_write_arguments || policy.dedupe_unchanged_reads {
        pair_tool_results(items, compaction, projection.map(|proj| proj.dropped_seqs))
    } else {
        std::collections::HashMap::new()
    };
    // CT2: lời gọi ghi đã áp dụng trong history đã render (có result thành
    // công, không bị rơi L3) → được thu gọn arguments khi cờ bật; ghi nhận
    // theo (seq AssistantMessage, chỉ số call) để id lặp không đánh dấu nhầm.
    let mut applied_occurrences: std::collections::HashSet<CallOccurrence> =
        std::collections::HashSet::new();
    if policy.collapse_write_arguments {
        for (seq, item) in items {
            if let Item::ToolResult {
                is_error: false, ..
            } = item
                && let Some((occurrence, _)) = pairs.get(seq)
            {
                applied_occurrences.insert(*occurrence);
            }
        }
    }
    // CT2: nội dung đầy đủ đã render của lần đọc gần nhất theo path.
    let mut rendered_reads: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    // Phòng thủ tầng hai: tool result chỉ được render khi lời gọi của nó
    // cũng còn trong danh sách đã render. `plan_compaction` không được cắt
    // giữa cặp call/result, nhưng compaction cũ/lỗi khác có thể đã cắt;
    // result mồ côi sẽ bị API từ chối (role tool không có tool_calls khớp).
    let mut rendered_call_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (seq, item) in items {
        if compaction
            .is_some_and(|record| *seq <= record.covers_until_seq && Some(*seq) != pinned_task_seq)
        {
            continue;
        }
        if let Item::AssistantMessage { tool_calls, .. } = item {
            // Cặp đã rơi ở L3: cả assistant lẫn result đều biến mất.
            if projection.is_some_and(|proj| proj.dropped_seqs.contains(seq)) {
                continue;
            }
            for call in tool_calls {
                rendered_call_ids.insert(call.tool_call_id.to_string());
            }
        }
    }
    let mut messages = Vec::new();
    for (seq, item) in items {
        if compaction
            .is_some_and(|record| *seq <= record.covers_until_seq && Some(*seq) != pinned_task_seq)
        {
            continue;
        }
        match item {
            Item::UserMessage { content, .. } => {
                let parts = content
                    .iter()
                    .map(|block| match block {
                        ContentBlock::Text { text } => Part::Text(text.clone()),
                        ContentBlock::File { path, range } => Part::Text(render_file(
                            workspace,
                            path.as_str(),
                            *range,
                            policy.max_attachment_bytes,
                        )),
                    })
                    .collect();
                messages.push(Message {
                    role: Role::User,
                    parts,
                });
            }
            Item::AssistantMessage {
                text,
                reasoning,
                tool_calls,
                turn_id,
                ..
            } => {
                if projection.is_some_and(|proj| proj.dropped_seqs.contains(seq)) {
                    continue;
                }
                let mut parts = Vec::new();
                if let Some(reasoning) = reasoning
                    && !reasoning.text.is_empty()
                {
                    // L1 (khi `reasoning_from_l1` bật) hoặc L2: reasoning của
                    // các lượt cũ hơn hai lượt gần nhất bị thay bằng
                    // placeholder một dòng (chữ ký bị bỏ vì không còn khớp
                    // nội dung đã che).
                    if projection.is_some_and(|proj| proj.reasoning_masked_turns.contains(turn_id))
                    {
                        parts.push(Part::Reasoning {
                            text: format!(
                                "[reasoning masked: {} chars]",
                                reasoning.text.chars().count()
                            ),
                            signature: None,
                        });
                    } else {
                        parts.push(Part::Reasoning {
                            text: reasoning.text.clone(),
                            signature: reasoning.signature.clone(),
                        });
                    }
                }
                if !text.is_empty() {
                    parts.push(Part::Text(text.clone()));
                }
                for (call_index, call) in tool_calls.iter().enumerate() {
                    let occurrence = CallOccurrence {
                        assistant_seq: *seq,
                        call_index,
                    };
                    let arguments_json = if policy.collapse_write_arguments
                        && projection.is_some_and(|proj| proj.collapsed_write_seqs.contains(seq))
                        && is_write_args_tool(&call.tool)
                        && applied_occurrences.contains(&occurrence)
                    {
                        collapsed_write_arguments(&call.tool, &call.arguments)
                            .unwrap_or_else(|| sanitize_tool_arguments(&call.arguments))
                    } else {
                        sanitize_tool_arguments(&call.arguments)
                    };
                    parts.push(Part::ToolCall {
                        id: call.tool_call_id.to_string(),
                        name: call.tool.clone(),
                        arguments_json,
                    });
                }
                // Lượt chỉ có suy nghĩ (bị cắt trước khi trả lời) không gửi
                // lại: provider từ chối assistant message rỗng.
                if parts
                    .iter()
                    .any(|part| !matches!(part, Part::Reasoning { .. }))
                {
                    messages.push(Message {
                        role: Role::Assistant,
                        parts,
                    });
                }
            }
            Item::ToolResult {
                tool_call_id,
                tool,
                text,
                is_error,
                content_ref,
                ..
            } => {
                if projection.is_some_and(|proj| proj.dropped_seqs.contains(seq)) {
                    continue;
                }
                // Bỏ result mồ côi (lời gọi không còn trong phần đã render).
                if !rendered_call_ids.contains(tool_call_id.to_string().as_str()) {
                    continue;
                }
                let masked = projection.is_some_and(|proj| proj.masked_seqs.contains(seq));
                let mut content = if masked {
                    let arguments = projection
                        .and_then(|proj| proj.call_arguments.get(tool_call_id.to_string().as_str()))
                        .map_or("", String::as_str);
                    summarize_tool_result(tool, arguments, text, *is_error, content_ref.as_ref())
                } else {
                    text.clone()
                };
                if policy.dedupe_unchanged_reads && !masked && !*is_error && tool == "read_file" {
                    let path = pairs
                        .get(seq)
                        .map(|(_, call)| call.arguments.as_str())
                        .and_then(read_file_path);
                    if let Some(path) = path {
                        if rendered_reads
                            .get(&path)
                            .is_some_and(|earlier| earlier == text)
                        {
                            content = format!(
                                "[read_file {path} unchanged: identical to earlier result ({} bytes); use that content]",
                                text.len()
                            );
                        } else {
                            rendered_reads.insert(path, text.clone());
                        }
                    }
                }
                messages.push(Message {
                    role: Role::Tool,
                    parts: vec![Part::ToolResult {
                        tool_call_id: tool_call_id.to_string(),
                        content,
                        is_error: *is_error,
                    }],
                });
            }
            Item::Note { text, .. } => messages.push(Message {
                role: Role::User,
                parts: vec![Part::Text(render_note(text, policy.max_note_bytes))],
            }),
            Item::Compaction { .. } | Item::Error { .. } => {}
        }
    }
    messages
}

fn sanitize_tool_arguments(raw: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(value) if value.is_object() => raw.to_string(),
        _ => "{}".to_string(),
    }
}

/// CT2: các tool ghi có arguments bị thu gọn sau khi áp dụng thành công.
fn is_write_args_tool(tool: &str) -> bool {
    matches!(tool, "write_file" | "apply_patch" | "edit")
}

/// CT2: marker JSON một dòng thay cho arguments của lời gọi ghi đã áp dụng.
/// `None` khi arguments không phải JSON object hợp lệ (giữ `sanitize_tool_arguments`).
fn collapsed_write_arguments(tool: &str, raw: &str) -> Option<String> {
    use sha2::Digest;
    let value = serde_json::from_str::<serde_json::Value>(raw).ok()?;
    if !value.is_object() {
        return None;
    }
    let paths: Vec<String> = if tool == "apply_patch" {
        value
            .get("patch")
            .and_then(serde_json::Value::as_str)
            .map(|patch| {
                patch
                    .lines()
                    .filter_map(|line| {
                        [
                            "*** Add File: ",
                            "*** Update File: ",
                            "*** Delete File: ",
                            "*** Move to: ",
                        ]
                        .into_iter()
                        .find_map(|prefix| line.strip_prefix(prefix))
                        .map(|path| path.trim().to_string())
                    })
                    .collect()
            })
            .unwrap_or_default()
    } else {
        value
            .get("path")
            .and_then(serde_json::Value::as_str)
            .filter(|path| !path.is_empty())
            .map(|path| vec![path.to_string()])
            .unwrap_or_default()
    };
    let mut sha = String::with_capacity(64);
    for byte in sha2::Sha256::digest(raw.as_bytes()) {
        use std::fmt::Write as _;
        let _ = write!(sha, "{byte:02x}");
    }
    let tool_json = serde_json::to_string(tool).ok()?;
    let paths_json = serde_json::to_string(&paths).ok()?;
    Some(format!(
        "{{\"_collapsed\":\"write_args\",\"tool\":{tool_json},\"paths\":{paths_json},\"sha256\":\"{sha}\",\"bytes\":{},\"hint\":\"arguments collapsed after successful apply; re-read with read_file or read_artifact if needed\"}}",
        raw.len()
    ))
}

/// CT2: `path` trong arguments của lời gọi `read_file`.
fn read_file_path(arguments: &str) -> Option<String> {
    let value = serde_json::from_str::<serde_json::Value>(arguments).ok()?;
    value
        .get("path")
        .and_then(serde_json::Value::as_str)
        .filter(|path| !path.is_empty())
        .map(str::to_string)
}

/// Ngưỡng của policy đã resolve; chính sách thô (chưa resolve số) rơi về mặc
/// định autonomous cùng profile.
pub(crate) fn policy_thresholds(policy: &ContextPolicy) -> Thresholds {
    Thresholds {
        prepare: policy.prepare.unwrap_or(AUTONOMOUS_PREPARE_TOKENS),
        compact: policy.compact.unwrap_or(AUTONOMOUS_COMPACT_TOKENS),
        hard: policy.hard.unwrap_or(AUTONOMOUS_HARD_TOKENS),
    }
}

/// CT3b: rút mô tả tool xuống tối đa `max_chars` ký tự (cộng `" …"` khi phải
/// cắt, ưu tiên ranh giới câu/từ). Dưới trần trả nguyên văn từng byte.
#[must_use]
pub fn compact_tool_description(description: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if description.chars().count() <= max_chars {
        return description.to_string();
    }
    let chars: Vec<char> = description.chars().collect();
    let head = &chars[..max_chars];
    let half = max_chars / 2;
    // Ưu tiên ranh giới câu gần cuối nhất trong nửa sau; giữ dấu kết câu,
    // bỏ dấu cách theo sau.
    for index in (half..max_chars.saturating_sub(1)).rev() {
        if matches!(head[index], '.' | '!' | '?' | ';') && head[index + 1] == ' ' {
            return chars[..=index].iter().collect();
        }
    }
    let end = (half..max_chars)
        .rev()
        .find(|&index| head[index] == ' ')
        .unwrap_or(max_chars);
    let mut out: String = chars[..end].iter().collect();
    out.push_str(" …");
    out
}

/// Serialized size of tool specs in bytes (name + description + JSON schema),
/// used both as part of the fixed request overhead and by [`measure_request`].
#[must_use]
pub fn tool_specs_bytes(tools: &[windagent_gateway::ToolSpec]) -> u64 {
    tools
        .iter()
        .map(|tool| {
            let parameters = serde_json::to_string(&tool.parameters)
                .map(|serialized| serialized.len())
                .unwrap_or(0);
            tool.name.len() + tool.description.len() + parameters
        })
        .sum::<usize>() as u64
}

/// Các khoá cố định của `ContextBreakdown::components`, luôn có mặt kể cả 0 byte.
const BREAKDOWN_SYSTEM_KEYS: [&str; 9] = [
    "system_core",
    "workspace_instructions",
    "company_context",
    "memory",
    "skills_catalog",
    "mode_instructions",
    "repo_map",
    "model_adaptation",
    "compaction_summary",
];
const BREAKDOWN_MESSAGE_KEYS: [&str; 7] = [
    "user_text",
    "assistant_text",
    "reasoning",
    "tool_call_arguments",
    "tool_results",
    "images",
    "other",
];

/// Đo cơ cấu request thực đã gửi (CT0.1): byte và token ước lượng theo từng
/// thành phần, theo tên tool; chỉ số đếm và tên, không chứa nội dung message.
///
/// Bất biến: `sum(components.bytes) == total_bytes == request.system.len() +
/// tool_specs_bytes(tools) + tổng byte các Part`, và `total_tokens ==
/// estimate_tokens(total_bytes)`. Khi có `snapshot`, phần system vượt quá
/// `snapshot.compose()` (tóm tắt nén, pinned trong system) tính vào
/// `compaction_summary`; không có snapshot thì toàn bộ system vào `system_core`.
#[must_use]
pub fn measure_request(
    request: &ModelRequest,
    turn_id: &TurnId,
    snapshot: Option<&crate::prompt::PromptSnapshot>,
    masked_results: u64,
) -> ContextBreakdown {
    use std::collections::{BTreeMap, HashMap};

    let mut bytes_by_key: BTreeMap<String, u64> = BREAKDOWN_SYSTEM_KEYS
        .into_iter()
        .chain(BREAKDOWN_MESSAGE_KEYS)
        .chain(["tools"])
        .map(|name| (name.to_string(), 0u64))
        .collect();
    let mut add = |key: &str, bytes: u64| {
        *bytes_by_key.entry(key.to_string()).or_insert(0) += bytes;
    };

    let system_bytes = request.system.len() as u64;
    if let Some(snapshot) = snapshot {
        let snapshot_components = snapshot.component_bytes();
        let composed_len: u64 = snapshot_components.values().sum();
        if system_bytes >= composed_len {
            for (name, bytes) in snapshot_components {
                add(&name, bytes);
            }
            add("compaction_summary", system_bytes - composed_len);
        } else {
            // Snapshot không phải tiền tố của request (không xảy ra trên đường
            // loop): quy toàn bộ system vào system_core để bất biến tổng giữ.
            add("system_core", system_bytes);
        }
    } else {
        add("system_core", system_bytes);
    }
    add("tools", tool_specs_bytes(&request.tools));

    // Queues per call id: a provider can omit ids so `call-0` repeats across
    // steps; a tool result belongs to the nearest preceding unmatched call
    // with that id, in request order.
    let mut call_names: HashMap<&str, std::collections::VecDeque<&str>> = HashMap::new();
    let mut tool_arguments: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    let mut tool_results: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    for message in &request.messages {
        for part in &message.parts {
            let bytes = part_bytes(part);
            let key = match part {
                Part::Text(_) => match message.role {
                    Role::User => "user_text",
                    Role::Assistant => "assistant_text",
                    Role::Tool => "other",
                },
                Part::Reasoning { .. } => "reasoning",
                Part::ToolCall { id, name, .. } => {
                    call_names
                        .entry(id.as_str())
                        .or_default()
                        .push_back(name.as_str());
                    let entry = tool_arguments.entry(name.clone()).or_insert((0, 0));
                    entry.0 += 1;
                    entry.1 = entry.1.saturating_add(bytes);
                    "tool_call_arguments"
                }
                Part::ToolResult { tool_call_id, .. } => {
                    let name = call_names
                        .get_mut(tool_call_id.as_str())
                        .and_then(|queue| queue.pop_front())
                        .unwrap_or("unknown")
                        .to_string();
                    let entry = tool_results.entry(name).or_insert((0, 0));
                    entry.0 += 1;
                    entry.1 = entry.1.saturating_add(bytes);
                    "tool_results"
                }
                // Ảnh không đi vào context (render_messages bỏ qua) và
                // projected_messages_bytes tính 0; giữ 0 để hai phép đo khớp.
                Part::Image { .. } => "images",
            };
            add(key, bytes);
        }
    }

    let components: BTreeMap<String, ContextMeasure> = bytes_by_key
        .into_iter()
        .map(|(name, bytes)| {
            (
                name,
                ContextMeasure {
                    bytes,
                    tokens: estimate_tokens(bytes),
                },
            )
        })
        .collect();
    let total_bytes: u64 = components.values().map(|measure| measure.bytes).sum();
    let total_tokens = estimate_tokens(total_bytes);
    let tool_measures = |map: BTreeMap<String, (u64, u64)>| -> BTreeMap<String, ToolMeasure> {
        map.into_iter()
            .map(|(name, (count, bytes))| {
                (
                    name,
                    ToolMeasure {
                        count,
                        bytes,
                        tokens: estimate_tokens(bytes),
                    },
                )
            })
            .collect()
    };
    ContextBreakdown {
        call_id: request.call_id.clone(),
        turn_id: turn_id.clone(),
        total_bytes,
        total_tokens,
        components,
        tool_arguments: tool_measures(tool_arguments),
        tool_results: tool_measures(tool_results),
        masked_results,
    }
}

/// Byte của một `Part` như nó chiếm trong request (CT0.1): dùng chung cho
/// `measure_request` và `projected_messages_bytes`. Ảnh tính 0 vì
/// `render_messages` không đưa ảnh vào context.
fn part_bytes(part: &Part) -> u64 {
    match part {
        Part::Text(text) | Part::Reasoning { text, .. } => text.len() as u64,
        Part::ToolCall {
            name,
            arguments_json,
            ..
        } => (name.len() + arguments_json.len()) as u64,
        Part::ToolResult { content, .. } => content.len() as u64,
        Part::Image { .. } => 0,
    }
}

/// Byte của các phần message đã render (để reset ước lượng theo projected
/// bytes sau nén, M4 P1.2).
#[must_use]
pub fn projected_messages_bytes(messages: &[Message]) -> u64 {
    let mut total = 0u64;
    for message in messages {
        for part in &message.parts {
            total = total.saturating_add(part_bytes(part));
        }
    }
    total
}

/// Đích nhắm một dòng của một tool result đã che, suy từ arguments của lời
/// gọi: path cho read/edit, lệnh cho run_*, pattern cho grep/glob.
fn masked_target(tool: &str, arguments: &str) -> String {
    let Ok(args) = serde_json::from_str::<serde_json::Value>(arguments) else {
        return String::new();
    };
    let field = |key: &str| args.get(key).and_then(serde_json::Value::as_str);
    let target = match tool {
        "read_file" => {
            let path = field("path").unwrap_or_default();
            match (args.get("start_line"), args.get("max_lines")) {
                (Some(start), Some(count)) => {
                    let start = start.as_u64().unwrap_or(1);
                    let count = count.as_u64().unwrap_or(0);
                    format!(
                        "{path}:{}-{}",
                        start,
                        start.saturating_add(count).saturating_sub(1)
                    )
                }
                (Some(start), None) => format!("{path}:{}", start.as_u64().unwrap_or(1)),
                _ => path.to_string(),
            }
        }
        "read_many" => args
            .get("paths")
            .and_then(serde_json::Value::as_array)
            .map(|paths| {
                paths
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default(),
        "grep" => {
            let pattern = field("pattern").unwrap_or_default();
            match field("path") {
                Some(path) if !path.is_empty() => format!("`{pattern}` in {path}"),
                _ => format!("`{pattern}`"),
            }
        }
        "glob" => field("pattern").unwrap_or_default().to_string(),
        "run_command" | "run_tests" | "run_probe" | "candidate_select" => field("command")
            .or_else(|| field("cmd"))
            .unwrap_or_default()
            .to_string(),
        "edit" | "write_file" | "list_dir" => field("path").unwrap_or_default().to_string(),
        "spawn_agent" => field("prompt")
            .map(|prompt| format!("subagent: {prompt}"))
            .unwrap_or_else(|| "subagent".to_string()),
        _ => field("path").unwrap_or_default().to_string(),
    };
    one_line(&target, 120)
}

fn one_line(text: &str, max_chars: usize) -> String {
    let flattened: String = text
        .chars()
        .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
        .collect();
    let trimmed = flattened.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn comma_num(value: usize) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Dòng tóm tắt một dòng (≤ ~300 ký tự) thay cho tool result đã che (M4
/// P1.2): nêu tool, đích, exit code khi có, số byte đã lược và đường lấy lại
/// (`ref=<hash>` + `read_artifact` khi có CAS ref; nếu không thì re-read /
/// re-run). Với lệnh chạy, phần thân giữ dòng trạng thái (`exit code: N`)
/// và 5 dòng cuối; với `spawn_agent`, giữ 400 ký tự đầu (verdict đứng đầu).
#[must_use]
pub fn summarize_tool_result(
    tool: &str,
    arguments: &str,
    text: &str,
    is_error: bool,
    content_ref: Option<&ContentRef>,
) -> String {
    let target = masked_target(tool, arguments);
    let exit = crate::verification::parse_exit_code(text);
    let exit_part = match exit {
        Some(code) => format!(" exit {code}"),
        None if is_error => " error".to_string(),
        None => String::new(),
    };
    let target_part = if target.is_empty() {
        String::new()
    } else if matches!(tool, "run_command" | "run_tests" | "run_probe") {
        format!(" `{target}`")
    } else {
        format!(" {target}")
    };
    let body = if matches!(
        tool,
        "run_command" | "run_tests" | "run_probe" | "candidate_select"
    ) {
        let lines: Vec<&str> = text.lines().collect();
        if lines.is_empty() {
            String::new()
        } else {
            let status = lines
                .iter()
                .find(|line| line.trim_start().starts_with("exit code:"))
                .copied()
                .unwrap_or(lines[0])
                .trim()
                .to_string();
            let tail_start = lines.len().saturating_sub(5);
            let tail = lines[tail_start..].join("\n");
            if tail.starts_with(&status) || tail.starts_with(status.trim()) {
                tail
            } else if tail.is_empty() {
                status
            } else {
                format!("{status}\n{tail}")
            }
        }
    } else if tool == "spawn_agent" {
        text.chars().take(400).collect()
    } else {
        String::new()
    };
    let omitted = text.len().saturating_sub(body.len());
    let recovery = match content_ref {
        Some(reference) if matches!(tool, "read_file" | "read_many") => {
            format!("re-read the range or read_artifact ref={reference}")
        }
        Some(reference) => format!("full output: read_artifact ref={reference}"),
        None => match tool {
            "read_file" | "read_many" => "re-read the range".to_string(),
            "grep" | "glob" | "list_dir" | "lsp" | "search_symbol" | "code_graph" => {
                "re-run with path/context to narrow".to_string()
            }
            "run_command" | "run_tests" | "run_probe" | "candidate_select" => {
                "re-run the command".to_string()
            }
            _ => "re-run the tool".to_string(),
        },
    };
    let line = format!(
        "[masked: {tool}{target_part}{exit_part}; {} B omitted; {recovery}]",
        comma_num(omitted)
    );
    if body.is_empty() {
        line
    } else {
        format!("{line}\n{body}")
    }
}

/// Tập seq các tool result được giữ nguyên văn (M4 P1.2, quyết định overlap):
/// `keep_recent` kết quả cuối, mọi kết quả sau lần sửa thành công cuối, kết
/// quả mới nhất cho mỗi read path, kết quả xanh của verification cuối, kết
/// quả lỗi cuối, result của `todo_write` mới nhất và của `request_review`
/// mới nhất. Note và task đầu phiên không bao giờ bị che (chúng không phải
/// tool result).
fn protected_result_seqs(
    items: &[(u64, Item)],
    keep_recent: u64,
) -> std::collections::BTreeSet<u64> {
    use std::collections::{BTreeSet, HashMap};
    let mut protected: BTreeSet<u64> = BTreeSet::new();
    let mut call_args: HashMap<String, (String, String)> = HashMap::new();
    let mut results: Vec<(u64, String, String, bool)> = Vec::new();
    for (seq, item) in items {
        match item {
            Item::AssistantMessage { tool_calls, .. } => {
                for call in tool_calls {
                    call_args.insert(
                        call.tool_call_id.to_string(),
                        (call.tool.clone(), call.arguments.clone()),
                    );
                }
            }
            Item::ToolResult {
                tool_call_id,
                tool,
                is_error,
                ..
            } => results.push((*seq, tool_call_id.to_string(), tool.clone(), *is_error)),
            _ => {}
        }
    }
    for (seq, _, _, _) in results
        .iter()
        .rev()
        .take(usize::try_from(keep_recent).unwrap_or(usize::MAX))
    {
        protected.insert(*seq);
    }
    if let Some(last_edit) = session_edited_paths(items)
        .iter()
        .map(|(_, seq)| *seq)
        .max()
    {
        for (seq, _, _, _) in &results {
            if *seq > last_edit {
                protected.insert(*seq);
            }
        }
    }
    // Kết quả mới nhất cho mỗi read path: các lần đọc cũ hơn của cùng một
    // path đã bị thay thế.
    let mut newest_per_path: HashMap<String, u64> = HashMap::new();
    for (seq, call_id, tool, _) in &results {
        let Some((_, arguments)) = call_args.get(call_id) else {
            continue;
        };
        let Ok(args) = serde_json::from_str::<serde_json::Value>(arguments) else {
            continue;
        };
        let field = |key: &str| args.get(key).and_then(serde_json::Value::as_str);
        let keys: Vec<String> = match tool.as_str() {
            "read_file" | "list_dir" => field("path")
                .map(|path| path.to_string())
                .into_iter()
                .collect(),
            "read_many" => args
                .get("paths")
                .and_then(serde_json::Value::as_array)
                .map(|paths| {
                    paths
                        .iter()
                        .filter_map(serde_json::Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default(),
            "grep" => field("path")
                .map(|path| format!("grep:{path}"))
                .into_iter()
                .collect(),
            "glob" => field("pattern")
                .map(|pattern| format!("glob:{pattern}"))
                .into_iter()
                .collect(),
            _ => Vec::new(),
        };
        for key in keys {
            newest_per_path.insert(key, *seq);
        }
    }
    protected.extend(newest_per_path.into_values());
    if let Some(green_seq) = session_verification_entries(items)
        .iter()
        .filter(|entry| entry.is_green())
        .map(|entry| entry.seq)
        .max()
    {
        protected.insert(green_seq);
    }
    if let Some((seq, _, _, _)) = results.iter().rev().find(|(_, _, _, is_error)| *is_error) {
        protected.insert(*seq);
    }
    for wanted in ["todo_write", "request_review"] {
        let latest_call = items.iter().rev().find_map(|(_, item)| {
            let Item::AssistantMessage { tool_calls, .. } = item else {
                return None;
            };
            tool_calls
                .iter()
                .rev()
                .find(|call| call.tool == wanted)
                .map(|call| call.tool_call_id.to_string())
        });
        if let Some(call_id) = latest_call
            && let Some((seq, _, _, _)) = results.iter().find(|(_, id, _, _)| *id == call_id)
        {
            protected.insert(*seq);
        }
    }
    protected
}

/// Các lượt đứng trước hai lượt gần nhất trong `items` (reasoning của chúng
/// bị che ở L1 khi `reasoning_from_l1` bật, ngược lại L2).
fn turns_before_last_two(items: &[(u64, Item)]) -> std::collections::BTreeSet<TurnId> {
    let mut turns: Vec<TurnId> = Vec::new();
    for (_, item) in items {
        if turns.last() != Some(item.turn_id()) {
            turns.push(item.turn_id().clone());
        }
    }
    let keep_from = turns.len().saturating_sub(2);
    turns[..keep_from].iter().cloned().collect()
}

/// Byte ước lượng của phần nhìn thấy được (sau compaction, gồm pinned task).
fn visible_item_bytes(
    workspace: &Workspace,
    items: &[(u64, Item)],
    compaction: Option<&CompactionRecord>,
    policy: &ContextPolicy,
) -> u64 {
    let pinned_task_seq = pinned_task_item(items).map(|(seq, _)| seq);
    items
        .iter()
        .filter(|(seq, item)| {
            !matches!(item, Item::Compaction { .. })
                && (!compaction.is_some_and(|record| *seq <= record.covers_until_seq)
                    || Some(*seq) == pinned_task_seq)
        })
        .map(|(_, item)| item.context_bytes_with_workspace(workspace, policy))
        .sum()
}

/// Bản chiếu của [`build_messages`] cho profile autonomous (M4 P1.2):
/// L1 che các tool result cũ ngoài tập bảo vệ, L2 thêm reasoning cũ (hoặc L1
/// khi `reasoning_from_l1` bật), L3 rơi cả cặp cũ nhất cho tới khi vừa ngân
/// sách cứng. Profile interactive trả về [`build_messages`] nguyên vẹn từng
/// byte, trừ khi bật CT2 `interactive_masking` với `keep_recent_results > 0`
/// và `mask_tranche_bytes > 0` — khi đó áp cùng logic chiếu nhưng không thêm
/// hậu tố pinned/marker của autonomous.
///
/// Tính lại mức/tập che theo tranche: chỉ khi bắt đầu lượt mới, khi đã đạt
/// `prepare` và phần nhìn thấy tăng ít nhất `mask_tranche_bytes` so với
/// tranche gần nhất, hoặc khi bị buộc qua `hard`. Trong một tranche, tập đã
/// che không bao giờ thu hẹp (không gỡ che giữa chừng). Cuối history thêm
/// khối pinned (CT-7: đứng đầu tiên của hậu tố ephemeral) kèm dòng marker
/// số lượng đã che khi có.
pub fn build_messages_projected(
    workspace: &Workspace,
    items: &[(u64, Item)],
    compaction: Option<&CompactionRecord>,
    policy: &ContextPolicy,
    state: &mut ProjectionState,
    estimated_tokens: u64,
    current_turn: &TurnId,
) -> Vec<Message> {
    use std::collections::{BTreeSet, HashMap, HashSet};
    let autonomous = policy.profile == ContextProfile::Autonomous;
    // Interactive mặc định `mask_tranche_bytes = 0`; nếu vẫn vào projection
    // thì `.max(1)` biến mỗi byte mới thành tranche, đổi mask mỗi bước và phá
    // cache — nên chỉ bật khi tranche > 0.
    let interactive_projected = policy.profile == ContextProfile::Interactive
        && policy.interactive_masking
        && policy.keep_recent_results > 0
        && policy.mask_tranche_bytes > 0;
    if !autonomous && !interactive_projected {
        return render_messages(workspace, items, compaction, None, policy);
    }
    let thresholds = policy_thresholds(policy);
    let approx_bytes = visible_item_bytes(workspace, items, compaction, policy);
    let new_turn = state.turn_id.as_ref() != Some(current_turn);
    let tranche_due = estimated_tokens >= thresholds.prepare
        && approx_bytes.saturating_sub(state.tranche_bytes) >= policy.mask_tranche_bytes.max(1);
    let first_crossing = state.level == ProjectionLevel::Full
        && state.masked_seqs.is_empty()
        && estimated_tokens >= thresholds.prepare;
    let forced_l3 = state.level == ProjectionLevel::L3 && state.turn_id.is_none();
    let recompute = new_turn
        || tranche_due
        || first_crossing
        || forced_l3
        || (estimated_tokens >= thresholds.hard && state.level != ProjectionLevel::L3);
    if recompute {
        let desired = if estimated_tokens >= thresholds.hard {
            ProjectionLevel::L3
        } else if estimated_tokens >= thresholds.compact {
            ProjectionLevel::L2
        } else if estimated_tokens >= thresholds.prepare {
            ProjectionLevel::L1
        } else {
            ProjectionLevel::Full
        };
        state.level = state.level.max(desired);
        state.turn_id = Some(current_turn.clone());
        state.tranche_bytes = approx_bytes;
        if state.level != ProjectionLevel::Full
            && (desired != ProjectionLevel::Full || state.level == ProjectionLevel::L3)
        {
            let protected = protected_result_seqs(items, policy.keep_recent_results);
            let covers = compaction.map_or(0, |record| record.covers_until_seq);
            for (seq, item) in items {
                let Item::ToolResult { text, .. } = item else {
                    continue;
                };
                if *seq <= covers || protected.contains(seq) || state.masked_seqs.contains(seq) {
                    continue;
                }
                if text.len() >= MIN_MASK_BYTES {
                    state.masked_seqs.insert(*seq);
                }
            }
            state.masked_bytes = state
                .masked_seqs
                .iter()
                .filter_map(|seq| items.iter().find(|(candidate, _)| candidate == seq))
                .map(|(_, item)| item.context_bytes_with_workspace(workspace, policy))
                .sum();
            if state.level == ProjectionLevel::L3 {
                // Rơi cả cặp cũ nhất trước (assistant không có text + mọi
                // result của nó đều không được bảo vệ), cho tới khi ước lượng
                // token của request vừa ngân sách cứng.
                let mut current_tokens = estimated_tokens;
                let result_seqs: HashMap<String, u64> = items
                    .iter()
                    .filter_map(|(seq, item)| match item {
                        Item::ToolResult { tool_call_id, .. } => {
                            Some((tool_call_id.to_string(), *seq))
                        }
                        _ => None,
                    })
                    .collect();
                for (seq, item) in items {
                    if current_tokens <= thresholds.hard {
                        break;
                    }
                    let Item::AssistantMessage {
                        text: assistant_text,
                        tool_calls,
                        ..
                    } = item
                    else {
                        continue;
                    };
                    if !assistant_text.is_empty() || tool_calls.is_empty() {
                        continue;
                    }
                    let pair_results: Vec<u64> = tool_calls
                        .iter()
                        .filter_map(|call| {
                            result_seqs
                                .get(call.tool_call_id.to_string().as_str())
                                .copied()
                        })
                        .collect();
                    if pair_results.len() != tool_calls.len()
                        || pair_results
                            .iter()
                            .any(|result_seq| protected.contains(result_seq))
                    {
                        continue;
                    }
                    let pair_bytes = item.context_bytes_with_workspace(workspace, policy)
                        + pair_results
                            .iter()
                            .filter_map(|result_seq| {
                                items
                                    .iter()
                                    .find(|(candidate, _)| candidate == result_seq)
                                    .map(|(_, result_item)| {
                                        result_item.context_bytes_with_workspace(workspace, policy)
                                    })
                            })
                            .sum::<u64>();
                    state.dropped_seqs.insert(*seq);
                    state.dropped_seqs.extend(pair_results);
                    current_tokens = current_tokens
                        .saturating_sub(estimate_tokens_with(pair_bytes, policy.dense_estimate));
                }
            }
        }
        if policy.collapse_write_arguments {
            // CT2: chỉ thêm seq lời gọi ghi đã áp dụng ở history đã render;
            // tập đơn điệu, không gỡ thu gọn. Ghép result theo hàng đợi id để
            // id lặp giữa các bước không đánh dấu nhầm lời gọi chưa thành công.
            let covers = compaction.map_or(0, |record| record.covers_until_seq);
            let pairs = pair_tool_results(items, compaction, Some(&state.dropped_seqs));
            let mut applied: HashSet<CallOccurrence> = HashSet::new();
            for (seq, item) in items {
                if let Item::ToolResult {
                    is_error: false, ..
                } = item
                    && let Some((occurrence, _)) = pairs.get(seq)
                {
                    applied.insert(*occurrence);
                }
            }
            for (seq, item) in items {
                if *seq <= covers || state.dropped_seqs.contains(seq) {
                    continue;
                }
                let Item::AssistantMessage { tool_calls, .. } = item else {
                    continue;
                };
                if tool_calls.iter().enumerate().any(|(call_index, call)| {
                    is_write_args_tool(&call.tool)
                        && applied.contains(&CallOccurrence {
                            assistant_seq: *seq,
                            call_index,
                        })
                        && collapsed_write_arguments(&call.tool, &call.arguments).is_some()
                }) {
                    state.collapsed_write_seqs.insert(*seq);
                }
            }
        }
    }

    let call_arguments: HashMap<String, String> = items
        .iter()
        .flat_map(|(_, item)| match item {
            Item::AssistantMessage { tool_calls, .. } => tool_calls
                .iter()
                .map(|call| (call.tool_call_id.to_string(), call.arguments.clone()))
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        })
        .collect();
    let reasoning_rank = if policy.reasoning_from_l1 {
        ProjectionLevel::L1.rank()
    } else {
        ProjectionLevel::L2.rank()
    };
    let reasoning_masked_turns = if state.level.rank() >= reasoning_rank {
        turns_before_last_two(items)
    } else {
        BTreeSet::new()
    };
    let projection = RenderProjection {
        masked_seqs: &state.masked_seqs,
        dropped_seqs: &state.dropped_seqs,
        collapsed_write_seqs: &state.collapsed_write_seqs,
        reasoning_masked_turns,
        call_arguments,
    };
    let mut messages = render_messages(workspace, items, compaction, Some(&projection), policy);
    if !autonomous {
        return messages;
    }

    // Hậu tố ephemeral CT-7: pinned state trước (budget/final-step do loop
    // thêm sau). Chỉ render khi có nội dung để phiên nhỏ giữ nguyên vẹn.
    let mut pinned = pinned_state(items);
    // CT1: khi message task gốc vẫn hiển thị trong history (chưa bị
    // compaction phủ), bỏ `### Task` khỏi suffix pinned để không lặp lại.
    if policy.dedupe_pinned
        && let Some(task_seq) = pinned.task_seq
        && compaction.is_none_or(|record| task_seq > record.covers_until_seq)
    {
        pinned.task = None;
        pinned.task_seq = None;
    }
    let dropped_results = items
        .iter()
        .filter(|(seq, item)| {
            state.dropped_seqs.contains(seq) && matches!(item, Item::ToolResult { .. })
        })
        .count();
    let masked_count = state.masked_seqs.len() + dropped_results;
    let mut suffix = pinned.render_capped(PINNED_RENDER_MAX_CHARS_AUTONOMOUS);
    if !state.masked_seqs.is_empty() || !state.dropped_seqs.is_empty() {
        if !suffix.is_empty() {
            suffix.push('\n');
        }
        suffix.push_str(&format!(
            "Context: ~{}k est. tokens / compact at {}k; {} older tool results masked (monotonic); artifacts via read_artifact.",
            estimated_tokens / 1_000,
            thresholds.compact / 1_000,
            masked_count
        ));
    }
    if !suffix.is_empty() {
        messages.push(Message {
            role: Role::User,
            parts: vec![Part::Text(suffix)],
        });
    }
    messages
}

/// Cắt head+tail `text` trong ngân sách `max_bytes` byte, chèn một marker do
/// caller cung cấp giữa hai đầu. Marker nhận số byte bị lược thật; độ dài
/// marker được chừa chỗ theo số byte tối đa nên kết quả không vượt `max_bytes`
/// (trừ khi `max_bytes` không đủ chỗ cho riêng marker, khi đó cắt cứng).
pub(crate) fn cap_head_tail_bytes(
    text: &str,
    max_bytes: usize,
    marker: impl Fn(usize) -> String,
) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let reserved = marker(text.len());
    let overhead = reserved.len().saturating_add(2);
    if max_bytes <= overhead {
        return crate::tools::truncate_bytes(text, max_bytes).0;
    }
    let budget = max_bytes - overhead;
    let head_budget = budget / 2;
    let tail_budget = budget - head_budget;
    let mut head_end = head_budget.min(text.len());
    while head_end > 0 && !text.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = text.len().saturating_sub(tail_budget);
    while tail_start < text.len() && !text.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    if tail_start < head_end {
        tail_start = head_end;
    }
    let omitted = tail_start - head_end;
    let actual = marker(omitted);
    format!("{}\n{actual}\n{}", &text[..head_end], &text[tail_start..])
}

fn cap_note_text(text: &str, max_note_bytes: u64) -> String {
    let max = usize::try_from(max_note_bytes).unwrap_or(usize::MAX);
    if max > 0 && text.len() > max {
        cap_head_tail_bytes(text, max, |omitted| {
            format!("[ghi chú đã lược bớt {omitted} byte; bản đầy đủ còn trong lịch sử phiên]")
        })
    } else {
        text.to_string()
    }
}

fn render_note(text: &str, max_note_bytes: u64) -> String {
    format!("[ghi chú hệ thống] {}", cap_note_text(text, max_note_bytes))
}

/// Độ dài byte của message `render_note` sinh ra (prefix + text đã cap): dùng
/// chung cho hạch toán context để Note lớn không bị tính full text.
pub(crate) fn render_note_len(text: &str, max_note_bytes: u64) -> usize {
    "[ghi chú hệ thống] ".len() + cap_note_text(text, max_note_bytes).len()
}

/// Tách phần đọc tệp khỏi bước render để cả `render_file` và ước lượng byte
/// (`rendered_file_len`) dùng cùng một nguồn.
fn read_file_text_or_placeholder(
    workspace: &Workspace,
    path: &str,
    range: Option<windagent_protocol::v3::LineRange>,
) -> Result<String, String> {
    let resolved = match paths::resolve(workspace, path, None) {
        Ok(resolved) => resolved,
        Err(error) => return Err(format!("[không đọc được tệp {path}: {error}]")),
    };
    let result = match range {
        Some(range) => read_text_range(
            workspace,
            &resolved,
            Some(range.start_line.get()),
            Some(
                range
                    .end_line
                    .get()
                    .saturating_sub(range.start_line.get())
                    .saturating_add(1),
            ),
        ),
        None => read_text(workspace, &resolved),
    };
    match result {
        Ok(ReadResult::Text(read)) => Ok(read.text),
        Ok(ReadResult::Binary(_)) => Err(format!("[tệp nhị phân {path}]")),
        Err(error) => Err(format!("[không đọc được tệp {path}: {error}]")),
    }
}

fn file_wrapper_open(path: &str) -> String {
    format!(
        "<untrusted source=\"user:file\" path=\"{}\">\n",
        path.replace('"', "&quot;")
    )
}

const FILE_WRAPPER_CLOSE: &str = "\n</untrusted>";

fn file_attachment_marker(path: &str, total: usize, hash: Option<&str>, next_line: u64) -> String {
    let path_json = serde_json::to_string(path)
        .unwrap_or_else(|_| format!("\"{}\"", path.replace('"', "\\\"")));
    let mut parts = vec![format!("tổng {total} byte")];
    if let Some(hash) = hash {
        parts.push(format!("ref={hash}"));
        parts.push(format!("đọc đầy đủ: read_artifact {{\"ref\":\"{hash}\"}}"));
    }
    parts.push(format!(
        "đọc tiếp theo dòng: read_file {{\"path\":{path_json},\"start_line\":{next_line},\"max_lines\":200}}"
    ));
    crate::tools::escape_untrusted_close(&format!(
        "[... đính kèm đã lược bớt: {} ...]",
        parts.join("; ")
    ))
}

/// `cap_file_rendered` — phần cắt file đính kèm theo trần byte. Luôn giữ
/// nguyên cặp `<untrusted>...</untrusted>` và marker gợi ý `read_artifact` +
/// `read_file`; nếu `max_bytes` nhỏ hơn sàn tối thiểu (wrapper + marker đầy
/// đủ + 2 newline) thì trần được kẹp lên đúng sàn đó (output có thể dài hơn
/// `max_bytes` đã cấu hình) thay vì mất hint hoặc vỡ wrapper.
#[allow(clippy::too_many_arguments)]
fn cap_file_rendered(
    open: &str,
    close: &str,
    escaped: &str,
    path: &str,
    range: Option<windagent_protocol::v3::LineRange>,
    total: usize,
    hash: Option<&str>,
    max_bytes: usize,
) -> String {
    let base_line = range.map_or(1, |range| range.start_line.get());
    let max_line = base_line
        .saturating_add(u64::try_from(escaped.matches('\n').count()).unwrap_or(u64::MAX))
        .saturating_add(1);
    let reserved = file_attachment_marker(path, total, hash, max_line);
    // Sàn tối thiểu: wrapper + marker đầy đủ (hash + read_artifact + read_file)
    // + hai newline quanh marker. Trần cấu hình nhỏ hơn sàn bị kẹp lên sàn
    // để không mất hint đọc lại và không vỡ cặp <untrusted>...</untrusted>.
    let floor = open.len() + close.len() + reserved.len() + 2;
    let effective_max = max_bytes.max(floor);
    let overhead = open.len() + close.len() + reserved.len() + 2;
    let budget = effective_max.saturating_sub(overhead);
    let head_budget = budget / 2;
    let tail_budget = budget - head_budget;
    let mut head_end = head_budget.min(escaped.len());
    while head_end > 0 && !escaped.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = escaped.len().saturating_sub(tail_budget);
    while tail_start < escaped.len() && !escaped.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    if tail_start < head_end {
        tail_start = head_end;
    }
    let head = &escaped[..head_end];
    let tail = &escaped[tail_start..];
    let next_line =
        base_line.saturating_add(u64::try_from(head.matches('\n').count()).unwrap_or(u64::MAX));
    let marker = file_attachment_marker(path, total, hash, next_line);
    format!("{open}{head}\n{marker}\n{tail}{close}")
}

fn render_file_text(
    workspace: &Workspace,
    path: &str,
    range: Option<windagent_protocol::v3::LineRange>,
    raw_text: &str,
    max_attachment_bytes: u64,
) -> String {
    let open = file_wrapper_open(path);
    let escaped = crate::tools::escape_untrusted_close(raw_text);
    let rendered = format!("{open}{escaped}{FILE_WRAPPER_CLOSE}");
    let max = usize::try_from(max_attachment_bytes).unwrap_or(usize::MAX);
    if max == 0 || rendered.len() <= max {
        return rendered;
    }
    let hash = workspace
        .objects()
        .put_bytes(rendered.as_bytes())
        .ok()
        .map(|hash| hash.as_str().to_string());
    cap_file_rendered(
        &open,
        FILE_WRAPPER_CLOSE,
        &escaped,
        path,
        range,
        rendered.len(),
        hash.as_deref(),
        max,
    )
}

fn render_file(
    workspace: &Workspace,
    path: &str,
    range: Option<windagent_protocol::v3::LineRange>,
    max_attachment_bytes: u64,
) -> String {
    match read_file_text_or_placeholder(workspace, path, range) {
        Ok(raw_text) => render_file_text(workspace, path, range, &raw_text, max_attachment_bytes),
        Err(rendered) => rendered,
    }
}

/// Độ dài byte của nội dung `render_file` sẽ sinh ra (kể cả wrapper và trần
/// CT1), không ghi CAS: dùng cho ước lượng `context_bytes_with_workspace`.
pub(crate) fn rendered_file_len(
    workspace: &Workspace,
    path: &str,
    range: Option<windagent_protocol::v3::LineRange>,
    max_attachment_bytes: u64,
) -> usize {
    match read_file_text_or_placeholder(workspace, path, range) {
        Ok(raw_text) => {
            let open = file_wrapper_open(path);
            let escaped = crate::tools::escape_untrusted_close(&raw_text);
            let total = open.len() + escaped.len() + FILE_WRAPPER_CLOSE.len();
            let max = usize::try_from(max_attachment_bytes).unwrap_or(usize::MAX);
            if max == 0 || total <= max {
                total
            } else {
                // Hash thật luôn dài 64 ký tự hex nên marker dựng với hash giả
                // cùng độ dài cho kết quả đúng bằng độ dài thật.
                let dummy = "0".repeat(64);
                cap_file_rendered(
                    &open,
                    FILE_WRAPPER_CLOSE,
                    &escaped,
                    path,
                    range,
                    total,
                    Some(&dummy),
                    max,
                )
                .len()
            }
        }
        Err(rendered) => rendered.len(),
    }
}

/// Ordered extra segments appended to the system prompt via [`build_system`]
/// (TASK-G5-004, DES-G5-206, DES-G5-103, DES-G5-201).
///
/// Fixed order across all M3a phases:
/// 0. `company_context` — host-assembled company context block (bounded
///    reference data; the host's pack carries its own framing)
/// 1. `memory` — persistent user/workspace memory summary (filled by F7)
/// 2. `skills_catalog` — enabled skills catalog within token budget (filled by F4)
/// 3. `mode_instructions` — plan/spec mode instructions (filled by F3)
/// 4. `repo_map` — ranked signature repo map (M4 P1.3; autonomous-only: the
///    caller leaves it `None` outside `ContextProfile::Autonomous`, and
///    `repo_map_tokens = 0` there, so interactive output stays identical)
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemExtraSegments<'a> {
    pub company_context: Option<&'a str>,
    pub memory: Option<&'a str>,
    pub skills_catalog: Option<&'a str>,
    pub mode_instructions: Option<&'a str>,
    pub repo_map: Option<&'a str>,
}

/// Wraps host-composed prompt data whose content can originate from files or
/// tools (memory, skills catalog, repo map, workspace instructions) so the
/// model sees it as untrusted reference data.
#[must_use]
pub(crate) fn wrap_untrusted_segment(source: &str, text: &str) -> String {
    format!(
        "<untrusted source=\"{source}\">\n{}\n</untrusted>",
        crate::tools::escape_untrusted_close(text)
    )
}

/// Builds the `extra` string passed to [`build_system`] from ordered segments:
/// company context, then memory, then skills catalog, then mode instructions,
/// then repo map. Empty or whitespace-only segments are omitted.
#[must_use]
pub fn build_system_extra(segments: &SystemExtraSegments<'_>) -> String {
    let non_empty = |value: Option<&str>| {
        value
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
    };
    let parts: Vec<String> = [
        non_empty(segments.company_context),
        non_empty(segments.memory).map(|text| wrap_untrusted_segment("memory", &text)),
        non_empty(segments.skills_catalog)
            .map(|text| wrap_untrusted_segment("skills_catalog", &text)),
        non_empty(segments.mode_instructions),
        non_empty(segments.repo_map).map(|text| wrap_untrusted_segment("repo_map", &text)),
    ]
    .into_iter()
    .flatten()
    .collect();
    parts.join("\n\n")
}

/// Builds the system prompt including workspace instructions and the latest
/// compaction summary. When a compaction record exists, the pinned block
/// (Brief K) is appended right after the summary, regenerated from `items`
/// on every request — deterministic, so identical across steps while
/// nothing changed. Without a compaction record nothing is appended, so
/// short sessions keep the exact previous prompt (and its cache prefix).
/// Đây là đường interactive (và wrapper `Full`): byte-identical với hôm nay.
#[must_use]
pub fn build_system(
    workspace: &Workspace,
    items: &[(u64, Item)],
    compaction: Option<&CompactionRecord>,
    extra: &str,
) -> String {
    build_system_inner(workspace, items, compaction, extra, true)
}

/// Như [`build_system`] nhưng pinned state chỉ nằm trong system khi
/// `include_pinned` (M4 P1.2/CT-7): autonomous đặt `false` để pinned chuyển
/// xuống hậu tố ephemeral cuối request (xem `build_messages_projected`),
/// giữ nguyên tiền tố cache; interactive giữ `true` như hôm nay.
#[must_use]
pub fn build_system_with_pinned(
    workspace: &Workspace,
    items: &[(u64, Item)],
    compaction: Option<&CompactionRecord>,
    extra: &str,
    include_pinned: bool,
) -> String {
    build_system_inner(workspace, items, compaction, extra, include_pinned)
}

/// System theo profile đã resolve: autonomous không pin trong system,
/// interactive giữ nguyên hành vi cũ.
#[must_use]
pub fn build_system_projected(
    workspace: &Workspace,
    items: &[(u64, Item)],
    compaction: Option<&CompactionRecord>,
    extra: &str,
    policy: &ContextPolicy,
) -> String {
    build_system_inner(
        workspace,
        items,
        compaction,
        extra,
        policy.profile != ContextProfile::Autonomous,
    )
}

fn build_system_inner(
    workspace: &Workspace,
    items: &[(u64, Item)],
    compaction: Option<&CompactionRecord>,
    extra: &str,
    include_pinned: bool,
) -> String {
    let mut system = crate::prompt::compose_system(workspace);
    if !extra.is_empty() {
        system.push_str("\n\n");
        system.push_str(extra);
    }
    append_compaction_summary(&mut system, items, compaction, include_pinned);
    system
}

/// System prompt từ [`crate::prompt::PromptSnapshot`] của lượt (M4 P1.3):
/// phần snapshot (kèm ngân sách `system_budget_bytes` và footer lược đoạn)
/// được ghép bởi `PromptSnapshot::compose`; compaction summary và pinned
/// (khi `include_pinned`) nối sau như đường cũ. Snapshot không đổi trong
/// lượt nên tiền tố giữ nguyên byte qua mọi step.
#[must_use]
pub fn build_system_snapshot(
    snapshot: &crate::prompt::PromptSnapshot,
    items: &[(u64, Item)],
    compaction: Option<&CompactionRecord>,
    include_pinned: bool,
) -> String {
    let mut system = snapshot.compose();
    append_compaction_summary(&mut system, items, compaction, include_pinned);
    system
}

fn append_compaction_summary(
    system: &mut String,
    items: &[(u64, Item)],
    compaction: Option<&CompactionRecord>,
    include_pinned: bool,
) {
    if let Some(record) = compaction {
        system.push_str("\n\n## Tóm tắt hội thoại trước\n\n");
        system.push_str(&record.summary);
        if include_pinned {
            let pinned = pinned_state(items).render();
            if !pinned.is_empty() {
                system.push_str("\n\n");
                system.push_str(&pinned);
            }
        }
    }
}

/// Các heading bắt buộc của một bản tóm tắt vẻn vẹn (M4 P1.2; thứ tự cố
/// định, khớp `summary_instruction`).
pub const SUMMARY_HEADINGS: [&str; 8] = [
    "## Objective",
    "## Spec checklist",
    "## Decisions and constraints",
    "## Changed files",
    "## Verification ledger",
    "## Open hypotheses",
    "## Blockers",
    "## Next steps",
];

/// Chỉ thị tóm tắt gửi như user message cuối cùng của summary request dùng
/// lại tiền tố chính (M4 P1.2/A1 §3.5): system và history giữ nguyên của
/// request chính, chỉ thêm message này. Bao gồm sửa đổi của master plan:
/// giữ nguyên verdict review, các finding ID đang mở và checklist nguyên văn.
#[must_use]
pub fn summary_instruction() -> String {
    "Summarise the conversation above so a later continuation can resume this task \
     without re-reading it. Do not continue the task, do not solve anything, and \
     never invent a result.\n\n\
     Return exactly these headings, in this order:\n\n\
     ## Objective\n\
     The original task, keeping verbatim quotes from the user.\n\n\
     ## Spec checklist\n\
     One line per requirement: `- [x] item - evidence: <exact asserting command and exit code>` \
     for proven items, `- [ ] item - evidence: none` otherwise. Mark print-only probes \
     UNASSERTED. Copy the latest checklist rows verbatim.\n\n\
     ## Decisions and constraints\n\
     Decisions made and constraints that still bind, briefly.\n\n\
     ## Changed files\n\
     Every file edited in the session, committed or not, one per line.\n\n\
     ## Verification ledger\n\
     Every command run with its exit code and PASS/FAIL/MASKED; copy failing test \
     names and error strings exactly. A pipe through tail/head without pipefail is \
     MASKED, not PASS.\n\n\
     ## Open hypotheses\n\
     Interpretations still in doubt, each with the probe that would decide it.\n\n\
     ## Blockers\n\
     Exact error strings, copied verbatim.\n\n\
     ## Next steps\n\
     Concrete remaining steps; the first item is the very next action.\n\n\
     Rules: copy paths, commands, test names and error strings exactly; never invent \
     a passing check, file or test; a probe that only prints is not evidence; do not \
     mention the summary process. Preserve any `REVIEW rev=<n> verdict=<...>` marker, \
     its verdict and every open finding ID (`F1`, `F2`, ...) verbatim."
        .to_string()
}

/// Summary request tái dùng đúng tiền tố của request chính (M4 P1.2): cùng
/// `system`, cùng `messages` ở đầu, cộng một user message cuối chứa
/// `summary_instruction()`. `tools` rỗng và `ToolChoice::None` như đường cũ
/// (các test compaction hiện hữu dựa vào đó để phân biệt summary call).
#[must_use]
pub fn summary_request_on_prefix(
    call_id: CallId,
    model: ModelRef,
    system: String,
    messages: Vec<Message>,
    instruction: &str,
    background: bool,
) -> ModelRequest {
    let mut messages = messages;
    messages.push(Message {
        role: Role::User,
        parts: vec![Part::Text(instruction.to_string())],
    });
    ModelRequest {
        call_id,
        model,
        system,
        messages,
        tools: Vec::new(),
        tool_choice: ToolChoice::None,
        max_output_tokens: None,
        temperature: None,
        reasoning_effort: None,
        stop: Vec::new(),
        background,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    }
}

/// Bản tóm tắt hợp lệ khi không rỗng và chứa mọi heading bắt buộc theo đúng
/// thứ tự (M4 P1.2).
#[must_use]
pub fn summary_has_required_headings(summary: &str) -> bool {
    if summary.trim().is_empty() {
        return false;
    }
    let mut cursor = 0usize;
    for heading in SUMMARY_HEADINGS {
        match summary[cursor..].find(heading) {
            Some(offset) => cursor += offset + heading.len(),
            None => return false,
        }
    }
    true
}

/// Ngưỡng tối thiểu để luật tiến triển áp dụng: dưới ngưỡng này một bản
/// tóm tắt đúng heading luôn dài hơn nguồn nén của nó nên luật sẽ vô hiệu
/// hoá mọi lần nén lịch sử ngắn (shortcut: chỉ áp ở lịch sử đủ lớn).
const MIN_PROGRESS_BYTES: u64 = 8_192;

/// Tiến triển tối thiểu của compaction (M4 P1.2): sau nén không được vượt
/// quá 85% kích thước trước nén, trừ lịch sử quá nhỏ để đo lường có nghĩa.
#[must_use]
pub fn summary_progress_ok(summary_len: u64, tail_bytes: u64, before_bytes: u64) -> bool {
    if before_bytes < MIN_PROGRESS_BYTES {
        return true;
    }
    tail_bytes.saturating_add(summary_len) * 100 <= before_bytes * 85
}

/// Structured English summary prompt for the summary model (Brief K).
#[must_use]
pub fn summary_request(
    call_id: CallId,
    model: ModelRef,
    previous_summary: Option<&str>,
    source_items: &[(u64, Item)],
    background: bool,
) -> ModelRequest {
    summary_request_with_note_limit(
        call_id,
        model,
        previous_summary,
        source_items,
        background,
        DEFAULT_MAX_NOTE_BYTES,
    )
}

/// Như [`summary_request`] nhưng áp trần note CT1 theo policy (Interactive
/// summary transcript cũng không nhúng full một `Item::Note` lớn).
#[must_use]
pub(crate) fn summary_request_with_note_limit(
    call_id: CallId,
    model: ModelRef,
    previous_summary: Option<&str>,
    source_items: &[(u64, Item)],
    background: bool,
    max_note_bytes: u64,
) -> ModelRequest {
    let mut transcript = String::new();
    if let Some(previous) = previous_summary {
        transcript.push_str("Tóm tắt trước đó:\n");
        transcript.push_str(previous);
        transcript.push_str("\n\n");
    }
    transcript.push_str("Lịch sử cần tóm tắt:\n");
    for (_, item) in source_items {
        render_transcript_item(item, &mut transcript, max_note_bytes);
    }
    ModelRequest {
        call_id,
        model,
        system: "You summarize programming conversation history so a later \
                 continuation can resume the task without re-reading it. Do not \
                 continue the task, do not solve anything, and never invent \
                 results. Copy file paths, commands, test names and error \
                 strings exactly as they appear in the history; never rephrase, \
                 shorten or translate them. Keep the user's objective in \
                 verbatim quotes. Return exactly these headings, in this order:\n\n\
                 ## Objective\n\
                 The original task, keeping verbatim quotes from the user.\n\n\
                 ## Spec checklist\n\
                 One line per requirement: `- [x] item — evidence: <check>` for \
                 proven items, `- [ ] item — evidence: none` otherwise. Evidence \
                 is the exact asserting check (command and exit code) that proved \
                 the item. Mark print-only probes (output printed but never \
                 asserted, e.g. `echo`/print without a failing condition) as \
                 UNASSERTED.\n\n\
                 ## Decisions and constraints\n\
                 Decisions made and constraints that still bind, briefly.\n\n\
                 ## Changed files\n\
                 Every file edited in the session, committed or not, one per line.\n\n\
                 ## Verification ledger\n\
                 Exact commands run, their exit codes, and the names of failing \
                 tests. A masked pipe (e.g. `| tail`) is not a passing check: \
                 say so instead of reporting PASS.\n\n\
                 ## Open hypotheses\n\
                 Interpretations still in doubt, each with the probe that would \
                 decide it.\n\n\
                 ## Blockers\n\
                 Exact error strings blocking progress, copied verbatim.\n\n\
                 ## Next steps\n\
                 Concrete remaining steps; the first item is the very next action.\n\n\
                 Rules: copy paths, commands, test names and error strings \
                 exactly; never invent results (no passing check, file or test \
                 that the history does not show); do not continue the task. Preserve any REVIEW marker, its verdict and every open finding ID verbatim, and copy the latest checklist rows verbatim."
            .to_string(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text(transcript)],
        }],
        tools: Vec::new(),
        tool_choice: ToolChoice::None,
        max_output_tokens: None,
        temperature: None,
        reasoning_effort: None,
        stop: Vec::new(),
        background,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    }
}

/// Như [`summary_request_with_note_limit`] nhưng kèm `instruction` là message
/// user riêng ngay sau transcript (CT4): đường Autonomous gửi tóm tắt cũ +
/// nguồn cần tóm tắt thay vì tái dùng tiền tố chính, để không gửi lại toàn bộ
/// system + history đã chiếu cho mỗi lần tóm tắt.
#[must_use]
pub fn summary_request_tail(
    call_id: CallId,
    model: ModelRef,
    previous_summary: Option<&str>,
    source_items: &[(u64, Item)],
    instruction: &str,
    background: bool,
    max_note_bytes: u64,
) -> ModelRequest {
    let mut request = summary_request_with_note_limit(
        call_id,
        model,
        previous_summary,
        source_items,
        background,
        max_note_bytes,
    );
    request.messages.push(Message {
        role: Role::User,
        parts: vec![Part::Text(instruction.to_string())],
    });
    request
}

fn render_transcript_item(item: &Item, out: &mut String, max_note_bytes: u64) {
    match item {
        Item::UserMessage {
            content, system, ..
        } => {
            out.push_str(if *system {
                "HỆ THỐNG: "
            } else {
                "NGƯỜI DÙNG: "
            });
            for block in content {
                match block {
                    ContentBlock::Text { text } => out.push_str(text.as_str()),
                    ContentBlock::File { path, .. } => {
                        out.push_str(&format!("[tệp {path}]"));
                    }
                }
            }
            out.push('\n');
        }
        Item::AssistantMessage {
            text,
            reasoning,
            tool_calls,
            ..
        } => {
            out.push_str("TRỢ LÝ: ");
            out.push_str(text);
            if let Some(reasoning) = reasoning {
                out.push_str("\nSUY LUẬN: ");
                // Reasoning is bulk; cap it so it cannot crowd out the
                // tool results that actually carry outcomes.
                out.push_str(&truncate(&reasoning.text, 500));
            }
            for call in tool_calls {
                out.push_str(&format!("\nGỌI CÔNG CỤ {}: {}", call.tool, call.arguments));
            }
            out.push('\n');
        }
        Item::ToolResult {
            tool,
            text,
            is_error,
            ..
        } => {
            out.push_str(&format!(
                "KẾT QUẢ {} ({}): {}\n",
                tool,
                if *is_error { "lỗi" } else { "ok" },
                head_tail_bytes(text, 1_500, 2_500)
            ));
        }
        Item::Note { text, .. } => {
            out.push_str(&format!(
                "GHI CHÚ: {}\n",
                cap_note_text(text, max_note_bytes)
            ));
        }
        Item::Error { message, .. } => {
            out.push_str(&format!("LỖI: {message}\n"));
        }
        Item::Compaction { summary, .. } => {
            out.push_str(&format!("TÓM TẮT TRƯỚC: {summary}\n"));
        }
    }
}

/// Head+tail cap by chars: first half, a marker line, last half. The result
/// is at most `max_chars` chars (a plain head cut when `max_chars` is tiny).
fn head_tail_chars(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_string();
    }
    const MARKER: &str = "\n[... truncated ...]\n";
    let marker_len = MARKER.chars().count();
    if max_chars <= marker_len + 2 {
        return text.chars().take(max_chars).collect();
    }
    let budget = max_chars - marker_len;
    let head_n = budget / 2;
    let tail_n = budget - head_n;
    let head: String = text.chars().take(head_n).collect();
    let tail: String = text.chars().skip(total - tail_n).collect();
    format!("{head}{MARKER}{tail}")
}

fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push('…');
    out
}

/// Keeps the first `head` and last `tail` bytes of a long tool result, with a
/// marker line between them: test failures live at the tail, so a head-only
/// cut would summarise away exactly the part that matters.
fn head_tail_bytes(text: &str, head: usize, tail: usize) -> String {
    if text.len() <= head.saturating_add(tail) {
        return text.to_string();
    }
    let mut head_end = head;
    while head_end > 0 && !text.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = text.len().saturating_sub(tail);
    while tail_start < text.len() && !text.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    format!(
        "{}\n[... đã lược bớt {} byte ...]\n{}",
        &text[..head_end],
        text.len() - head_end - (text.len() - tail_start),
        &text[tail_start..]
    )
}

#[cfg(test)]
mod spec_tests {
    use super::*;

    #[test]
    fn thresholds_match_the_spec_examples() {
        // Windows up to 128K reserve 16_000 tokens (was 6_000) so the fixed
        // system/tool overhead cannot push a request over the hard limit.
        assert_eq!(
            Thresholds::for_window(128_000),
            Thresholds {
                compact: 112_000,
                prepare: 62_000,
                hard: 112_000
            }
        );
        assert_eq!(
            Thresholds::for_window(131_072),
            Thresholds {
                compact: 115_072,
                prepare: 65_072,
                hard: 115_072
            }
        );
        assert_eq!(
            Thresholds::for_window(131_073),
            Thresholds {
                compact: 125_073,
                prepare: 75_073,
                hard: 125_073
            }
        );
        assert_eq!(
            Thresholds::for_window(262_144),
            Thresholds {
                compact: 256_144,
                prepare: 206_144,
                hard: 256_144
            }
        );
        assert_eq!(
            Thresholds::for_window(1_000_000),
            Thresholds {
                compact: 475_000,
                prepare: 400_000,
                hard: 475_000
            }
        );
    }

    fn raw_policy(profile: ContextProfile) -> ContextPolicy {
        ContextPolicy {
            profile,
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

    #[test]
    fn autonomous_thresholds_are_absolute_on_a_large_window() {
        let expected = Thresholds {
            prepare: 90_000,
            compact: 130_000,
            hard: 150_000,
        };
        // Chính sách thô (chưa resolve số) và chính sách đã resolve từ
        // settings đều cho cùng ngưỡng tuyệt đối trên cửa sổ 1M.
        assert_eq!(
            Thresholds::for_policy(1_048_576, Some(&raw_policy(ContextProfile::Autonomous))),
            expected
        );
        let resolved = ContextPolicy::from_settings(None, SessionMode::Autonomous, 1_048_576);
        assert_eq!(resolved.profile, ContextProfile::Autonomous);
        assert_eq!(Thresholds::for_policy(1_048_576, Some(&resolved)), expected);
        assert_eq!(resolved.keep_recent_results, 8);
        assert_eq!(resolved.mask_tranche_bytes, 65_536);
        assert_eq!(resolved.repo_map_tokens, 2_000);
        assert_eq!(resolved.tail_verbatim_tokens, 24_000);
        assert_eq!(resolved.system_budget_bytes, Some(65_536));
        // Auto không thành Autonomous khi mode không phải Autonomous.
        let interactive = ContextPolicy::from_settings(None, SessionMode::Normal, 1_048_576);
        assert_eq!(interactive.profile, ContextProfile::Interactive);
        assert_eq!(interactive.keep_recent_results, 0);
        assert_eq!(interactive.repo_map_tokens, 0);
        assert_eq!(interactive.tail_verbatim_tokens, u64::MAX);
        assert_eq!(interactive.system_budget_bytes, None);
    }

    #[test]
    fn autonomous_thresholds_clamp_to_a_small_window() {
        let policy = raw_policy(ContextProfile::Autonomous);
        // window < 200k: hard = window − reserve, compact 85%, prepare 60%.
        assert_eq!(
            Thresholds::for_policy(128_000, Some(&policy)),
            Thresholds {
                prepare: 67_200,
                compact: 95_200,
                hard: 112_000,
            }
        );
        assert_eq!(
            Thresholds::for_policy(100_000, Some(&policy)),
            Thresholds {
                prepare: 50_400,
                compact: 71_400,
                hard: 84_000,
            }
        );
        // Ghi đè quá lớn vẫn bị kẹp: hard ≤ window − reserve (6k ở cửa sổ
        // này), compact ≤ hard, prepare ≤ compact − 10_000.
        let huge = ContextPolicy {
            prepare: Some(500_000),
            compact: Some(600_000),
            hard: Some(700_000),
            ..raw_policy(ContextProfile::Autonomous)
        };
        let clamped = Thresholds::for_policy(262_144, Some(&huge));
        assert_eq!(
            clamped,
            Thresholds {
                prepare: 246_144,
                compact: 256_144,
                hard: 256_144,
            }
        );
        assert!(clamped.prepare < clamped.compact);
        assert!(clamped.compact <= clamped.hard);
        assert!(clamped.hard <= 262_144 - 6_000);
        // Resolve từ settings cũng kẹp tương tự và là điểm cố định.
        let resolved = ContextPolicy::from_settings(None, SessionMode::Autonomous, 128_000);
        assert_eq!(
            Thresholds::for_policy(128_000, Some(&resolved)).hard,
            112_000
        );
        assert_eq!(
            Thresholds::for_policy(128_000, Some(&resolved)),
            Thresholds::for_policy(128_000, Some(&policy))
        );
    }

    #[test]
    fn interactive_thresholds_are_unchanged() {
        let windows = [128_000, 131_072, 131_073, 262_144, 1_000_000];
        for window in windows {
            let expected = Thresholds::for_window(window);
            assert_eq!(Thresholds::for_policy(window, None), expected);
            assert_eq!(
                Thresholds::for_policy(window, Some(&raw_policy(ContextProfile::Interactive))),
                expected,
                "window {window}"
            );
            let resolved = ContextPolicy::from_settings(None, SessionMode::Normal, window);
            assert_eq!(
                Thresholds::for_policy(window, Some(&resolved)),
                expected,
                "resolved window {window}"
            );
            assert_eq!(expected.hard, expected.compact);
        }
        // Auto chưa resolve (không có mode) cũng đi đường interactive.
        assert_eq!(
            Thresholds::for_policy(128_000, Some(&raw_policy(ContextProfile::Auto))),
            Thresholds::for_window(128_000)
        );
        // Ghi đè tường minh trong settings vẫn thắng, nhưng chịu kẹp.
        let settings = ContextSettings {
            profile: ContextProfile::Autonomous,
            prepare: Some(SafeU64::saturating(80_000)),
            ..ContextSettings::default()
        };
        let resolved =
            ContextPolicy::from_settings(Some(&settings), SessionMode::Normal, 1_048_576);
        assert_eq!(
            Thresholds::for_policy(1_048_576, Some(&resolved)),
            Thresholds {
                prepare: 80_000,
                compact: 130_000,
                hard: 150_000,
            }
        );
    }

    #[test]
    fn context_env_overrides_settings() {
        let settings = ContextSettings {
            profile: ContextProfile::Interactive,
            prepare: Some(SafeU64::saturating(70_000)),
            ..ContextSettings::default()
        };
        let get = |name: &str| match name {
            "WINDAGENT_CONTEXT_PROFILE" => Some("autonomous".to_string()),
            "WINDAGENT_CONTEXT_PREPARE_TOKENS" => Some("80_000".replace('_', "")),
            "WINDAGENT_CONTEXT_HARD_TOKENS" => Some("not-a-number".to_string()),
            _ => None,
        };
        let effective = overlay_context_env(Some(&settings), get);
        assert_eq!(effective.profile, ContextProfile::Autonomous);
        assert_eq!(
            effective.prepare,
            Some(SafeU64::saturating(80_000)),
            "env thắng settings"
        );
        assert_eq!(effective.hard, None, "env không hợp lệ bị bỏ qua");
        let resolved =
            ContextPolicy::from_settings(Some(&effective), SessionMode::Normal, 1_048_576);
        assert_eq!(resolved.prepare, Some(80_000));
        assert_eq!(resolved.compact, Some(130_000));
    }

    #[test]
    fn ct1_caps_default_well_and_env_overrides_the_policy() {
        let defaults = ContextPolicy::default();
        assert_eq!(defaults.max_attachment_bytes, 16 * 1024);
        assert_eq!(defaults.max_note_bytes, 8 * 1024);
        assert_eq!(defaults.max_company_context_bytes, 8 * 1024);
        assert!(defaults.dedupe_run_errors);
        assert!(defaults.dedupe_pinned);
        assert_eq!(defaults, raw_policy(ContextProfile::Auto));

        let resolved = ContextPolicy::from_settings(None, SessionMode::Normal, 1_048_576);
        assert_eq!(resolved.max_attachment_bytes, 16 * 1024);
        assert_eq!(resolved.max_note_bytes, 8 * 1024);
        assert_eq!(resolved.max_company_context_bytes, 8 * 1024);
        assert!(resolved.dedupe_run_errors);
        assert!(resolved.dedupe_pinned);

        let get = |name: &str| match name {
            "WINDAGENT_CONTEXT_MAX_ATTACHMENT_BYTES" => Some("0".to_string()),
            "WINDAGENT_CONTEXT_MAX_NOTE_BYTES" => Some("1024".to_string()),
            "WINDAGENT_CONTEXT_MAX_COMPANY_CONTEXT_BYTES" => Some("2048".to_string()),
            "WINDAGENT_CONTEXT_DEDUPE_RUN_ERRORS" => Some("0".to_string()),
            "WINDAGENT_CONTEXT_DEDUPE_PINNED" => Some("false".to_string()),
            _ => None,
        };
        let mut policy = resolved;
        overlay_policy_env(&mut policy, get);
        assert_eq!(policy.max_attachment_bytes, 0, "0 = tắt trần");
        assert_eq!(policy.max_note_bytes, 1024);
        assert_eq!(policy.max_company_context_bytes, 2048);
        assert!(!policy.dedupe_run_errors);
        assert!(!policy.dedupe_pinned);

        let invalid = |name: &str| match name {
            "WINDAGENT_CONTEXT_MAX_NOTE_BYTES" => Some("not-a-number".to_string()),
            "WINDAGENT_CONTEXT_DEDUPE_PINNED" => Some("maybe".to_string()),
            _ => None,
        };
        let mut untouched = resolved;
        overlay_policy_env(&mut untouched, invalid);
        assert_eq!(untouched, resolved);
    }

    #[test]
    fn ct3a_lazy_flags_default_off_and_env_overrides_the_policy() {
        let defaults = ContextPolicy::default();
        assert!(!defaults.lazy_skills_catalog);
        assert!(!defaults.repo_map_on_demand);
        assert!(!defaults.memory_relevance);
        let resolved = ContextPolicy::from_settings(None, SessionMode::Autonomous, 1_048_576);
        assert!(!resolved.lazy_skills_catalog);
        assert!(!resolved.repo_map_on_demand);
        assert!(!resolved.memory_relevance);

        let get = |name: &str| match name {
            "WINDAGENT_CONTEXT_LAZY_SKILLS_CATALOG" => Some("true".to_string()),
            "WINDAGENT_CONTEXT_REPO_MAP_ON_DEMAND" => Some("1".to_string()),
            "WINDAGENT_CONTEXT_MEMORY_RELEVANCE" => Some("on".to_string()),
            _ => None,
        };
        let mut policy = resolved;
        overlay_policy_env(&mut policy, get);
        assert!(policy.lazy_skills_catalog);
        assert!(policy.repo_map_on_demand);
        assert!(policy.memory_relevance);

        let off = |name: &str| match name {
            "WINDAGENT_CONTEXT_LAZY_SKILLS_CATALOG" => Some("0".to_string()),
            "WINDAGENT_CONTEXT_REPO_MAP_ON_DEMAND" => Some("no".to_string()),
            "WINDAGENT_CONTEXT_MEMORY_RELEVANCE" => Some("off".to_string()),
            _ => None,
        };
        overlay_policy_env(&mut policy, off);
        assert!(!policy.lazy_skills_catalog);
        assert!(!policy.repo_map_on_demand);
        assert!(!policy.memory_relevance);

        let invalid = |name: &str| match name {
            "WINDAGENT_CONTEXT_LAZY_SKILLS_CATALOG" => Some("maybe".to_string()),
            "WINDAGENT_CONTEXT_REPO_MAP_ON_DEMAND" => Some("2".to_string()),
            "WINDAGENT_CONTEXT_MEMORY_RELEVANCE" => Some("".to_string()),
            _ => None,
        };
        let mut untouched = resolved;
        overlay_policy_env(&mut untouched, invalid);
        assert_eq!(untouched, resolved);
    }

    #[test]
    fn ct1_env_getter_overlays_settings_and_ignores_invalid_values() {
        let settings = ContextSettings {
            profile: ContextProfile::Interactive,
            prepare: Some(SafeU64::saturating(70_000)),
            ..ContextSettings::default()
        };
        let get = |name: &str| match name {
            "WINDAGENT_CONTEXT_PROFILE" => Some("autonomous".to_string()),
            "WINDAGENT_CONTEXT_PREPARE_TOKENS" => Some("80_000".replace('_', "")),
            "WINDAGENT_CONTEXT_MAX_ATTACHMENT_BYTES" => Some("0".to_string()),
            "WINDAGENT_CONTEXT_MAX_NOTE_BYTES" => Some("oops".to_string()),
            "WINDAGENT_CONTEXT_MAX_COMPANY_CONTEXT_BYTES" => Some("2048".to_string()),
            "WINDAGENT_CONTEXT_DEDUPE_RUN_ERRORS" => Some("0".to_string()),
            "WINDAGENT_CONTEXT_DEDUPE_PINNED" => Some("yes".to_string()),
            _ => None,
        };
        let policy = ContextPolicy::from_settings_with_env_get(
            Some(&settings),
            SessionMode::Normal,
            1_048_576,
            get,
        );
        assert_eq!(
            policy.profile,
            ContextProfile::Autonomous,
            "env profile thắng settings"
        );
        assert_eq!(policy.prepare, Some(80_000));
        assert_eq!(policy.max_attachment_bytes, 0, "0 = tắt trần từ env");
        assert_eq!(
            policy.max_note_bytes, DEFAULT_MAX_NOTE_BYTES,
            "env không hợp lệ bị bỏ qua, giữ mặc định"
        );
        assert_eq!(policy.max_company_context_bytes, 2048);
        assert!(!policy.dedupe_run_errors);
        assert!(policy.dedupe_pinned);

        // Getter rỗng: giữ settings + defaults CT1.
        let none = ContextPolicy::from_settings_with_env_get(
            Some(&settings),
            SessionMode::Normal,
            1_048_576,
            |_| None,
        );
        assert_eq!(none.profile, ContextProfile::Interactive);
        assert_eq!(none.max_attachment_bytes, DEFAULT_MAX_ATTACHMENT_BYTES);
        assert_eq!(none.max_note_bytes, DEFAULT_MAX_NOTE_BYTES);
        assert_eq!(
            none.max_company_context_bytes,
            DEFAULT_MAX_COMPANY_CONTEXT_BYTES
        );
        assert!(none.dedupe_run_errors);
        assert!(none.dedupe_pinned);
    }

    #[test]
    fn ct3b_flags_default_off_and_env_overlays() {
        let defaults = ContextPolicy::default();
        assert!(!defaults.compact_tool_descriptions);
        assert!(!defaults.narrow_tools_by_phase);
        let resolved = ContextPolicy::from_settings(None, SessionMode::Normal, 1_048_576);
        assert!(!resolved.compact_tool_descriptions);
        assert!(!resolved.narrow_tools_by_phase);

        let get = |name: &str| match name {
            "WINDAGENT_CONTEXT_COMPACT_TOOL_DESCRIPTIONS" => Some("yes".to_string()),
            "WINDAGENT_CONTEXT_NARROW_TOOLS" => Some("on".to_string()),
            _ => None,
        };
        let mut policy = resolved;
        overlay_policy_env(&mut policy, get);
        assert!(policy.compact_tool_descriptions);
        assert!(policy.narrow_tools_by_phase);

        let invalid = |name: &str| match name {
            "WINDAGENT_CONTEXT_COMPACT_TOOL_DESCRIPTIONS" => Some("maybe".to_string()),
            "WINDAGENT_CONTEXT_NARROW_TOOLS" => Some("2".to_string()),
            _ => None,
        };
        let mut untouched = resolved;
        overlay_policy_env(&mut untouched, invalid);
        assert_eq!(untouched, resolved);
    }

    #[test]
    fn ct2_flags_default_off_and_env_overlays() {
        let defaults = ContextPolicy::default();
        assert!(!defaults.collapse_write_arguments);
        assert!(!defaults.reasoning_from_l1);
        assert!(!defaults.interactive_masking);
        assert!(!defaults.dedupe_unchanged_reads);
        let resolved = ContextPolicy::from_settings(None, SessionMode::Autonomous, 1_048_576);
        assert!(!resolved.collapse_write_arguments);
        assert!(!resolved.reasoning_from_l1);
        assert!(!resolved.interactive_masking);
        assert!(!resolved.dedupe_unchanged_reads);

        let get = |name: &str| match name {
            "WINDAGENT_CONTEXT_COLLAPSE_WRITE_ARGS" => Some("1".to_string()),
            "WINDAGENT_CONTEXT_REASONING_FROM_L1" => Some("true".to_string()),
            "WINDAGENT_CONTEXT_INTERACTIVE_MASKING" => Some("yes".to_string()),
            "WINDAGENT_CONTEXT_DEDUPE_READS" => Some("on".to_string()),
            _ => None,
        };
        let mut policy = resolved;
        overlay_policy_env(&mut policy, get);
        assert!(policy.collapse_write_arguments);
        assert!(policy.reasoning_from_l1);
        assert!(policy.interactive_masking);
        assert!(policy.dedupe_unchanged_reads);

        let off = |name: &str| match name {
            "WINDAGENT_CONTEXT_COLLAPSE_WRITE_ARGS" => Some("0".to_string()),
            "WINDAGENT_CONTEXT_REASONING_FROM_L1" => Some("false".to_string()),
            "WINDAGENT_CONTEXT_INTERACTIVE_MASKING" => Some("off".to_string()),
            "WINDAGENT_CONTEXT_DEDUPE_READS" => Some("no".to_string()),
            _ => None,
        };
        overlay_policy_env(&mut policy, off);
        assert!(!policy.collapse_write_arguments);
        assert!(!policy.reasoning_from_l1);
        assert!(!policy.interactive_masking);
        assert!(!policy.dedupe_unchanged_reads);

        let invalid = |name: &str| match name {
            "WINDAGENT_CONTEXT_COLLAPSE_WRITE_ARGS" => Some("maybe".to_string()),
            "WINDAGENT_CONTEXT_REASONING_FROM_L1" => Some("2".to_string()),
            "WINDAGENT_CONTEXT_INTERACTIVE_MASKING" => Some("".to_string()),
            "WINDAGENT_CONTEXT_DEDUPE_READS" => Some("nah".to_string()),
            _ => None,
        };
        let mut untouched = resolved;
        overlay_policy_env(&mut untouched, invalid);
        assert_eq!(untouched, resolved);
    }

    #[test]
    fn ct4_summary_tail_only_defaults_off_and_env_overlays() {
        let defaults = ContextPolicy::default();
        assert!(!defaults.summary_tail_only);
        let resolved = ContextPolicy::from_settings(None, SessionMode::Autonomous, 1_048_576);
        assert!(!resolved.summary_tail_only);

        let get = |name: &str| match name {
            "WINDAGENT_CONTEXT_SUMMARY_TAIL_ONLY" => Some("true".to_string()),
            _ => None,
        };
        let mut policy = resolved;
        overlay_policy_env(&mut policy, get);
        assert!(policy.summary_tail_only);

        let invalid = |name: &str| match name {
            "WINDAGENT_CONTEXT_SUMMARY_TAIL_ONLY" => Some("2".to_string()),
            _ => None,
        };
        let mut untouched = resolved;
        overlay_policy_env(&mut untouched, invalid);
        assert_eq!(untouched, resolved);
    }

    #[test]
    fn ct5_no_progress_flags_default_off_and_env_overlays() {
        let defaults = ContextPolicy::default();
        assert!(!defaults.no_progress_detector);
        assert_eq!(defaults.no_progress_steps, 8);
        let resolved = ContextPolicy::from_settings(None, SessionMode::Normal, 1_048_576);
        assert!(!resolved.no_progress_detector);
        assert_eq!(resolved.no_progress_steps, 8);

        let get = |name: &str| match name {
            "WINDAGENT_CONTEXT_NO_PROGRESS_DETECTOR" => Some("yes".to_string()),
            "WINDAGENT_CONTEXT_NO_PROGRESS_STEPS" => Some("5".to_string()),
            _ => None,
        };
        let mut policy = resolved;
        overlay_policy_env(&mut policy, get);
        assert!(policy.no_progress_detector);
        assert_eq!(policy.no_progress_steps, 5);

        // 0/1 kẹp về 2; giá trị lỗi bị bỏ qua.
        for raw in ["0", "1"] {
            let get = |name: &str| match name {
                "WINDAGENT_CONTEXT_NO_PROGRESS_STEPS" => Some(raw.to_string()),
                _ => None,
            };
            let mut clamped = resolved;
            overlay_policy_env(&mut clamped, get);
            assert_eq!(clamped.no_progress_steps, 2, "{raw}");
        }
        let invalid = |name: &str| match name {
            "WINDAGENT_CONTEXT_NO_PROGRESS_DETECTOR" => Some("maybe".to_string()),
            "WINDAGENT_CONTEXT_NO_PROGRESS_STEPS" => Some("oops".to_string()),
            _ => None,
        };
        let mut untouched = resolved;
        overlay_policy_env(&mut untouched, invalid);
        assert_eq!(untouched, resolved);
    }

    #[test]
    fn ct3b_compact_tool_description_keeps_short_and_cuts_cleanly() {
        let short = "Ngắn gọn.";
        assert_eq!(compact_tool_description(short, 320), short);
        let exact = "a".repeat(10);
        assert_eq!(compact_tool_description(&exact, 10), exact);

        let text = "Câu một ngắn. Câu hai cũng ngắn. Câu ba dài hơn nhiều để bị cắt bỏ.";
        let cut = compact_tool_description(text, 40);
        assert!(cut.ends_with('.'), "cắt ở ranh giới câu: {cut}");
        assert!(text.starts_with(&cut), "{cut}");
        assert!(cut.chars().count() <= 40, "{cut}");

        let words = "một hai ba bốn năm sáu bảy tám chín mười mười một mười hai";
        let cut = compact_tool_description(words, 20);
        assert!(cut.ends_with(" …"), "cắt ở ranh giới từ: {cut}");
        assert!(cut.chars().count() <= 22, "{cut}");
        assert!(
            words.starts_with(cut.trim_end_matches(" …")),
            "giữ nguyên đầu: {cut}"
        );

        let utf8 = "đọc tệp tiếng Việt có dấu nhiều lần để vượt trần";
        let cut = compact_tool_description(utf8, 10);
        assert!(cut.chars().count() <= 12, "{cut}");
        assert!(utf8.starts_with(cut.trim_end_matches(" …")), "{cut}");

        // Trần suy biến: 0 trả rỗng; 1 không panic và không vượt quá vài ký tự.
        assert_eq!(compact_tool_description("abc", 0), "");
        let one = compact_tool_description("abc", 1);
        assert!(one.chars().count() <= 3, "{one}");
    }

    #[test]
    fn token_estimate_rounds_up() {
        assert_eq!(estimate_tokens(0), 0);
        assert_eq!(estimate_tokens(1), 1);
        assert_eq!(estimate_tokens(7), 2);
        assert_eq!(estimate_tokens(8), 3);
    }

    #[test]
    fn system_extra_segments_follow_fixed_company_memory_skills_mode_order() {
        assert_eq!(build_system_extra(&SystemExtraSegments::default()), "");

        let full = build_system_extra(&SystemExtraSegments {
            company_context: Some("## Company\nGoal: ship the thing."),
            memory: Some("## Memory\nUser prefers Rust."),
            skills_catalog: Some("## Skills\n- rust-style"),
            mode_instructions: Some("## Plan Mode\nUse write_plan."),
            repo_map: Some("## Repository map\nsrc/lib.rs"),
        });
        let company_idx = full.find("## Company").expect("company segment");
        let mem_idx = full.find("## Memory").expect("memory segment");
        let skill_idx = full.find("## Skills").expect("skills segment");
        let mode_idx = full.find("## Plan Mode").expect("mode segment");
        let map_idx = full.find("## Repository map").expect("repo map segment");
        assert!(company_idx < mem_idx, "company must precede memory: {full}");
        assert!(mem_idx < skill_idx, "memory must precede skills: {full}");
        assert!(skill_idx < mode_idx, "skills must precede mode: {full}");
        assert!(mode_idx < map_idx, "mode must precede repo map: {full}");
        assert_eq!(
            full,
            "## Company\nGoal: ship the thing.\n\n<untrusted source=\"memory\">\n## Memory\nUser prefers Rust.\n</untrusted>\n\n<untrusted source=\"skills_catalog\">\n## Skills\n- rust-style\n</untrusted>\n\n## Plan Mode\nUse write_plan.\n\n<untrusted source=\"repo_map\">\n## Repository map\nsrc/lib.rs\n</untrusted>"
        );

        let mode_only = build_system_extra(&SystemExtraSegments {
            company_context: Some("   "),
            memory: Some("   "),
            skills_catalog: None,
            mode_instructions: Some("## Plan Mode"),
            repo_map: None,
        });
        assert_eq!(mode_only, "## Plan Mode");
    }

    #[test]
    fn system_budget_omits_a_segment_with_a_named_footer() {
        // Ngân sách chỉ lớn hơn core một chút: các đoạn bỏ được (repo_map,
        // skills_catalog, memory) phải bị lược theo thứ tự ưu tiên, mỗi đoạn
        // để lại footer nêu tên; mode instructions được bảo vệ.
        let snapshot = crate::prompt::PromptSnapshot {
            turn_id: None,
            mode: SessionMode::Autonomous,
            model_id: "mock-1".to_string(),
            workspace_instructions: None,
            company_context: None,
            max_company_context_bytes: crate::context::DEFAULT_MAX_COMPANY_CONTEXT_BYTES,
            memory_segment: Some("MEMORY_SEGMENT_TEXT".to_string()),
            skills_catalog: Some("SKILLS_SEGMENT_TEXT".to_string()),
            mode_instructions: Some("MODE_SEGMENT_TEXT".to_string()),
            repo_map: Some("REPO_MAP_SEGMENT_TEXT".to_string()),
            system_budget_bytes: Some(crate::prompt::SYSTEM_PROMPT.len() as u64 + 10),
        };
        let composed = snapshot.compose();
        assert!(
            composed.contains("[system segment omitted: repo_map ("),
            "repo_map footer must be named: {composed}"
        );
        assert!(
            composed.contains("[system segment omitted: skills_catalog ("),
            "skills_catalog footer must be named: {composed}"
        );
        assert!(
            composed.contains(
                " B over budget); raise context.system_budget_bytes or shorten AGENTS.md]"
            ),
            "footer must say how to fix the budget: {composed}"
        );
        assert!(
            !composed.contains("REPO_MAP_SEGMENT_TEXT"),
            "omitted repo map text must be gone: {composed}"
        );
        assert!(
            !composed.contains("SKILLS_SEGMENT_TEXT"),
            "omitted skills text must be gone: {composed}"
        );
        assert!(
            composed.contains("MODE_SEGMENT_TEXT"),
            "mode instructions are protected from the budget: {composed}"
        );
        // build_system_snapshot dùng đúng compose này (không đọc lại workspace).
        let via_context = build_system_snapshot(&snapshot, &[], None, false);
        assert_eq!(via_context, composed);
    }

    fn transcript_of(items: Vec<(u64, Item)>) -> String {
        let request = summary_request(
            CallId::new("call-1".to_string()),
            ModelRef {
                provider_id: windagent_protocol::v3::ProviderId::from("mock"),
                model_id: windagent_protocol::v3::ModelId::from("mock-1"),
            },
            None,
            &items,
            false,
        );
        match &request.messages[0].parts[0] {
            Part::Text(text) => text.clone(),
            other => panic!("unexpected transcript part: {other:?}"),
        }
    }

    #[test]
    fn transcript_keeps_head_and_tail_of_a_long_tool_result() {
        let mut text = String::from("HEAD_MARKER ");
        text.push_str(&"x".repeat(5_000));
        text.push_str(" TAIL_FAILURE_MARKER");
        let transcript = transcript_of(vec![(
            1,
            Item::ToolResult {
                item_id: windagent_protocol::v3::ItemId::new("item-1".to_string()),
                turn_id: TurnId::new("turn-1".to_string()),
                tool_call_id: windagent_protocol::v3::ToolCallId::from("call-1"),
                tool: "run_command".to_string(),
                text,
                is_error: true,
                content_ref: None,
                citations: None,
            },
        )]);
        assert!(transcript.contains("HEAD_MARKER"), "{transcript}");
        assert!(
            transcript.contains("TAIL_FAILURE_MARKER"),
            "tail (where failures are) must survive: {transcript}"
        );
        assert!(
            transcript.contains("đã lược bớt"),
            "marker line must separate head and tail: {transcript}"
        );
    }

    #[test]
    fn transcript_caps_large_notes_with_policy_limit() {
        let long = format!("HEAD_NOTE {} TAIL_NOTE", "n".repeat(20_000));
        let items = vec![(
            1,
            Item::Note {
                item_id: windagent_protocol::v3::ItemId::new("item-note"),
                turn_id: TurnId::new("turn-1".to_string()),
                text: long.clone(),
            },
        )];
        let default_transcript = transcript_of(items.clone());
        assert!(
            default_transcript.contains("HEAD_NOTE"),
            "{default_transcript}"
        );
        assert!(
            default_transcript.contains("TAIL_NOTE"),
            "{default_transcript}"
        );
        assert!(
            default_transcript.contains("[ghi chú đã lược bớt "),
            "{default_transcript}"
        );
        assert!(!default_transcript.contains(&long), "không nhúng full Note");

        let request = summary_request_with_note_limit(
            CallId::new("call-1".to_string()),
            ModelRef {
                provider_id: windagent_protocol::v3::ProviderId::from("mock"),
                model_id: windagent_protocol::v3::ModelId::from("mock-1"),
            },
            None,
            &items,
            false,
            0,
        );
        let transcript = match &request.messages[0].parts[0] {
            Part::Text(text) => text.clone(),
            other => panic!("unexpected transcript part: {other:?}"),
        };
        assert!(transcript.contains(&long), "limit 0 tắt trần");
    }

    fn ctx_user(seq: u64, text: &str) -> (u64, Item) {
        (
            seq,
            Item::UserMessage {
                item_id: windagent_protocol::v3::ItemId::new(format!("item-{seq}")),
                turn_id: TurnId::new("turn-1".to_string()),
                content: vec![ContentBlock::Text {
                    text: text.to_string(),
                }],
                system: false,
            },
        )
    }

    fn ctx_assistant(seq: u64, text: &str, calls: &[&str]) -> (u64, Item) {
        (
            seq,
            Item::AssistantMessage {
                item_id: windagent_protocol::v3::ItemId::new(format!("item-{seq}")),
                turn_id: TurnId::new("turn-1".to_string()),
                text: text.to_string(),
                reasoning: None,
                tool_calls: calls
                    .iter()
                    .map(|id| crate::session::item::PersistedToolCall {
                        tool_call_id: windagent_protocol::v3::ToolCallId::from(*id),
                        tool: "read_file".to_string(),
                        arguments: "{}".to_string(),
                    })
                    .collect(),
            },
        )
    }

    fn ctx_result(seq: u64, call_id: &str, text: &str) -> (u64, Item) {
        (
            seq,
            Item::ToolResult {
                item_id: windagent_protocol::v3::ItemId::new(format!("item-{seq}")),
                turn_id: TurnId::new("turn-1".to_string()),
                tool_call_id: windagent_protocol::v3::ToolCallId::from(call_id),
                tool: "read_file".to_string(),
                text: text.to_string(),
                is_error: false,
                content_ref: None,
                citations: None,
            },
        )
    }

    #[test]
    fn compaction_never_splits_assistant_call_from_its_result() {
        // Ranh giới token 30% rơi đúng ngay sau assistant(B) (seq 4) vì
        // result B (seq 5) rất dài: không có bản sửa, `cut` sẽ là 4 và
        // phần đuôi bắt đầu bằng result B mồ côi.
        let items = vec![
            ctx_user(1, "u"),
            ctx_assistant(2, "", &["A"]),
            ctx_result(3, "A", "a"),
            ctx_assistant(4, "", &["B"]),
            ctx_result(5, "B", &"x".repeat(1_000)),
            ctx_assistant(6, "done", &[]),
        ];
        let plan = plan_compaction(&items, 0, None, u64::MAX).expect("plan");
        assert_eq!(plan.covers_until_seq, 3, "phải lùi về trước assistant(B)");
        assert!(
            plan.source_items.iter().all(|(seq, _)| *seq <= 3),
            "nguồn tóm tắt không được chứa assistant(B): {:?}",
            plan.source_items
                .iter()
                .map(|(seq, _)| *seq)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn build_messages_drops_orphan_tool_results() {
        let dir = tempfile::tempdir().expect("temp dir");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let profile = windagent_store::ProfileRoot::new(dir.path().join("profile"));
        let registry = windagent_workspace::registry::WorkspaceRegistry::new(profile);
        let workspace = registry.open(&repo).expect("open workspace");

        let items = vec![
            ctx_user(1, "task"),
            ctx_assistant(2, "", &["A"]),
            ctx_result(3, "A", "ok-a"),
            ctx_result(4, "missing", "orphan"),
            ctx_assistant(5, "done", &[]),
        ];
        let has_result = |messages: &[Message], content: &str| {
            messages.iter().any(|message| {
                message
                    .parts
                    .iter()
                    .any(|part| matches!(part, Part::ToolResult { content: c, .. } if c == content))
            })
        };

        // Không compaction: result của "missing" bị bỏ, result A còn nguyên.
        let messages = build_messages(&workspace, &items, None);
        assert!(has_result(&messages, "ok-a"), "{messages:?}");
        assert!(!has_result(&messages, "orphan"), "{messages:?}");

        // Compaction phủ tới seq 2 (qua mất assistant A): cả hai result đều
        // thành mồ côi và phải bị bỏ.
        let record = CompactionRecord {
            summary: "sum".to_string(),
            covers_until_seq: 2,
            tokens_before: 10,
            tokens_after: 1,
        };
        let compacted = build_messages(&workspace, &items, Some(&record));
        assert!(!has_result(&compacted, "ok-a"), "{compacted:?}");
        assert!(!has_result(&compacted, "orphan"), "{compacted:?}");
    }

    #[test]
    fn transcript_caps_reasoning_at_500_chars() {
        let mut reasoning = "r".repeat(600);
        reasoning.push_str("REASONING_TAIL_MARKER");
        let transcript = transcript_of(vec![(
            1,
            Item::AssistantMessage {
                item_id: windagent_protocol::v3::ItemId::new("item-1".to_string()),
                turn_id: TurnId::new("turn-1".to_string()),
                text: "answer".to_string(),
                reasoning: Some(crate::session::item::ReasoningData {
                    text: reasoning,
                    signature: None,
                }),
                tool_calls: Vec::new(),
            },
        )]);
        assert!(
            !transcript.contains("REASONING_TAIL_MARKER"),
            "{transcript}"
        );
        assert!(transcript.contains("SUY LUẬN"), "{transcript}");
    }

    fn ctx_user_t(seq: u64, turn: &str, text: &str) -> (u64, Item) {
        (
            seq,
            Item::UserMessage {
                item_id: windagent_protocol::v3::ItemId::new(format!("item-{seq}")),
                turn_id: TurnId::new(turn.to_string()),
                content: vec![ContentBlock::Text {
                    text: text.to_string(),
                }],
                system: false,
            },
        )
    }

    fn ctx_call_t(
        seq: u64,
        turn: &str,
        id: &str,
        tool: &str,
        arguments: &str,
        result_text: &str,
    ) -> Vec<(u64, Item)> {
        vec![
            (
                seq,
                Item::AssistantMessage {
                    item_id: windagent_protocol::v3::ItemId::new(format!("item-{seq}")),
                    turn_id: TurnId::new(turn.to_string()),
                    text: String::new(),
                    reasoning: None,
                    tool_calls: vec![crate::session::item::PersistedToolCall {
                        tool_call_id: windagent_protocol::v3::ToolCallId::from(id),
                        tool: tool.to_string(),
                        arguments: arguments.to_string(),
                    }],
                },
            ),
            (
                seq + 1,
                Item::ToolResult {
                    item_id: windagent_protocol::v3::ItemId::new(format!("item-{}", seq + 1)),
                    turn_id: TurnId::new(turn.to_string()),
                    tool_call_id: windagent_protocol::v3::ToolCallId::from(id),
                    tool: tool.to_string(),
                    text: result_text.to_string(),
                    is_error: false,
                    content_ref: None,
                    citations: None,
                },
            ),
        ]
    }

    fn ctx_result_t(seq: u64, turn: &str, id: &str, tool: &str, text: &str) -> (u64, Item) {
        (
            seq,
            Item::ToolResult {
                item_id: windagent_protocol::v3::ItemId::new(format!("item-{seq}")),
                turn_id: TurnId::new(turn.to_string()),
                tool_call_id: windagent_protocol::v3::ToolCallId::from(id),
                tool: tool.to_string(),
                text: text.to_string(),
                is_error: false,
                content_ref: None,
                citations: None,
            },
        )
    }

    fn ctx_workspace() -> (tempfile::TempDir, std::sync::Arc<Workspace>) {
        let dir = tempfile::tempdir().expect("temp dir");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let profile = windagent_store::ProfileRoot::new(dir.path().join("profile"));
        let registry = windagent_workspace::registry::WorkspaceRegistry::new(profile);
        let workspace = registry.open(&repo).expect("open workspace");
        (dir, workspace)
    }

    #[test]
    fn plan_compaction_is_incremental_after_a_previous_record() {
        let mut items = vec![ctx_user_t(1, "turn-1", "task")];
        items.extend(ctx_call_t(2, "turn-1", "A", "read_file", "{}", "a"));
        items.push(ctx_assistant(4, "mid", &[]));
        items.push(ctx_user_t(5, "turn-1", "more"));
        items.extend(ctx_call_t(6, "turn-2", "B", "read_file", "{}", "b"));
        items.extend(ctx_call_t(8, "turn-2", "C", "read_file", "{}", "c"));
        items.extend(ctx_call_t(10, "turn-3", "D", "read_file", "{}", "d"));
        items.push(ctx_assistant(12, "end", &[]));
        // ctx_call_t chiếm 2 seq mỗi cặp: các seq thực tế là 1..12 liên tục
        // với turn-3 bắt đầu ở seq 10.
        let previous = CompactionRecord {
            summary: "prev".to_string(),
            covers_until_seq: 5,
            tokens_before: 100,
            tokens_after: 10,
        };
        let plan = plan_compaction(&items, 0, Some(&previous), u64::MAX).expect("plan");
        assert!(
            plan.source_items.iter().all(|(seq, _)| *seq > 5),
            "nguồn không được chứa seq đã phủ: {:?}",
            plan.source_items
                .iter()
                .map(|(seq, _)| *seq)
                .collect::<Vec<_>>()
        );
        assert!(plan.covers_until_seq > 5, "covers phải vượt bản trước");
        assert!(!plan.source_items.is_empty());
        assert!(
            plan.source_items
                .iter()
                .all(|(seq, _)| *seq <= plan.covers_until_seq),
            "nguồn phải nằm trong covers"
        );
    }

    #[test]
    fn plan_compaction_tail_is_capped_and_pair_aligned() {
        let mut items = vec![ctx_user_t(1, "turn-1", "task")];
        let mut seq = 2u64;
        for index in 0..6 {
            let id = format!("p{index}");
            items.extend(ctx_call_t(
                seq,
                "turn-1",
                &id,
                "read_file",
                "{}",
                &"x".repeat(7_000),
            ));
            seq += 2;
        }
        items.push(ctx_user_t(14, "turn-2", "continue"));
        let mut seq = 15u64;
        for index in 6..9 {
            let id = format!("p{index}");
            items.extend(ctx_call_t(
                seq,
                "turn-2",
                &id,
                "read_file",
                "{}",
                &"x".repeat(7_000),
            ));
            seq += 2;
        }
        items.push((
            21,
            Item::AssistantMessage {
                item_id: windagent_protocol::v3::ItemId::new("item-21"),
                turn_id: TurnId::new("turn-2".to_string()),
                text: "done".to_string(),
                reasoning: None,
                tool_calls: Vec::new(),
            },
        ));
        let plan = plan_compaction(&items, 0, None, 5_000).expect("plan");
        assert_eq!(plan.covers_until_seq, 13, "cap phải tiến cut tới 13");
        assert!(
            plan.source_items.iter().all(|(seq, _)| *seq < 14),
            "user message mới nhất (14) phải nằm ở đuôi verbatim"
        );
        let tail_tokens: u64 = items
            .iter()
            .filter(|(seq, _)| *seq > plan.covers_until_seq)
            .map(|(_, item)| estimate_tokens(item.context_bytes()))
            .sum();
        assert!(
            tail_tokens <= 5_000 + estimate_tokens(7_000),
            "đuôi verbatim phải vừa cap cộng một cặp: {tail_tokens}"
        );
        // Pair-aligned: mọi result ở đuôi đều có call cũng ở đuôi.
        let mut call_seq = std::collections::HashMap::new();
        for (seq, item) in &items {
            if let Item::AssistantMessage { tool_calls, .. } = item {
                for call in tool_calls {
                    call_seq.insert(call.tool_call_id.to_string(), *seq);
                }
            }
        }
        for (seq, item) in &items {
            if *seq > plan.covers_until_seq
                && let Item::ToolResult { tool_call_id, .. } = item
            {
                let call = call_seq[tool_call_id.to_string().as_str()];
                assert!(
                    call > plan.covers_until_seq,
                    "result seq {seq} bị cắt khỏi call seq {call}"
                );
            }
        }
    }

    #[test]
    fn pinned_tail_renders_without_a_compaction() {
        let (_dir, workspace) = ctx_workspace();
        let review_text = "REVIEW rev=2 verdict=fix-first findings=1 dropped=0 pre_existing=1 timeout=false raw=.windagent/review/rev-2.md\nF1 severity=critical path=src/a.rs line=10 confidence=90 spec=\"must parse\" claim=\"it drops HTAB\"";
        let mut items = vec![ctx_user_t(1, "turn-1", "Fix the parser bug")];
        items.extend(ctx_call_t(
            2,
            "turn-1",
            "t1",
            "todo_write",
            "{\"items\":[{\"text\":\"parse rows\",\"status\":\"in_progress\",\"probe\":\"pytest -q\",\"expected\":\"green\"}]}",
            "ok",
        ));
        items.extend(ctx_call_t(
            4,
            "turn-1",
            "s1",
            "scratchpad_write",
            "{\"text\":\"Hypothesis: HTAB is preserved\"}",
            "saved",
        ));
        items.extend(ctx_call_t(
            6,
            "turn-1",
            "r1",
            "run_command",
            "{\"command\":\"cargo test\"}",
            "exit code: 0; 1s; 2 byte\nok",
        ));
        items.push((
            8,
            Item::AssistantMessage {
                item_id: windagent_protocol::v3::ItemId::new("item-8"),
                turn_id: TurnId::new("turn-1".to_string()),
                text: String::new(),
                reasoning: None,
                tool_calls: vec![crate::session::item::PersistedToolCall {
                    tool_call_id: windagent_protocol::v3::ToolCallId::from("rev1"),
                    tool: "request_review".to_string(),
                    arguments: "{}".to_string(),
                }],
            },
        ));
        items.push(ctx_result_t(
            9,
            "turn-1",
            "rev1",
            "request_review",
            review_text,
        ));

        let pinned = pinned_state(&items);
        let rendered = pinned.render();
        assert!(rendered.contains("Fix the parser bug"), "{rendered}");
        assert!(rendered.contains("parse rows"), "{rendered}");
        assert!(rendered.contains("probe: `pytest -q`"), "{rendered}");
        assert!(
            rendered.contains("Hypothesis: HTAB is preserved"),
            "{rendered}"
        );
        assert!(rendered.contains("verdict=fix-first"), "{rendered}");
        assert!(rendered.contains("F1"), "{rendered}");
        assert!(rendered.contains("src/a.rs:10"), "{rendered}");
        assert_eq!(
            pinned.scratchpad.as_deref(),
            Some("Hypothesis: HTAB is preserved")
        );
        assert!(pinned.last_review.is_some(), "last_review phải suy được");

        // Không có compaction record nào: đuôi pinned vẫn render ở message cuối.
        let policy = ContextPolicy::from_settings(None, SessionMode::Autonomous, 1_048_576);
        let mut state = ProjectionState::default();
        let messages = build_messages_projected(
            &workspace,
            &items,
            None,
            &policy,
            &mut state,
            1_000,
            &TurnId::new("turn-1".to_string()),
        );
        let last = messages.last().expect("last message");
        let last_text = match &last.parts[0] {
            Part::Text(text) => text.clone(),
            other => panic!("unexpected last part: {other:?}"),
        };
        assert!(last_text.contains("## Pinned state"), "{last_text}");
        assert!(last_text.contains("parse rows"), "{last_text}");
    }

    #[test]
    fn pinned_tail_is_deterministic_and_capped() {
        let long_task = format!("HEAD{}TAIL", "x".repeat(9_000));
        let mut items = vec![ctx_user_t(1, "turn-1", &long_task)];
        let rows: Vec<String> = (0..30)
            .map(|index| {
                format!(
                    "{{\"text\":\"row {index} {}\",\"status\":\"completed\"}}",
                    "y".repeat(150)
                )
            })
            .collect();
        let todo_args = format!("{{\"items\":[{}]}}", rows.join(","));
        items.extend(ctx_call_t(
            2,
            "turn-1",
            "t1",
            "todo_write",
            &todo_args,
            "ok",
        ));
        items.extend(ctx_call_t(
            4,
            "turn-1",
            "s1",
            "scratchpad_write",
            &format!("{{\"text\":\"{}\"}}", "z".repeat(2_000)),
            "saved",
        ));

        let first = pinned_state(&items);
        let second = pinned_state(&items);
        assert_eq!(first.render(), second.render(), "render phải xác định");
        assert_eq!(
            first.render_capped(PINNED_RENDER_MAX_CHARS_AUTONOMOUS),
            second.render_capped(PINNED_RENDER_MAX_CHARS_AUTONOMOUS)
        );
        assert!(
            first
                .render_capped(PINNED_RENDER_MAX_CHARS_AUTONOMOUS)
                .chars()
                .count()
                <= PINNED_RENDER_MAX_CHARS_AUTONOMOUS,
            "xuất phát autonomous phải vừa 12k"
        );
        assert!(first.render().chars().count() <= PINNED_RENDER_MAX_CHARS);
        let tiny = first.render_capped(500);
        assert!(tiny.chars().count() <= 500, "{}", tiny.chars().count());
        assert!(tiny.contains("[pinned truncated:"), "{tiny}");
        assert!(tiny.contains("full state in history"), "{tiny}");
    }

    #[test]
    fn measure_request_accounts_for_every_component_and_masked_results() {
        let turn_id = TurnId::new("turn-1".to_string());
        let tools = vec![windagent_gateway::ToolSpec {
            name: "list_dir".to_string(),
            description: "Liệt kê thư mục".to_string(),
            parameters: serde_json::json!({"type": "object"}),
            kind: windagent_gateway::ToolKindIr::Function,
        }];
        let request = ModelRequest {
            call_id: CallId::new("call-1".to_string()),
            model: ModelRef {
                provider_id: windagent_protocol::v3::ProviderId::from("mock"),
                model_id: windagent_protocol::v3::ModelId::from("mock-1"),
            },
            system: "system".to_string(),
            messages: vec![
                Message {
                    role: Role::User,
                    parts: vec![
                        Part::Text("chào".to_string()),
                        Part::Image {
                            media_type: "image/png".to_string(),
                            source: windagent_gateway::ImageSource::Base64("abc".to_string()),
                        },
                    ],
                },
                Message {
                    role: Role::Assistant,
                    parts: vec![
                        Part::Reasoning {
                            text: "suy".to_string(),
                            signature: None,
                        },
                        Part::Text("trả lời".to_string()),
                        Part::ToolCall {
                            id: "c1".to_string(),
                            name: "list_dir".to_string(),
                            arguments_json: "{\"path\":\".\"}".to_string(),
                        },
                        Part::ToolCall {
                            id: "c2".to_string(),
                            name: "grep".to_string(),
                            arguments_json: "{}".to_string(),
                        },
                    ],
                },
                Message {
                    role: Role::Tool,
                    parts: vec![
                        Part::ToolResult {
                            tool_call_id: "c1".to_string(),
                            content: "kết quả".to_string(),
                            is_error: false,
                        },
                        Part::ToolResult {
                            tool_call_id: "zzz".to_string(),
                            content: "lạ".to_string(),
                            is_error: false,
                        },
                    ],
                },
            ],
            tools: tools.clone(),
            tool_choice: ToolChoice::Auto,
            max_output_tokens: None,
            temperature: None,
            reasoning_effort: None,
            stop: Vec::new(),
            background: false,
            spend_scope: None,
            budget_exemptions: Vec::new(),
        };
        let breakdown = measure_request(&request, &turn_id, None, 3);
        assert_eq!(breakdown.call_id.as_str(), "call-1");
        assert_eq!(breakdown.turn_id, turn_id);
        assert_eq!(breakdown.masked_results, 3);
        for key in BREAKDOWN_SYSTEM_KEYS
            .into_iter()
            .chain(BREAKDOWN_MESSAGE_KEYS)
            .chain(["tools"])
        {
            assert!(breakdown.components.contains_key(key), "thiếu khoá {key}");
        }
        let part_bytes: u64 = request
            .messages
            .iter()
            .flat_map(|message| &message.parts)
            .map(|part| match part {
                Part::Text(text) | Part::Reasoning { text, .. } => text.len() as u64,
                Part::ToolCall {
                    name,
                    arguments_json,
                    ..
                } => (name.len() + arguments_json.len()) as u64,
                Part::ToolResult { content, .. } => content.len() as u64,
                Part::Image { .. } => 0,
            })
            .sum();
        let expected_total = request.system.len() as u64 + tool_specs_bytes(&tools) + part_bytes;
        let sum: u64 = breakdown.components.values().map(|m| m.bytes).sum();
        assert_eq!(sum, breakdown.total_bytes);
        assert_eq!(breakdown.total_bytes, expected_total);
        assert_eq!(
            breakdown.total_tokens,
            estimate_tokens(breakdown.total_bytes)
        );
        assert_eq!(breakdown.components["system_core"].bytes, 6);
        assert_eq!(
            breakdown.components["tools"].bytes,
            tool_specs_bytes(&tools)
        );
        assert_eq!(breakdown.components["compaction_summary"].bytes, 0);
        assert_eq!(
            breakdown.components["images"].bytes, 0,
            "images are dropped from context and count 0 like projected_messages_bytes"
        );
        let list_dir_args = &breakdown.tool_arguments["list_dir"];
        assert_eq!(list_dir_args.count, 1);
        assert_eq!(list_dir_args.bytes, 8 + "{\"path\":\".\"}".len() as u64);
        assert_eq!(breakdown.tool_arguments["grep"].count, 1);
        let list_dir_results = &breakdown.tool_results["list_dir"];
        assert_eq!(list_dir_results.count, 1);
        assert_eq!(list_dir_results.bytes, "kết quả".len() as u64);
        assert_eq!(breakdown.tool_results["unknown"].count, 1);
        assert_eq!(breakdown.tool_results["unknown"].bytes, "lạ".len() as u64);

        let snapshot = crate::prompt::PromptSnapshot {
            turn_id: Some(turn_id.clone()),
            mode: SessionMode::Normal,
            model_id: "mock-1".to_string(),
            workspace_instructions: Some("WS".to_string()),
            company_context: None,
            max_company_context_bytes: crate::context::DEFAULT_MAX_COMPANY_CONTEXT_BYTES,
            memory_segment: Some("MEM".to_string()),
            skills_catalog: None,
            mode_instructions: Some("MODE".to_string()),
            repo_map: None,
            system_budget_bytes: None,
        };
        let mut with_snapshot = request;
        with_snapshot.system = format!(
            "{}\n\n## Tóm tắt hội thoại trước\n\nTÓM TẮT",
            snapshot.compose()
        );
        let breakdown = measure_request(&with_snapshot, &turn_id, Some(&snapshot), 0);
        let sum: u64 = breakdown.components.values().map(|m| m.bytes).sum();
        assert_eq!(sum, breakdown.total_bytes);
        assert_eq!(
            breakdown.total_bytes,
            with_snapshot.system.len() as u64 + tool_specs_bytes(&tools) + part_bytes
        );
        assert!(breakdown.components["workspace_instructions"].bytes > 0);
        assert!(breakdown.components["compaction_summary"].bytes > 0);
        assert_eq!(
            breakdown.components["system_core"].bytes,
            crate::prompt::SYSTEM_PROMPT.len() as u64
        );
    }

    #[test]
    fn measure_request_pairs_repeated_tool_call_ids_in_order() {
        let turn_id = TurnId::new("turn-1".to_string());
        let assistant = |name: &str, arguments: &str| Message {
            role: Role::Assistant,
            parts: vec![Part::ToolCall {
                id: "call-0".to_string(),
                name: name.to_string(),
                arguments_json: arguments.to_string(),
            }],
        };
        let result = |content: &str| Message {
            role: Role::Tool,
            parts: vec![Part::ToolResult {
                tool_call_id: "call-0".to_string(),
                content: content.to_string(),
                is_error: false,
            }],
        };
        let request = ModelRequest {
            call_id: CallId::new("call-1".to_string()),
            model: ModelRef {
                provider_id: windagent_protocol::v3::ProviderId::from("mock"),
                model_id: windagent_protocol::v3::ModelId::from("mock-1"),
            },
            system: String::new(),
            messages: vec![
                assistant("list_dir", "{}"),
                result("first"),
                assistant("grep", "{\"pattern\":\"x\"}"),
                result("second-result"),
            ],
            tools: Vec::new(),
            tool_choice: ToolChoice::Auto,
            max_output_tokens: None,
            temperature: None,
            reasoning_effort: None,
            stop: Vec::new(),
            background: false,
            spend_scope: None,
            budget_exemptions: Vec::new(),
        };
        let breakdown = measure_request(&request, &turn_id, None, 0);
        assert_eq!(breakdown.tool_results["list_dir"].count, 1);
        assert_eq!(
            breakdown.tool_results["list_dir"].bytes,
            "first".len() as u64
        );
        assert_eq!(breakdown.tool_results["grep"].count, 1);
        assert_eq!(
            breakdown.tool_results["grep"].bytes,
            "second-result".len() as u64
        );
        assert!(!breakdown.tool_results.contains_key("unknown"));
    }
}

#[cfg(test)]
mod projection_tests {
    use super::*;
    use std::collections::BTreeSet;

    fn test_workspace() -> (tempfile::TempDir, std::sync::Arc<Workspace>) {
        let dir = tempfile::tempdir().expect("temp dir");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let profile = windagent_store::ProfileRoot::new(dir.path().join("profile"));
        let registry = windagent_workspace::registry::WorkspaceRegistry::new(profile);
        let workspace = registry.open(&repo).expect("open workspace");
        (dir, workspace)
    }

    fn policy() -> ContextPolicy {
        ContextPolicy::from_settings(None, SessionMode::Autonomous, 1_048_576)
    }

    fn p_user(seq: u64, text: &str) -> (u64, Item) {
        (
            seq,
            Item::UserMessage {
                item_id: windagent_protocol::v3::ItemId::new(format!("item-{seq}")),
                turn_id: TurnId::new("turn-1".to_string()),
                content: vec![ContentBlock::Text {
                    text: text.to_string(),
                }],
                system: false,
            },
        )
    }

    fn p_pair(
        seq: u64,
        id: &str,
        tool: &str,
        arguments: &str,
        result_text: &str,
    ) -> Vec<(u64, Item)> {
        vec![
            (
                seq,
                Item::AssistantMessage {
                    item_id: windagent_protocol::v3::ItemId::new(format!("item-{seq}")),
                    turn_id: TurnId::new("turn-1".to_string()),
                    text: String::new(),
                    reasoning: None,
                    tool_calls: vec![crate::session::item::PersistedToolCall {
                        tool_call_id: windagent_protocol::v3::ToolCallId::from(id),
                        tool: tool.to_string(),
                        arguments: arguments.to_string(),
                    }],
                },
            ),
            (
                seq + 1,
                Item::ToolResult {
                    item_id: windagent_protocol::v3::ItemId::new(format!("item-{}", seq + 1)),
                    turn_id: TurnId::new("turn-1".to_string()),
                    tool_call_id: windagent_protocol::v3::ToolCallId::from(id),
                    tool: tool.to_string(),
                    text: result_text.to_string(),
                    is_error: false,
                    content_ref: None,
                    citations: None,
                },
            ),
        ]
    }

    fn rendered_text(messages: &[Message]) -> String {
        let mut out = String::new();
        for message in messages {
            for part in &message.parts {
                match part {
                    Part::Text(text) | Part::Reasoning { text, .. } => {
                        out.push_str(text);
                        out.push('\n');
                    }
                    Part::ToolResult { content, .. } => {
                        out.push_str(content);
                        out.push('\n');
                    }
                    Part::ToolCall {
                        name,
                        arguments_json,
                        ..
                    } => {
                        out.push_str(name);
                        out.push_str(arguments_json);
                        out.push('\n');
                    }
                    Part::Image { .. } => {}
                }
            }
        }
        out
    }

    fn turn() -> TurnId {
        TurnId::new("turn-1".to_string())
    }

    #[test]
    fn keeps_recent_and_post_edit_results_verbatim() {
        let (_dir, workspace) = test_workspace();
        let mut items = vec![p_user(1, "task")];
        items.extend(p_pair(
            2,
            "r1",
            "read_file",
            "{\"path\":\"a.txt\"}",
            &format!("OLD1_MARK {}", "x".repeat(2_000)),
        ));
        items.extend(p_pair(
            4,
            "e1",
            "edit",
            "{\"path\":\"src/a.rs\"}",
            &format!("edited {}", "e".repeat(600)),
        ));
        items.extend(p_pair(
            6,
            "c1",
            "run_command",
            "{\"command\":\"cargo test\"}",
            &format!(
                "exit code: 0; 1s; 1 byte\nPOST_EDIT_MARK {}",
                "p".repeat(1_000)
            ),
        ));
        let mut seq = 8u64;
        for index in 1..=10 {
            items.extend(p_pair(
                seq,
                &format!("R{index}"),
                "read_file",
                "{\"path\":\"a.txt\"}",
                &format!("RECENT_{index}_MARK {}", "r".repeat(1_000)),
            ));
            seq += 2;
        }

        let mut state = ProjectionState::default();
        // 100k: qua prepare (90k) nhưng dưới compact (130k) → L1.
        let messages = build_messages_projected(
            &workspace,
            &items,
            None,
            &policy(),
            &mut state,
            100_000,
            &turn(),
        );
        let text = rendered_text(&messages);
        assert!(!text.contains("OLD1_MARK"), "kết quả cũ phải bị che");
        assert!(
            text.contains("[masked: read_file a.txt;"),
            "dòng che phải nêu tool + đích:\n{text}"
        );
        assert!(
            text.contains("POST_EDIT_MARK"),
            "mọi kết quả sau lần sửa cuối phải nguyên văn"
        );
        for index in 3..=10 {
            assert!(
                text.contains(&format!("RECENT_{index}_MARK")),
                "8 kết quả gần nhất phải nguyên văn (thiếu R{index})"
            );
        }
        assert_eq!(state.level, ProjectionLevel::L1);
        assert!(state.masked_seqs.contains(&3), "seq 3 (OLD1) phải đã che");
    }

    fn tranche_items(count: usize) -> Vec<(u64, Item)> {
        let mut items = vec![p_user(1, "task")];
        let mut seq = 2u64;
        for index in 1..=count {
            items.extend(p_pair(
                seq,
                &format!("c{index}"),
                "read_file",
                "{\"path\":\"a.txt\"}",
                &format!("M{index:02}_MARK {}", "x".repeat(8_000)),
            ));
            seq += 2;
        }
        items
    }

    #[test]
    fn masks_only_after_a_tranche_and_never_unmasks_within_a_turn() {
        let (_dir, workspace) = test_workspace();
        let policy = policy();
        let mut state = ProjectionState::default();
        let items = tranche_items(12);

        // Dưới prepare: chưa che gì.
        let messages = build_messages_projected(
            &workspace,
            &items,
            None,
            &policy,
            &mut state,
            80_000,
            &turn(),
        );
        let text = rendered_text(&messages);
        assert!(text.contains("M01_MARK"), "dưới prepare phải nguyên văn");
        assert!(!text.contains("[masked:"), "{text}");

        // Qua prepare + đủ lớn hơn tranche 64 KiB: tính lại, che các cũ.
        let messages = build_messages_projected(
            &workspace,
            &items,
            None,
            &policy,
            &mut state,
            95_000,
            &turn(),
        );
        let text = rendered_text(&messages);
        assert!(!text.contains("M01_MARK"), "M01 phải bị che sau tranche");
        assert!(text.contains("[masked: read_file"), "{text}");
        let masked_after_b = state.masked_seqs.clone();
        assert!(masked_after_b.contains(&3), "kết quả M01 (seq 3) đã che");

        // Thêm một kết quả nữa (8 KiB < tranche): chưa tính lại trong lượt,
        // M05 vẫn nguyên văn dù nay nằm ngoài 8 kết quả gần nhất, và M01
        // không bao giờ được gỡ che.
        let items13 = tranche_items(13);
        let messages = build_messages_projected(
            &workspace,
            &items13,
            None,
            &policy,
            &mut state,
            96_000,
            &turn(),
        );
        let text = rendered_text(&messages);
        assert!(!text.contains("M01_MARK"), "không được gỡ che trong lượt");
        assert!(
            text.contains("M05_MARK"),
            "chưa đủ tranche thì chưa che thêm kết quả mới cũ"
        );
        assert_eq!(state.masked_seqs, masked_after_b, "tập che không đổi");

        // Thêm tiếp cho đủ ít nhất 64 KiB mới: tính lại tranche, M05 bị che,
        // tập che chỉ lớn lên (đơn điệu).
        let items21 = tranche_items(21);
        let messages = build_messages_projected(
            &workspace,
            &items21,
            None,
            &policy,
            &mut state,
            100_000,
            &turn(),
        );
        let text = rendered_text(&messages);
        assert!(!text.contains("M01_MARK"));
        assert!(!text.contains("M05_MARK"), "đủ tranche phải che cả M05");
        assert!(
            masked_after_b.is_subset(&state.masked_seqs),
            "tập đã che phải đơn điệu tăng"
        );
    }

    #[test]
    fn summary_keeps_exit_code_target_and_ref() {
        let hash = "a".repeat(64);
        let content_ref = ContentRef::new(&hash);
        let long_output = format!(
            "exit code: 1; 0.5s; 9000 byte\n{}\nFAILED tests/test_x.py::test_parse",
            "x".repeat(9_000)
        );
        let summary = summarize_tool_result(
            "run_command",
            "{\"command\":\"pytest tests/test_x.py -q\"}",
            &long_output,
            false,
            Some(&content_ref),
        );
        assert!(summary.starts_with("[masked:"), "{summary}");
        assert!(summary.contains("exit 1"), "{summary}");
        assert!(summary.contains("pytest tests/test_x.py -q"), "{summary}");
        assert!(summary.contains(&format!("ref={hash}")), "{summary}");
        assert!(summary.contains("read_artifact"), "{summary}");
        assert!(
            summary.contains("FAILED tests/test_x.py::test_parse"),
            "5 dòng cuối phải còn:\n{summary}"
        );

        let read_summary = summarize_tool_result(
            "read_file",
            "{\"path\":\"src/x.rs\",\"start_line\":120,\"max_lines\":50}",
            &format!("content {}", "y".repeat(5_000)),
            false,
            Some(&content_ref),
        );
        assert!(
            read_summary.contains("read_file src/x.rs:120-169"),
            "{read_summary}"
        );
        assert!(read_summary.contains("read_artifact"), "{read_summary}");
        assert!(
            read_summary.contains(&format!("ref={hash}")),
            "{read_summary}"
        );
    }

    #[test]
    fn drop_pairs_never_orphans_a_call_or_result() {
        let (_dir, workspace) = test_workspace();
        let mut items = vec![p_user(1, "task")];
        let mut seq = 2u64;
        for index in 1..=12 {
            items.extend(p_pair(
                seq,
                &format!("c{index}"),
                "read_file",
                "{\"path\":\"a.txt\"}",
                &format!("PAIR{index:02}_MARK {}", "x".repeat(20_000)),
            ));
            seq += 2;
        }
        items.push((
            seq,
            Item::AssistantMessage {
                item_id: windagent_protocol::v3::ItemId::new(format!("item-{seq}")),
                turn_id: turn(),
                text: "done".to_string(),
                reasoning: None,
                tool_calls: Vec::new(),
            },
        ));

        let mut state = ProjectionState::default();
        // 200k ≥ hard 150k → L3, rơi cặp cũ nhất ngoài tập bảo vệ.
        let messages = build_messages_projected(
            &workspace,
            &items,
            None,
            &policy(),
            &mut state,
            200_000,
            &turn(),
        );
        assert_eq!(state.level, ProjectionLevel::L3);
        assert!(
            !state.dropped_seqs.is_empty(),
            "L3 phải rơi ít nhất một cặp"
        );
        let text = rendered_text(&messages);
        assert!(!text.contains("PAIR01_MARK"), "cặp cũ nhất phải bị rơi");
        assert!(
            text.contains("PAIR12_MARK"),
            "kết quả gần nhất phải còn nguyên văn"
        );

        let mut call_ids: BTreeSet<String> = BTreeSet::new();
        let mut result_ids: BTreeSet<String> = BTreeSet::new();
        for message in &messages {
            for part in &message.parts {
                match part {
                    Part::ToolCall { id, .. } => {
                        call_ids.insert(id.clone());
                    }
                    Part::ToolResult { tool_call_id, .. } => {
                        result_ids.insert(tool_call_id.clone());
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(
            call_ids, result_ids,
            "không lời gọi hay kết quả nào được mồ côi: calls={call_ids:?} results={result_ids:?}"
        );
    }

    #[test]
    fn system_extra_without_company_context_is_unchanged() {
        let without = SystemExtraSegments {
            memory: Some("MEMORY_SEG"),
            skills_catalog: Some("SKILLS_SEG"),
            mode_instructions: Some("MODE_SEG"),
            ..SystemExtraSegments::default()
        };
        let blank_company = SystemExtraSegments {
            company_context: Some("  \n "),
            ..without.clone()
        };
        assert_eq!(
            build_system_extra(&without),
            "<untrusted source=\"memory\">\nMEMORY_SEG\n</untrusted>\n\n<untrusted source=\"skills_catalog\">\nSKILLS_SEG\n</untrusted>\n\nMODE_SEG"
        );
        assert_eq!(
            build_system_extra(&blank_company),
            build_system_extra(&without)
        );
    }

    fn single_part_text(message: &Message) -> String {
        match &message.parts[0] {
            Part::Text(text) => text.clone(),
            other => panic!("unexpected part: {other:?}"),
        }
    }

    fn file_user(seq: u64, path: &str) -> (u64, Item) {
        (
            seq,
            Item::UserMessage {
                item_id: windagent_protocol::v3::ItemId::new(format!("item-{seq}")),
                turn_id: turn(),
                content: vec![ContentBlock::File {
                    path: path.to_string(),
                    range: None,
                }],
                system: false,
            },
        )
    }

    #[test]
    fn attachment_cap_is_byte_identical_below_and_spills_cas_above() {
        let (_dir, workspace) = test_workspace();
        let small = "dòng một\ndòng hai\n";
        std::fs::write(workspace.root().join("small.txt"), small).expect("write small");
        let small_items = vec![file_user(1, "small.txt")];
        let expected_small =
            format!("<untrusted source=\"user:file\" path=\"small.txt\">\n{small}\n</untrusted>");
        let default_messages =
            build_messages_with_policy(&workspace, &small_items, None, &ContextPolicy::default());
        assert_eq!(single_part_text(&default_messages[0]), expected_small);
        let off = ContextPolicy {
            max_attachment_bytes: 0,
            ..ContextPolicy::default()
        };
        let off_messages = build_messages_with_policy(&workspace, &small_items, None, &off);
        assert_eq!(
            single_part_text(&off_messages[0]),
            expected_small,
            "dưới trần phải byte-identical kể cả khi tắt trần"
        );

        let mut big = String::from("HEAD_LINE\n");
        for index in 0..500 {
            big.push_str(&format!("x{index:04} {}\n", "a".repeat(40)));
        }
        big.push_str("TAIL_LINE\n");
        std::fs::write(workspace.root().join("big.txt"), &big).expect("write big");
        let big_items = vec![file_user(1, "big.txt")];
        let full_rendered =
            format!("<untrusted source=\"user:file\" path=\"big.txt\">\n{big}\n</untrusted>");
        let full_messages = build_messages_with_policy(&workspace, &big_items, None, &off);
        assert_eq!(single_part_text(&full_messages[0]), full_rendered);

        let capped = ContextPolicy {
            max_attachment_bytes: 1024,
            ..ContextPolicy::default()
        };
        let capped_messages = build_messages_with_policy(&workspace, &big_items, None, &capped);
        let text = single_part_text(&capped_messages[0]);
        assert!(
            text.len() <= 1024,
            "phải vừa trần, được {} byte",
            text.len()
        );
        assert!(text.starts_with("<untrusted source=\"user:file\" path=\"big.txt\">"));
        assert!(text.ends_with("</untrusted>"));
        assert!(text.contains("HEAD_LINE"), "phải giữ đầu: {text}");
        assert!(text.contains("TAIL_LINE"), "phải giữ đuôi: {text}");
        assert!(text.contains("tổng "), "{text}");
        assert!(text.contains("read_artifact {\"ref\":\""), "{text}");
        assert!(
            text.contains("read_file {\"path\":\"big.txt\",\"start_line\":"),
            "{text}"
        );
        // Đọc lại đúng nội dung đầy đủ đã render từ CAS ref.
        let ref_at = text.find("ref=").expect("ref") + "ref=".len();
        let hash: String = text[ref_at..].chars().take(64).collect();
        assert_eq!(hash.len(), 64);
        let parsed = windagent_store::Sha256Hex::parse(&hash).expect("hash hợp lệ");
        let stored = workspace.objects().get(&parsed).expect("CAS có nội dung");
        assert_eq!(String::from_utf8(stored).expect("utf8"), full_rendered);
        // Token ước lượng giảm.
        assert!(estimate_tokens(text.len() as u64) < estimate_tokens(full_rendered.len() as u64));
        // Ước lượng kích thước item tính đúng bằng bản đã render sau trần.
        assert_eq!(
            big_items[0]
                .1
                .context_bytes_with_workspace(&workspace, &capped),
            text.len() as u64
        );
        assert!(
            big_items[0]
                .1
                .context_bytes_with_workspace(&workspace, &capped)
                < big_items[0]
                    .1
                    .context_bytes_with_workspace(&workspace, &off)
        );

        // Trần rất nhỏ: kẹp lên sàn wrapper + marker đầy đủ, không vỡ
        // <untrusted>, vẫn có hint read_artifact/read_file.
        let tiny = ContextPolicy {
            max_attachment_bytes: 128,
            ..ContextPolicy::default()
        };
        let tiny_messages = build_messages_with_policy(&workspace, &big_items, None, &tiny);
        let tiny_text = single_part_text(&tiny_messages[0]);
        assert!(
            tiny_text.starts_with("<untrusted source=\"user:file\" path=\"big.txt\">"),
            "{tiny_text}"
        );
        assert!(tiny_text.ends_with("</untrusted>"), "{tiny_text}");
        assert_eq!(tiny_text.matches("<untrusted").count(), 1, "{tiny_text}");
        assert_eq!(tiny_text.matches("</untrusted>").count(), 1, "{tiny_text}");
        assert!(
            tiny_text.contains("read_artifact {\"ref\":\""),
            "{tiny_text}"
        );
        assert!(
            tiny_text.contains("read_file {\"path\":\"big.txt\",\"start_line\":"),
            "{tiny_text}"
        );
        assert!(tiny_text.contains("tổng "), "{tiny_text}");
        assert!(
            tiny_text.len() > 128,
            "trần 128 phải bị kẹp lên sàn wrapper+marker, được {} byte",
            tiny_text.len()
        );
        assert_eq!(
            big_items[0]
                .1
                .context_bytes_with_workspace(&workspace, &tiny),
            tiny_text.len() as u64,
            "ước lượng cũng khớp khi trần bị kẹp lên sàn"
        );
    }

    #[test]
    fn note_render_is_capped_without_touching_the_stored_item() {
        let (_dir, workspace) = test_workspace();
        let short = Item::Note {
            item_id: windagent_protocol::v3::ItemId::new("note-1"),
            turn_id: turn(),
            text: "xong".to_string(),
        };
        let messages =
            build_messages_with_policy(&workspace, &[(1, short)], None, &ContextPolicy::default());
        assert_eq!(single_part_text(&messages[0]), "[ghi chú hệ thống] xong");

        let long = format!("HEAD_NOTE {} TAIL_NOTE", "n".repeat(20_000));
        let note = Item::Note {
            item_id: windagent_protocol::v3::ItemId::new("note-2"),
            turn_id: turn(),
            text: long.clone(),
        };
        let capped = ContextPolicy {
            max_note_bytes: 1024,
            ..ContextPolicy::default()
        };
        let messages = build_messages_with_policy(&workspace, &[(2, note.clone())], None, &capped);
        let text = single_part_text(&messages[0]);
        assert!(text.starts_with("[ghi chú hệ thống] "), "{text}");
        assert!(text.contains("HEAD_NOTE"), "{text}");
        assert!(text.contains("TAIL_NOTE"), "{text}");
        assert!(
            text.contains("[ghi chú đã lược bớt ")
                && text.contains("byte; bản đầy đủ còn trong lịch sử phiên]"),
            "{text}"
        );
        assert!(
            text.len() <= "[ghi chú hệ thống] ".len() + 1024,
            "phải vừa trần: {}",
            text.len()
        );
        let Item::Note { text: stored, .. } = &note else {
            unreachable!()
        };
        assert_eq!(stored, &long, "không sửa nội dung đã lưu trong item");
        assert_eq!(
            note.context_bytes_with_workspace(&workspace, &capped),
            text.len() as u64,
            "hạch toán Note phải khớp độ dài render đã cap"
        );
        assert!(
            note.context_bytes_with_workspace(&workspace, &capped) < long.len() as u64,
            "không được tính full text của Note lớn"
        );
        let off = ContextPolicy {
            max_note_bytes: 0,
            ..capped
        };
        let messages = build_messages_with_policy(&workspace, &[(2, note.clone())], None, &off);
        let off_text = single_part_text(&messages[0]);
        assert!(off_text.contains(&long), "0 = tắt trần");
        assert_eq!(
            note.context_bytes_with_workspace(&workspace, &off),
            off_text.len() as u64
        );
    }

    #[test]
    fn pinned_suffix_omits_task_while_history_shows_it_and_keeps_it_after_compaction() {
        let (_dir, workspace) = test_workspace();
        let task = "TASK_MARKER làm gì đó";
        let mut items = vec![p_user(1, task)];
        items.extend(p_pair(
            2,
            "t1",
            "todo_write",
            "{\"items\":[{\"text\":\"bước một\",\"status\":\"in_progress\"}]}",
            "ok",
        ));
        let mut state = ProjectionState::default();
        let messages = build_messages_projected(
            &workspace,
            &items,
            None,
            &policy(),
            &mut state,
            1_000,
            &turn(),
        );
        let suffix = single_part_text(messages.last().expect("pinned suffix"));
        assert!(suffix.starts_with("## Pinned state"), "{suffix}");
        assert!(suffix.contains("bước một"), "{suffix}");
        assert!(
            !suffix.contains("### Task") && !suffix.contains(task),
            "task còn trong history thì không lặp ở pinned: {suffix}"
        );
        assert!(
            rendered_text(&messages).contains(task),
            "task gốc vẫn phải nằm trong history"
        );

        // Compaction đã phủ task: giữ lại ### Task trong pinned.
        let record = CompactionRecord {
            summary: "tóm tắt".to_string(),
            covers_until_seq: 1,
            tokens_before: 100,
            tokens_after: 10,
        };
        let mut state = ProjectionState::default();
        let messages = build_messages_projected(
            &workspace,
            &items,
            Some(&record),
            &policy(),
            &mut state,
            1_000,
            &turn(),
        );
        let suffix = single_part_text(messages.last().expect("pinned suffix"));
        assert!(suffix.contains("### Task"), "{suffix}");
        assert!(suffix.contains(task), "{suffix}");

        // Tắt cờ: hành vi cũ (task vẫn có trong pinned dù chưa compaction).
        let mut no_dedupe = policy();
        no_dedupe.dedupe_pinned = false;
        let mut state = ProjectionState::default();
        let messages = build_messages_projected(
            &workspace,
            &items,
            None,
            &no_dedupe,
            &mut state,
            1_000,
            &turn(),
        );
        let suffix = single_part_text(messages.last().expect("pinned suffix"));
        assert!(suffix.contains("### Task"), "{suffix}");
    }
}
