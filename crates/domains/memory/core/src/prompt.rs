//! The part of the system prompt that carries what is remembered.

use std::path::Path;

use windagent_text::estimate_tokens;

use crate::store::read_sanitized_memory_md;
use crate::text::truncate_to_tokens;

/// Total injected memory token cap across both scopes (DES-G5-206, NFR-M3A-005).
pub const MAX_INJECTED_MEMORY_TOKENS: u64 = 2_500;
/// Base injection budget for workspace memory (DES-G5-206).
pub const WORKSPACE_INJECT_BASE_TOKENS: u64 = 1_500;
/// Base injection budget for user memory (DES-G5-206).
pub const USER_INJECT_BASE_TOKENS: u64 = 1_000;
const USER_BLOCK_HEADER: &str = "## Bộ nhớ người dùng (user)\n\n";
const WORKSPACE_BLOCK_HEADER: &str = "## Bộ nhớ workspace (workspace)\n\n";

#[must_use]
pub fn build_prompt_memory_segment_from_dirs(
    user_dir: &Path,
    workspace_dir: &Path,
) -> Option<String> {
    let user_raw = read_sanitized_memory_md(user_dir);
    let ws_raw = read_sanitized_memory_md(workspace_dir);
    assemble_memory_segment(user_raw, ws_raw)
}

#[must_use]
pub fn build_prompt_memory_segment_relevant_from_dirs(
    user_dir: &Path,
    workspace_dir: &Path,
    query: &str,
) -> Option<String> {
    if query.trim().is_empty() {
        return build_prompt_memory_segment_from_dirs(user_dir, workspace_dir);
    }
    let tokens = query_tokens(query);
    if tokens.is_empty() {
        return None;
    }
    let user_body =
        read_sanitized_memory_md(user_dir).and_then(|raw| relevant_memory_body(&raw, &tokens));
    let ws_body =
        read_sanitized_memory_md(workspace_dir).and_then(|raw| relevant_memory_body(&raw, &tokens));
    assemble_memory_segment(user_body, ws_body)
}

fn query_tokens(query: &str) -> Vec<String> {
    let mut tokens: Vec<String> = Vec::new();
    for word in query.to_lowercase().split(|c: char| !c.is_alphanumeric()) {
        if word.chars().count() >= 3 && !tokens.iter().any(|seen| seen == word) {
            tokens.push(word.to_string());
        }
    }
    tokens
}

struct MemoryBlock {
    heading: Option<String>,
    body: String,
}

impl MemoryBlock {
    fn render(&self) -> String {
        match &self.heading {
            Some(heading) => format!("{heading}\n{}", self.body),
            None => self.body.clone(),
        }
    }
}

/// Tách mỗi `MEMORY.md` thành khối theo dòng trống; heading gần nhất gắn với
/// khối, và mỗi dòng list (`- `/`* `) là một khối riêng để lọc theo từng
/// entry memory.
fn memory_blocks(text: &str) -> Vec<MemoryBlock> {
    fn flush(blocks: &mut Vec<MemoryBlock>, current: &mut Vec<String>, heading: &Option<String>) {
        if !current.is_empty() {
            let body = current.join("\n").trim().to_string();
            if !body.is_empty() {
                blocks.push(MemoryBlock {
                    heading: heading.clone(),
                    body,
                });
            }
            current.clear();
        }
    }
    let mut blocks = Vec::new();
    let mut heading: Option<String> = None;
    let mut current: Vec<String> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            flush(&mut blocks, &mut current, &heading);
            continue;
        }
        if trimmed.starts_with('#') {
            flush(&mut blocks, &mut current, &heading);
            heading = Some(trimmed.to_string());
            continue;
        }
        let is_list_item = trimmed.starts_with("- ") || trimmed.starts_with("* ");
        if is_list_item && !current.is_empty() {
            flush(&mut blocks, &mut current, &heading);
        }
        current.push(trimmed.to_string());
    }
    flush(&mut blocks, &mut current, &heading);
    blocks
}

fn relevant_memory_body(raw: &str, tokens: &[String]) -> Option<String> {
    let mut scored: Vec<(usize, usize, String)> = Vec::new();
    for (index, block) in memory_blocks(raw).into_iter().enumerate() {
        let rendered = block.render();
        let lower = rendered.to_lowercase();
        let words: Vec<&str> = lower
            .split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .collect();
        let score = tokens
            .iter()
            .filter(|token| words.contains(&token.as_str()))
            .count();
        if score > 0 {
            scored.push((score, index, rendered));
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    (!scored.is_empty()).then(|| {
        scored
            .into_iter()
            .map(|(_, _, text)| text)
            .collect::<Vec<_>>()
            .join("\n\n")
    })
}

fn assemble_memory_segment(user_raw: Option<String>, ws_raw: Option<String>) -> Option<String> {
    let user_full = user_raw.map(|body| format!("{USER_BLOCK_HEADER}{body}"));
    let ws_full = ws_raw.map(|body| format!("{WORKSPACE_BLOCK_HEADER}{body}"));

    let user_tokens = user_full
        .as_ref()
        .map_or(0, |text| estimate_tokens(text.len() as u64));
    let ws_tokens = ws_full
        .as_ref()
        .map_or(0, |text| estimate_tokens(text.len() as u64));

    let both_present = user_full.is_some() && ws_full.is_some();
    let join_reserve = if both_present { 2 } else { 0 };
    let usable_total = MAX_INJECTED_MEMORY_TOKENS.saturating_sub(join_reserve);

    let (user_budget, ws_budget) = if user_tokens <= USER_INJECT_BASE_TOKENS
        && ws_tokens <= WORKSPACE_INJECT_BASE_TOKENS
        && user_tokens.saturating_add(ws_tokens) <= usable_total
    {
        (user_tokens, ws_tokens)
    } else if ws_tokens < WORKSPACE_INJECT_BASE_TOKENS {
        (usable_total.saturating_sub(ws_tokens), ws_tokens)
    } else if user_tokens < USER_INJECT_BASE_TOKENS {
        (user_tokens, usable_total.saturating_sub(user_tokens))
    } else {
        (
            USER_INJECT_BASE_TOKENS,
            usable_total.saturating_sub(USER_INJECT_BASE_TOKENS),
        )
    };

    let mut sections = Vec::new();
    if let Some(user_text) = user_full {
        let trimmed = truncate_to_tokens(&user_text, user_budget);
        if !trimmed.trim().is_empty() {
            sections.push(trimmed);
        }
    }
    if let Some(ws_text) = ws_full {
        let trimmed = truncate_to_tokens(&ws_text, ws_budget);
        if !trimmed.trim().is_empty() {
            sections.push(trimmed);
        }
    }
    if sections.is_empty() {
        return None;
    }
    let joined = sections.join("\n\n");
    let final_text = truncate_to_tokens(&joined, MAX_INJECTED_MEMORY_TOKENS);
    if final_text.trim().is_empty() {
        None
    } else {
        Some(final_text)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::store::MEMORY_MD_FILE;

    #[test]
    fn budget_split_and_transfer_never_exceed_2500_tokens() {
        let user_dir = tempfile::tempdir().unwrap();
        let ws_dir = tempfile::tempdir().unwrap();

        // Both large: workspace <= 1500, user <= 1000, total <= 2500.
        let large_ws = "- workspace rule line\n".repeat(400);
        let large_user = "- user preference line\n".repeat(400);
        fs::write(ws_dir.path().join(MEMORY_MD_FILE), &large_ws).unwrap();
        fs::write(user_dir.path().join(MEMORY_MD_FILE), &large_user).unwrap();

        let both = build_prompt_memory_segment_from_dirs(user_dir.path(), ws_dir.path()).unwrap();
        let total_tokens = estimate_tokens(both.len() as u64);
        assert!(
            total_tokens <= MAX_INJECTED_MEMORY_TOKENS,
            "total={total_tokens}"
        );

        let ws_idx = both.find(WORKSPACE_BLOCK_HEADER).expect("workspace block");
        let user_part = &both[..ws_idx];
        let ws_part = &both[ws_idx..];
        let user_part_tokens = estimate_tokens(user_part.trim_end().len() as u64);
        let ws_part_tokens = estimate_tokens(ws_part.len() as u64);
        assert!(
            user_part_tokens <= USER_INJECT_BASE_TOKENS,
            "user_part_tokens={user_part_tokens}"
        );
        assert!(
            ws_part_tokens <= WORKSPACE_INJECT_BASE_TOKENS,
            "ws_part_tokens={ws_part_tokens}"
        );
        assert!(user_part_tokens >= 900);
        assert!(ws_part_tokens >= 1400);

        // Empty workspace -> unused 1500 transfers to user (up to 2500).
        fs::remove_file(ws_dir.path().join(MEMORY_MD_FILE)).unwrap();
        let user_only =
            build_prompt_memory_segment_from_dirs(user_dir.path(), ws_dir.path()).unwrap();
        let user_only_tokens = estimate_tokens(user_only.len() as u64);
        assert!(user_only_tokens <= MAX_INJECTED_MEMORY_TOKENS);
        assert!(
            user_only_tokens > 2_000,
            "expected unused workspace budget transfer, got {user_only_tokens}"
        );

        // Small user (100 bytes) + large workspace -> workspace gets > 2,000 tokens.
        fs::write(user_dir.path().join(MEMORY_MD_FILE), "- short user rule").unwrap();
        fs::write(ws_dir.path().join(MEMORY_MD_FILE), &large_ws).unwrap();
        let ws_expanded =
            build_prompt_memory_segment_from_dirs(user_dir.path(), ws_dir.path()).unwrap();
        let ws_expanded_tokens = estimate_tokens(ws_expanded.len() as u64);
        assert!(ws_expanded_tokens <= MAX_INJECTED_MEMORY_TOKENS);
        assert!(
            ws_expanded_tokens > 2_000,
            "expected unused user budget transfer, got {ws_expanded_tokens}"
        );
    }
}
