//! System-prompt skills catalog with token budgeting.

use windagent_extension_api::SkillSource;
use windagent_text::estimate_tokens;

use super::discovery::{SkillDiscovery, SkillEntry};
use super::format::{CATALOG_WINDOW_PERCENT, MAX_CATALOG_TOKENS};

/// Output of building the system prompt skills catalog within NFR-M3A-004.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogBuildResult {
    /// Rendered catalog block (`None` when there are no enabled skills or budget is zero).
    pub text: Option<String>,
    /// Number of enabled skills included in the catalog.
    pub included: usize,
    /// Number of enabled skills omitted due to the token budget.
    pub omitted: usize,
    /// Estimated tokens of `text` using [`estimate_tokens`].
    pub estimated_tokens: u64,
    /// Effective token budget (`min(2% * context_window, 10_000)`).
    pub budget_tokens: u64,
}

/// Computes the catalog token budget: `min(2% of context_window, 10_000)` (NFR-M3A-004).
#[must_use]
pub fn catalog_budget_tokens(context_window: u64) -> u64 {
    context_window
        .saturating_mul(CATALOG_WINDOW_PERCENT)
        .checked_div(100)
        .unwrap_or(0)
        .min(MAX_CATALOG_TOKENS)
}

/// Builds the system-prompt skills catalog from enabled skills within
/// [`catalog_budget_tokens`].
///
/// Bundled skills come first (stable partition of discovery order), then the
/// rest in source-precedence/name order. Entries are added whole; an entry
/// that would exceed the budget is skipped (`continue`, not `break`) so one
/// long description cannot starve later entries, and the catalog reports
/// how many enabled skills were omitted (DES-G5-103, NFR-M3A-004).
#[must_use]
pub fn build_skills_catalog(discovery: &SkillDiscovery, context_window: u64) -> CatalogBuildResult {
    build_skills_catalog_with(discovery, context_window, false)
}

/// Lời mở đầu catalog. Câu "Order" chỉ nêu skill đang có trong catalog, nếu
/// không model kích hoạt skill đã bị lọc và gặp lỗi.
fn catalog_usage(enabled: &[&SkillEntry]) -> String {
    // Mỗi mệnh đề: các mục (tên skill, chú thích), chuỗi nối, phần đuôi.
    type Clause = (
        &'static [(&'static str, &'static str)],
        &'static str,
        &'static str,
    );
    const CLAUSES: [Clause; 6] = [
        (&[("repo-orientation", "")], "", " first"),
        (
            &[
                ("writing-spec", " (spec_write rows with expected+probe)"),
                ("working-checklist", " (short todo_write steps)"),
            ],
            " and ",
            " before writing code",
        ),
        (
            &[("systematic-debugging", ""), ("test-first-bugfix", "")],
            " / ",
            " before a fix",
        ),
        (&[("scope-discipline", "")], "", " throughout"),
        (
            &[
                ("requesting-review", ""),
                ("verification-before-completion", ""),
            ],
            " then ",
            " before the final commit or final reply (in Autonomous mode, before submit)",
        ),
        (
            &[("time-and-budget", "")],
            "",
            " at the start of long autonomous work and after a resumed turn",
        ),
    ];
    let order: Vec<String> = CLAUSES
        .iter()
        .filter_map(|(skills, separator, tail)| {
            let present: Vec<String> = skills
                .iter()
                .filter(|(name, _)| enabled.iter().any(|entry| entry.name == *name))
                .map(|(name, note)| format!("{name}{note}"))
                .collect();
            (!present.is_empty()).then(|| format!("{}{tail}", present.join(separator)))
        })
        .collect();
    let mut usage =
        "Skills: before acting, call activate_skill for every skill whose description matches."
            .to_string();
    if !order.is_empty() {
        usage.push_str(&format!(" Order: {}.", order.join("; ")));
    }
    usage
}

/// Như [`build_skills_catalog`] nhưng `lazy = true` (CT3a) chỉ ghi tên + câu
/// đầu của description (≤ 160 ký tự) và nhắc gọi `activate_skill` để nạp
/// đầy đủ; ngân sách token và footer omission giữ nguyên.
#[must_use]
pub fn build_skills_catalog_with(
    discovery: &SkillDiscovery,
    context_window: u64,
    lazy: bool,
) -> CatalogBuildResult {
    let budget_tokens = catalog_budget_tokens(context_window);
    let enabled: Vec<&SkillEntry> = discovery.enabled_skills().collect();
    if enabled.is_empty() || budget_tokens == 0 {
        return CatalogBuildResult {
            text: None,
            included: 0,
            omitted: enabled.len(),
            estimated_tokens: 0,
            budget_tokens,
        };
    }

    let usage = catalog_usage(&enabled);
    let header = if lazy {
        format!(
            "## Agent Skills\n\n\
             Descriptions below are abbreviated to one short sentence; call activate_skill to load a skill's full instructions. \
             {usage}"
        )
    } else {
        format!("## Agent Skills\n\n{usage}")
    };
    let total = enabled.len();
    // Bundled first (stable partition), then the rest in discovery order.
    let mut ordered: Vec<&SkillEntry> = Vec::with_capacity(total);
    ordered.extend(
        enabled
            .iter()
            .copied()
            .filter(|entry| entry.source == SkillSource::Bundled),
    );
    ordered.extend(
        enabled
            .iter()
            .copied()
            .filter(|entry| entry.source != SkillSource::Bundled),
    );
    let mut body = header;
    let mut included = 0usize;
    let mut skipped = 0usize;

    for (idx, skill) in ordered.iter().enumerate() {
        let clean_desc = if lazy {
            lazy_description(&skill.description)
        } else {
            sanitize_single_line(&skill.description)
        };
        let line = format!("\n- **{}**: {clean_desc}", skill.name);
        let remaining_after = total - (idx + 1);
        // Reserve room for the omission footer at its eventual size: entries
        // still to come could all be skipped on top of those already skipped.
        let footer_bytes = if remaining_after + skipped > 0 {
            omission_footer(remaining_after + skipped).len()
        } else {
            0
        };
        let candidate_bytes = body.len() + line.len() + footer_bytes;
        if estimate_tokens(candidate_bytes as u64) <= budget_tokens {
            body.push_str(&line);
            included += 1;
        } else {
            // Skip this entry and keep trying later (shorter) ones.
            skipped += 1;
        }
    }

    let omitted = total - included;
    if omitted > 0 {
        let footer = omission_footer(omitted);
        if estimate_tokens((body.len() + footer.len()) as u64) <= budget_tokens {
            body.push_str(&footer);
        } else if included == 0 {
            // Even header + omission notice exceeded a tiny window; emit only what fits.
            let compact = format!("(Omitted {omitted} enabled skill(s) due to context budget.)");
            if estimate_tokens(compact.len() as u64) <= budget_tokens {
                let estimated_tokens = estimate_tokens(compact.len() as u64);
                return CatalogBuildResult {
                    text: Some(compact),
                    included: 0,
                    omitted,
                    estimated_tokens,
                    budget_tokens,
                };
            }
            return CatalogBuildResult {
                text: None,
                included: 0,
                omitted,
                estimated_tokens: 0,
                budget_tokens,
            };
        }
    }

    let estimated_tokens = estimate_tokens(body.len() as u64);
    CatalogBuildResult {
        text: Some(body),
        included,
        omitted,
        estimated_tokens,
        budget_tokens,
    }
}

fn omission_footer(omitted: usize) -> String {
    format!("\n\n(Omitted {omitted} additional enabled skill(s) due to context budget.)")
}

fn sanitize_single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Câu đầu của description (CT3a): phần trước `.`/`!`/`?` đầu tiên, một dòng,
/// tối đa 160 ký tự kể cả `…` khi bị cắt.
fn lazy_description(description: &str) -> String {
    const MAX_CHARS: usize = 160;
    let one_line = sanitize_single_line(description);
    let sentence = one_line
        .find(['.', '!', '?'])
        .map_or(one_line.as_str(), |idx| &one_line[..idx]);
    let trimmed = sentence.trim();
    if trimmed.chars().count() <= MAX_CHARS {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(MAX_CHARS - 1).collect();
    out.push('…');
    out
}
