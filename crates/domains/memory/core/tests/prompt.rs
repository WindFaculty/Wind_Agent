//! What the system prompt carries, and how much of it.

use windagent_memory::{
    MAX_INJECTED_MEMORY_TOKENS, add_entry, build_prompt_memory_segment_from_dirs,
    build_prompt_memory_segment_relevant_from_dirs,
};
use windagent_memory_api::{MemoryScope, MemorySource};
use windagent_text::estimate_tokens;

#[test]
fn prompt_budget_enforces_2500_cap_split_and_unused_budget_transfer() {
    let dir = tempfile::tempdir().expect("temp dir");
    let user_dir = dir.path().join("user");
    let ws_dir = dir.path().join("workspace");
    std::fs::create_dir_all(&user_dir).expect("user dir");
    std::fs::create_dir_all(&ws_dir).expect("ws dir");

    // 1. Both stores exceed base caps (1,000 user / 1,500 workspace):
    //    split holds at <= 1,000 for user and <= 1,500 for workspace, total <= 2,500.
    let big_user = "U ".repeat(4_000); // ~8,000 chars (~2,000 tokens)
    let big_ws = "W ".repeat(5_000); // ~10,000 chars (~2,500 tokens)
    std::fs::write(user_dir.join("MEMORY.md"), &big_user).expect("write user md");
    std::fs::write(ws_dir.join("MEMORY.md"), &big_ws).expect("write ws md");

    let segment =
        build_prompt_memory_segment_from_dirs(&user_dir, &ws_dir).expect("combined memory segment");
    let total_tokens = estimate_tokens(segment.len() as u64);
    assert!(
        total_tokens <= 2_500,
        "total injected tokens {total_tokens} exceeded 2,500"
    );
    let user_pos = segment
        .find("## Bộ nhớ người dùng")
        .expect("user header present");
    let ws_pos = segment
        .find("## Bộ nhớ workspace")
        .expect("workspace header present");
    assert!(
        user_pos < ws_pos,
        "user block must precede workspace block per DES-G5-206"
    );
    let user_part = segment[user_pos..ws_pos].trim_end();
    let ws_part = &segment[ws_pos..];
    assert!(
        estimate_tokens(user_part.len() as u64) <= 1_000,
        "user block {} exceeded 1,000 tokens",
        estimate_tokens(user_part.len() as u64)
    );
    assert!(
        estimate_tokens(ws_part.len() as u64) <= 1_500,
        "workspace block {} exceeded 1,500 tokens",
        estimate_tokens(ws_part.len() as u64)
    );

    // 2. Small user (~50 tokens) + huge workspace -> unused user budget moves to workspace (> 1,500 tokens).
    std::fs::write(user_dir.join("MEMORY.md"), "- Always prefer Vietnamese.").expect("small user");
    std::fs::write(ws_dir.join("MEMORY.md"), &big_ws).expect("big ws");
    let transferred_to_ws = build_prompt_memory_segment_from_dirs(&user_dir, &ws_dir)
        .expect("segment with workspace transfer");
    assert!(estimate_tokens(transferred_to_ws.len() as u64) <= 2_500);
    let ws_idx = transferred_to_ws
        .find("## Bộ nhớ workspace")
        .expect("ws header");
    let ws_block_tokens = estimate_tokens(transferred_to_ws[ws_idx..].len() as u64);
    assert!(
        ws_block_tokens > 1_500,
        "expected unused user budget to expand workspace block beyond 1,500 tokens, got {ws_block_tokens}"
    );
    assert!(transferred_to_ws.contains("Always prefer Vietnamese."));

    // 3. Big user + small workspace (~50 tokens) -> unused workspace budget moves to user (> 1,000 tokens).
    std::fs::write(user_dir.join("MEMORY.md"), &big_user).expect("big user");
    std::fs::write(ws_dir.join("MEMORY.md"), "- Use cargo test --locked.").expect("small ws");
    let transferred_to_user = build_prompt_memory_segment_from_dirs(&user_dir, &ws_dir)
        .expect("segment with user transfer");
    assert!(estimate_tokens(transferred_to_user.len() as u64) <= 2_500);
    let ws_idx = transferred_to_user
        .find("## Bộ nhớ workspace")
        .expect("ws header");
    let user_block_tokens = estimate_tokens(transferred_to_user[..ws_idx].trim_end().len() as u64);
    assert!(
        user_block_tokens > 1_000,
        "expected unused workspace budget to expand user block beyond 1,000 tokens, got {user_block_tokens}"
    );
    assert!(transferred_to_user.contains("Use cargo test --locked."));
}

#[test]
fn memory_relevance_filters_blocks_falls_back_and_respects_budget() {
    let dir = tempfile::tempdir().expect("temp dir");
    let user_dir = dir.path().join("user");
    let ws_dir = dir.path().join("workspace");
    std::fs::create_dir_all(&user_dir).expect("user dir");
    std::fs::create_dir_all(&ws_dir).expect("ws dir");

    // Rendered MEMORY.md: các entry `- ` liền nhau, không dòng trống.
    add_entry(
        &ws_dir,
        MemoryScope::Workspace,
        "Dùng cargo test --locked trước khi commit.",
        None,
        MemorySource::User,
        false,
    )
    .expect("entry 1");
    add_entry(
        &ws_dir,
        MemoryScope::Workspace,
        "Luôn viết commit message bằng tiếng Anh.",
        None,
        MemorySource::User,
        false,
    )
    .expect("entry 2");

    let relevant = build_prompt_memory_segment_relevant_from_dirs(
        &user_dir,
        &ws_dir,
        "Sửa lỗi cargo test bị fail",
    )
    .expect("relevant segment");
    assert!(relevant.contains("cargo test --locked"), "{relevant}");
    assert!(!relevant.contains("commit message"), "{relevant}");

    // Cờ tắt (hàm cũ) vẫn tiêm cả hai entry như cũ.
    let full = build_prompt_memory_segment_from_dirs(&user_dir, &ws_dir).expect("full segment");
    assert!(full.contains("cargo test --locked"));
    assert!(full.contains("commit message"));

    // Query rỗng → fallback bản đầy đủ.
    assert_eq!(
        build_prompt_memory_segment_relevant_from_dirs(&user_dir, &ws_dir, "   "),
        Some(full.clone())
    );
    // Không khối nào khớp → None (không tiêm memory).
    assert_eq!(
        build_prompt_memory_segment_relevant_from_dirs(&user_dir, &ws_dir, "zzzqqq"),
        None
    );

    // Điểm cao lên trước: khối khớp 2 từ xếp trước khối khớp 1 từ.
    std::fs::write(
        ws_dir.join("MEMORY.md"),
        "- chỉ có alpha trong khối này.\n- có cả alpha và beta trong khối này.\n",
    )
    .expect("write ordered md");
    let ordered = build_prompt_memory_segment_relevant_from_dirs(&user_dir, &ws_dir, "alpha beta")
        .expect("ordered segment");
    let alpha_pos = ordered.find("chỉ có alpha").expect("alpha block");
    let both_pos = ordered.find("có cả alpha và beta").expect("both block");
    assert!(both_pos < alpha_pos, "{ordered}");

    // Tôn trọng ngân sách token: nhiều khối khớp vẫn bị cắt ≤ 2,500 token.
    let big = "- budgetkeyword ".repeat(2_000);
    std::fs::write(ws_dir.join("MEMORY.md"), big).expect("write big md");
    let capped =
        build_prompt_memory_segment_relevant_from_dirs(&user_dir, &ws_dir, "budgetkeyword")
            .expect("capped segment");
    assert!(
        estimate_tokens(capped.len() as u64) <= MAX_INJECTED_MEMORY_TOKENS,
        "relevant memory exceeded budget: {}",
        estimate_tokens(capped.len() as u64)
    );
}
