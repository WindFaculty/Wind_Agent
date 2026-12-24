//! Which limits a session follows: settings first, then the environment.

use windagent_agent_api::context_policy::{ContextPolicy, DEFAULT_NO_PROGRESS_STEPS};
use windagent_agent_api::{ContextProfile, ContextSettings};
use windagent_session_api::SessionMode;
use windagent_types::SafeU64;

use super::*;

/// Ngân sách lời gọi model của phiên, dùng khi resolve [`ContextPolicy`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CallBudget {
    /// Đã kẹp qua [`output_reserve`].
    pub output_reserve: Option<u64>,
    /// Phiên đặt trần đầu ra hoặc trần cửa sổ: ước lượng dày và bật các cờ
    /// CT2/CT5.
    pub budgeted: bool,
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
pub(super) fn overlay_policy_env(policy: &mut ContextPolicy, get: impl Fn(&str) -> Option<String>) {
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

pub(super) fn overlay_context_env(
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

/// Turns the settings of the host, the mode of a session and the environment into
/// the policy of that session.
pub trait ResolvePolicy: Sized {
    /// Resolve `HostSettings.context` + mode phiên thành chính sách cụ thể
    /// (profile không còn `Auto`, ngưỡng đã kẹp theo `window`). `Auto` chỉ
    /// thành `Autonomous` khi mode phiên là `Autonomous` (CT-1), không theo
    /// finish gate. Trường vắng trong settings nhận mặc định của profile:
    /// autonomous 90k/130k/150k, giữ 8 kết quả, tranche 64 KiB, repo map
    /// 2k, tail 24k, ngân sách system 64 KiB; interactive giữ `for_window`,
    /// chiếu tắt (keep/tranche/repo = 0), tail không kẹp (`u64::MAX` =
    /// quy tắc 30% hôm nay), system không giới hạn (`None`).
    #[must_use]
    fn from_settings(settings: Option<&ContextSettings>, mode: SessionMode, window: u64) -> Self;

    /// Như [`Self::from_settings`] nhưng env (CT-10) thắng settings: profile
    /// và từng ngưỡng/knob có env hợp lệ sẽ thay giá trị trong settings.
    #[must_use]
    fn from_settings_with_env(
        settings: Option<&ContextSettings>,
        mode: SessionMode,
        window: u64,
    ) -> Self;

    /// Như [`Self::from_settings_with_env`] nhưng nhận getter env để test
    /// không phải set biến môi trường toàn cục. Thứ tự áp: settings → env
    /// chung (`overlay_context_env`) → env CT1 (`overlay_policy_env`), nên
    /// env luôn thắng settings/default; giá trị lỗi bị bỏ qua.
    #[must_use]
    fn from_settings_with_env_get(
        settings: Option<&ContextSettings>,
        mode: SessionMode,
        window: u64,
        get: impl Fn(&str) -> Option<String>,
    ) -> Self;

    /// Như [`Self::from_settings_with_env_get`] kèm ngân sách lời gọi của
    /// phiên. Cờ do trần cửa sổ bật được áp trước env nên env vẫn thắng.
    #[must_use]
    fn from_settings_with_budget(
        settings: Option<&ContextSettings>,
        mode: SessionMode,
        window: u64,
        budget: CallBudget,
        get: impl Fn(&str) -> Option<String>,
    ) -> Self;
}

impl ResolvePolicy for ContextPolicy {
    fn from_settings(settings: Option<&ContextSettings>, mode: SessionMode, window: u64) -> Self {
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

    fn from_settings_with_env(
        settings: Option<&ContextSettings>,
        mode: SessionMode,
        window: u64,
    ) -> Self {
        Self::from_settings_with_env_get(settings, mode, window, |name| std::env::var(name).ok())
    }

    fn from_settings_with_env_get(
        settings: Option<&ContextSettings>,
        mode: SessionMode,
        window: u64,
        get: impl Fn(&str) -> Option<String>,
    ) -> Self {
        Self::from_settings_with_budget(settings, mode, window, CallBudget::default(), get)
    }

    fn from_settings_with_budget(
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
