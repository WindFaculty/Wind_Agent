//! F4 (TASK-G5-005) agent-level integration tests:
//! - Source discovery (workspace, profile, bundled), precedence, deduplication, and invalid frontmatter handling
//! - Catalog token budget (NFR-M3A-004) with 100 generated skills & system prompt injection
//! - `activate_skill`: body + supporting file list (<= 100 + truncated), path traversal
//!   (`..`, absolute, Windows junction), 32 KiB chunking with `next_offset`, binary refusal,
//!   untrusted wrapping, no CAS `content_ref`, and `SkillActivated` event emission.

use windagent_agent_testkit as common;

use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use common::*;
use serde_json::{Value, json};
use windagent_agent::session::{Session, SessionParams};
use windagent_disk::Sha256Hex;
use windagent_extension_api::{SkillDiscovery, SkillEntry};
use windagent_extension_api::{SkillSource, SkillStateEntry, SkillsSettings};
use windagent_session_api::{ContentBlock, SessionUpdate, TurnState};
use windagent_skill::BUNDLED_SKILLS;
use windagent_skill::{
    MAX_CATALOG_TOKENS, SKILL_CHUNK_BYTES, build_skills_catalog, catalog_budget_tokens,
    discover_skills, parse_skill_markdown, render_skill_markdown,
};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn write_skill(base_dir: &Path, folder: &str, content: &str) {
    let dir = base_dir.join(folder);
    fs::create_dir_all(&dir).expect("create skill dir");
    fs::write(dir.join("SKILL.md"), content).expect("write SKILL.md");
}

async fn new_session(
    fixture: &Fixture,
    context_window: u64,
) -> (Arc<Session>, Arc<windagent_agent_api::sink::MemorySink>) {
    let sink = Arc::new(windagent_agent_api::sink::MemorySink::new());
    let session = Session::create(SessionParams {
        services: services(),
        workspace: fixture.workspace.clone(),
        model_ref: model_ref("mock-1"),
        title: Some("skills-test".to_string()),
        kind: windagent_session_api::log::SessionKind::Main,
        parent_session_id: None,
        sink: sink.clone(),
        workspace_sink: Arc::new(windagent_agent_api::sink::MemoryWorkspaceSink::new()),
        log_path: Some(fixture.log_path.clone()),
        log_dir: None,
        record_workspace_id: None,
        context_window: Some(context_window),
        max_steps: None,
        summary_model: None,
        mode: None,
        context: None,
    })
    .await
    .expect("create session");
    (session, sink)
}

fn prompt_blocks(text: &str) -> Vec<ContentBlock> {
    vec![ContentBlock::Text {
        text: text.to_string(),
    }]
}

#[test]
fn discovery_precedence_dedup_and_invalid_frontmatter_reporting() {
    let fixture = fixture(&[(".gitignore", ".agents/\n.claude/\n")]);
    let ws = fixture.workspace.display_root();
    let profile = fixture.workspace.profile();

    // Same name `shared` across all three sources: workspace_agents must win.
    write_skill(
        &ws.join(".agents/skills"),
        "shared",
        &render_skill_markdown("shared", "From workspace .agents", "agents body"),
    );
    write_skill(
        &ws.join(".claude/skills"),
        "shared",
        &render_skill_markdown("shared", "From workspace .claude", "claude body"),
    );
    write_skill(
        &profile.skills_installed_dir(),
        "shared",
        &render_skill_markdown("shared", "From profile installed", "profile body"),
    );

    // Same name `claude-wins` in .claude/skills and profile: workspace_claude must win.
    write_skill(
        &ws.join(".claude/skills"),
        "claude-wins",
        &render_skill_markdown("claude-wins", "Claude workspace skill", "claude body"),
    );
    write_skill(
        &profile.skills_authored_dir(),
        "claude-wins",
        &render_skill_markdown("claude-wins", "Profile authored skill", "authored body"),
    );

    // Unique profile authored skill.
    write_skill(
        &profile.skills_authored_dir(),
        "profile-only",
        &render_skill_markdown("profile-only", "Only in profile", "profile only body"),
    );

    // Invalid skills:
    // 1. Name mismatch with folder in .agents/skills (must NOT shadow valid profile skill `mismatch-valid`!)
    write_skill(
        &ws.join(".agents/skills"),
        "mismatch-valid",
        "---\nname: wrong-name\ndescription: Wrong folder name\n---\nbody\n",
    );
    write_skill(
        &profile.skills_authored_dir(),
        "mismatch-valid",
        &render_skill_markdown("mismatch-valid", "Valid profile fallback", "valid body"),
    );

    // 2. Multiline list value in frontmatter.
    write_skill(
        &ws.join(".claude/skills"),
        "bad-multiline",
        "---\nname: bad-multiline\ndescription: Valid desc\ntags:\n  - a\n  - b\n---\nbody\n",
    );

    // 3. Missing description.
    write_skill(
        &profile.skills_installed_dir(),
        "missing-desc",
        "---\nname: missing-desc\n---\nbody\n",
    );

    // 4. Name > 64 chars.
    let long_name = "x".repeat(65);
    write_skill(
        &profile.skills_authored_dir(),
        &long_name,
        &format!("---\nname: {long_name}\ndescription: Too long name\n---\nbody\n"),
    );

    // 5. Description > 1024 chars.
    let long_desc = "d".repeat(1025);
    write_skill(
        &ws.join(".agents/skills"),
        "too-long-desc",
        &format!("---\nname: too-long-desc\ndescription: {long_desc}\n---\nbody\n"),
    );

    // Disable `profile-only` through HostSettings.skills.
    let settings = SkillsSettings {
        states: vec![SkillStateEntry {
            name: "profile-only".to_string(),
            source: SkillSource::Profile,
            workspace_id: None,
            enabled: false,
        }],
    };

    let discovery = discover_skills(
        Some(ws),
        Some(fixture.workspace.id()),
        profile,
        Some(&settings),
    );

    // Precedence winner for `shared` is WorkspaceAgents; the other two are shadowed.
    let shared_winner = discovery.find_enabled("shared").expect("shared enabled");
    assert_eq!(shared_winner.source, SkillSource::WorkspaceAgents);
    assert_eq!(shared_winner.description, "From workspace .agents");
    let shared_shadowed: Vec<_> = discovery
        .entries
        .iter()
        .filter(|e| e.name == "shared" && e.shadowed)
        .collect();
    assert_eq!(shared_shadowed.len(), 2);

    // Precedence winner for `claude-wins` is WorkspaceClaude; profile is shadowed.
    let claude_winner = discovery
        .find_enabled("claude-wins")
        .expect("claude-wins enabled");
    assert_eq!(claude_winner.source, SkillSource::WorkspaceClaude);
    assert!(
        discovery
            .entries
            .iter()
            .any(|e| e.name == "claude-wins" && e.source == SkillSource::Profile && e.shadowed)
    );

    // Disabled skill is present in entries with enabled=false, never in enabled_skills.
    assert!(discovery.find_enabled("profile-only").is_none());
    assert!(
        discovery
            .entries
            .iter()
            .any(|e| e.name == "profile-only" && !e.enabled && !e.shadowed)
    );

    // Invalid higher-precedence skill did NOT shadow the valid lower-precedence skill.
    let fallback = discovery
        .find_enabled("mismatch-valid")
        .expect("valid profile fallback must load");
    assert_eq!(fallback.source, SkillSource::Profile);

    // All 5 invalid skills are reported with errors and never loaded.
    assert_eq!(
        discovery.invalid.len(),
        5,
        "invalid: {:?}",
        discovery.invalid
    );
    for invalid_name in [
        "mismatch-valid",
        "bad-multiline",
        "missing-desc",
        long_name.as_str(),
        "too-long-desc",
    ] {
        assert!(
            discovery
                .invalid
                .iter()
                .any(|i| i.name == invalid_name && !i.error.is_empty()),
            "expected invalid report for {invalid_name}"
        );
    }
    assert!(discovery.find_enabled("bad-multiline").is_none());
    assert!(discovery.find_enabled("missing-desc").is_none());
    assert!(discovery.find_enabled("too-long-desc").is_none());

    // Summaries include invalid skills with enabled=false and [invalid] error tag.
    let summaries = discovery.to_summaries();
    let bad_summary = summaries
        .iter()
        .find(|s| s.name == "bad-multiline")
        .expect("invalid skill in skills/list summary");
    assert!(!bad_summary.enabled);
    assert!(bad_summary.description.starts_with("[invalid]"));
}

#[test]
fn catalog_stays_within_nfr_m3a_004_budget_with_100_generated_skills() {
    let fixture = fixture(&[]);
    let ws = fixture.workspace.display_root();
    let profile = fixture.workspace.profile();

    // Generate 100 skills across all three sources with substantial descriptions (~420 chars each)
    // so the combined catalog exceeds both the 2% window budget at 128K and the 10,000-token cap at 1M.
    let long_clause = "Guides step-by-step code analysis, verification checklists, safe refactoring patterns, error diagnostics, and release readiness checks for production services.";
    for i in 0..100usize {
        let name = format!("gen-skill-{i:03}");
        let desc = format!(
            "Skill #{i:03}: {long_clause} {long_clause} Focus area module-{i:03} with strict invariants and deterministic output."
        );
        assert!(desc.len() <= 1024);
        let target_dir = match i % 3 {
            0 => ws.join(".agents/skills"),
            1 => ws.join(".claude/skills"),
            _ => profile.skills_authored_dir(),
        };
        write_skill(
            &target_dir,
            &name,
            &render_skill_markdown(&name, &desc, "# Body\n"),
        );
    }

    let discovery = discover_skills(Some(ws), Some(fixture.workspace.id()), profile, None);
    // 100 generated skills + the 14 bundled ones appended by discovery.
    assert_eq!(discovery.enabled_skills().count(), 114);
    assert!(discovery.invalid.is_empty());

    // 1. Standard 128,000 context window: budget = min(2% * 128,000 = 2,560, 10,000) = 2,560 tokens.
    let ctx_128k = 128_000u64;
    let res_128k = build_skills_catalog(&discovery, ctx_128k);
    assert_eq!(res_128k.budget_tokens, 2_560);
    assert_eq!(res_128k.included + res_128k.omitted, 114);
    assert!(res_128k.included > 0, "must include some skills");
    assert!(
        res_128k.omitted > 0,
        "100 skills must trigger truncation at 128K"
    );
    assert!(
        res_128k.estimated_tokens <= res_128k.budget_tokens,
        "128K catalog exceeded budget: {} > {}",
        res_128k.estimated_tokens,
        res_128k.budget_tokens
    );
    let text_128k = res_128k.text.as_deref().expect("catalog text");
    assert!(
        text_128k.contains(&format!(
            "Omitted {} additional enabled skill(s)",
            res_128k.omitted
        )),
        "omission count missing from catalog: {text_128k}"
    );
    // Verify no entry was cut mid-description: every included generated-skill
    // line ends with the full marker (bundled lines have their own text).
    for line in text_128k
        .lines()
        .filter(|l| l.starts_with("- **gen-skill-"))
    {
        assert!(
            line.ends_with("with strict invariants and deterministic output."),
            "entry was cut mid-description: {line}"
        );
    }

    // 2. Large 1,000,000 context window: 2% is 20,000, hard cap must clamp at 10,000 tokens.
    let ctx_1m = 1_000_000u64;
    assert_eq!(catalog_budget_tokens(ctx_1m), MAX_CATALOG_TOKENS);
    let res_1m = build_skills_catalog(&discovery, ctx_1m);
    assert_eq!(res_1m.budget_tokens, 10_000);
    assert!(
        res_1m.estimated_tokens <= MAX_CATALOG_TOKENS,
        "1M catalog exceeded 10,000 token hard cap: {}",
        res_1m.estimated_tokens
    );
    assert_eq!(res_1m.included + res_1m.omitted, 114);

    // Report raw measurements for NFR-M3A-004 exit verification.
    println!(
        "NFR-M3A-004 measurement (100 generated skills): \
         [context_window={ctx_128k}, budget_tokens={}, measured_tokens={}, bytes={}, included={}, omitted={}] \
         [context_window={ctx_1m}, budget_tokens={}, measured_tokens={}, bytes={}, included={}, omitted={}]",
        res_128k.budget_tokens,
        res_128k.estimated_tokens,
        text_128k.len(),
        res_128k.included,
        res_128k.omitted,
        res_1m.budget_tokens,
        res_1m.estimated_tokens,
        res_1m.text.as_deref().map(str::len).unwrap_or(0),
        res_1m.included,
        res_1m.omitted,
    );
}

#[tokio::test]
async fn activate_skill_body_files_chunking_binary_and_path_traversal_with_junction() {
    let fixture = fixture(&[("README.md", "workspace\n")]);
    let ws = fixture.workspace.display_root().to_path_buf();
    let skill_dir = ws.join(".agents").join("skills").join("mega-skill");
    fs::create_dir_all(skill_dir.join("docs")).expect("docs dir");

    // Create a > 64 KiB body so 32 KiB chunking produces at least 3 chunks.
    let mut long_body = String::new();
    for line in 0..1_200usize {
        long_body.push_str(&format!(
            "Line {line:04}: deterministic skill instructions content for chunking verification.\n"
        ));
    }
    assert!(long_body.len() > SKILL_CHUNK_BYTES * 2);
    write_skill(
        &ws.join(".agents").join("skills"),
        "mega-skill",
        &render_skill_markdown("mega-skill", "Comprehensive skill for testing", &long_body),
    );

    // Create 105 supporting text files (to verify cap at 100 sorted + truncated: true).
    for idx in 0..105usize {
        fs::write(
            skill_dir.join("docs").join(format!("file-{idx:03}.txt")),
            format!("doc {idx}"),
        )
        .expect("write supporting file");
    }

    // Create a large supporting file (> 32 KiB) for file chunking.
    let large_resource = "R".repeat(SKILL_CHUNK_BYTES + 1_234);
    fs::write(skill_dir.join("a-large.txt"), &large_resource).expect("write large resource");

    // Create a binary file.
    fs::write(
        skill_dir.join("a-bin.dat"),
        b"\x89PNG\r\n\x1a\n\x00\x00\x00IHDR",
    )
    .expect("write binary file");

    // Create an outside directory with a secret file and a Windows NTFS junction inside the skill pointing out.
    let outside_dir = tempfile::tempdir().expect("outside dir");
    let outside_secret = outside_dir.path().join("secret.txt");
    fs::write(&outside_secret, "TOP_SECRET_OUTSIDE").expect("write outside secret");

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let junction_path = skill_dir.join("a-escape-junction");
        let status = Command::new("cmd")
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "/d",
                "/s",
                "/c",
                "mklink",
                "/J",
                &junction_path.to_string_lossy(),
                &outside_dir.path().to_string_lossy(),
            ])
            .status()
            .expect("create NTFS junction");
        assert!(status.success(), "mklink /J must succeed on Windows");
    }

    let (session, sink) = new_session(&fixture, 128_000).await;
    let gateway = ScriptedGateway::new();

    // Step 1: activate_skill without path (first chunk), then paginate body via next_offset,
    // test traversal attempts, binary refusal, and large supporting file pagination.
    let abs_escape = outside_secret.to_string_lossy().into_owned();
    gateway.push(tool_calls(&[
        ("activate_skill", json!({ "name": "mega-skill" })),
        (
            "activate_skill",
            json!({ "name": "mega-skill", "path": "../outside.txt" }),
        ),
        (
            "activate_skill",
            json!({ "name": "mega-skill", "path": "docs/../../outside.txt" }),
        ),
        (
            "activate_skill",
            json!({ "name": "mega-skill", "path": abs_escape }),
        ),
        (
            "activate_skill",
            json!({ "name": "mega-skill", "path": "a-escape-junction/secret.txt" }),
        ),
        (
            "activate_skill",
            json!({ "name": "mega-skill", "path": "a-bin.dat" }),
        ),
        (
            "activate_skill",
            json!({ "name": "mega-skill", "path": "a-large.txt" }),
        ),
    ]));
    gateway.push(tool_calls(&[
        (
            "activate_skill",
            json!({ "name": "mega-skill", "offset": SKILL_CHUNK_BYTES }),
        ),
        (
            "activate_skill",
            json!({ "name": "mega-skill", "path": "a-large.txt", "offset": SKILL_CHUNK_BYTES }),
        ),
    ]));
    gateway.push(text_reply("All skill checks done."));

    let turn = session
        .prompt(prompt_blocks("Activate mega-skill"), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);

    // Verify catalog appeared in the model's system prompt.
    let requests = gateway.requests();
    assert!(!requests.is_empty());
    assert!(
        requests[0].system.contains("## Agent Skills"),
        "skills catalog missing from system prompt: {}",
        requests[0].system
    );
    assert!(requests[0].system.contains("mega-skill"));

    // Verify SkillActivated notification was emitted exactly once (on offset=0 activation).
    let activated_events: Vec<_> = sink
        .updates()
        .into_iter()
        .filter_map(|n| match n.update {
            SessionUpdate::SkillActivated {
                skill_name,
                source,
                path,
            } => Some((skill_name, source, path)),
            _ => None,
        })
        .collect();
    assert_eq!(activated_events.len(), 1);
    assert_eq!(activated_events[0].0, "mega-skill");
    assert_eq!(activated_events[0].1, SkillSource::WorkspaceAgents);
    assert_eq!(activated_events[0].2, ".agents/skills/mega-skill/SKILL.md");

    // Inspect recorded ToolResult items from the session.
    let tool_results: Vec<(String, bool, Option<_>)> = session
        .items()
        .expect("items")
        .into_iter()
        .filter_map(|(_, item)| match item {
            windagent_agent_api::item::Item::ToolResult {
                tool,
                text,
                is_error,
                content_ref,
                ..
            } if tool == "activate_skill" => Some((text, is_error, content_ref)),
            _ => None,
        })
        .collect();
    assert_eq!(tool_results.len(), 9, "expected 9 activate_skill results");

    // Helper to strip <untrusted ...> wrapper and parse JSON.
    let unwrap_json = |wrapped: &str| -> Value {
        assert!(
            wrapped.starts_with("<untrusted source=\"skill:mega-skill\""),
            "activate_skill output must be wrapped as untrusted: {wrapped}"
        );
        assert!(wrapped.ends_with("</untrusted>"));
        let first_nl = wrapped.find('\n').expect("opening newline");
        let last_nl = wrapped.rfind('\n').expect("closing newline");
        let inner = &wrapped[first_nl + 1..last_nl];
        serde_json::from_str(inner).expect("valid JSON inside untrusted block")
    };

    // Result 0: body chunk 0 + root + 100 sorted supporting files (excluding SKILL.md and junction) + truncated=true + next_offset.
    assert!(!tool_results[0].1, "first activation must succeed");
    assert!(
        tool_results[0].2.is_none(),
        "activate_skill must NEVER return CAS content_ref"
    );
    let r0 = unwrap_json(&tool_results[0].0);
    assert_eq!(r0["name"], "mega-skill");
    assert_eq!(r0["description"], "Comprehensive skill for testing");
    assert!(
        r0["root"]
            .as_str()
            .is_some_and(|s| s.ends_with("mega-skill"))
    );
    assert_eq!(r0["truncated"], true);
    let files = r0["files"].as_array().expect("files array");
    assert_eq!(files.len(), 100);
    assert!(!files.iter().any(|f| f == "SKILL.md"));
    assert!(
        !files
            .iter()
            .any(|f| f.as_str().is_some_and(|s| s.contains("a-escape-junction"))),
        "junction leading outside must not appear in supporting files"
    );
    let file_strs: Vec<&str> = files.iter().map(|f| f.as_str().unwrap()).collect();
    let mut sorted = file_strs.clone();
    sorted.sort();
    assert_eq!(file_strs, sorted, "supporting files must be sorted by path");
    let body_chunk_0 = r0["body"].as_str().expect("body chunk 0");
    assert!(body_chunk_0.len() <= SKILL_CHUNK_BYTES);
    assert_eq!(r0["next_offset"].as_u64(), Some(body_chunk_0.len() as u64));

    // Results 1..=4: path traversal (`..`, nested `..`, absolute, NTFS junction) ALL rejected.
    for (idx, label) in [
        (1, "direct .."),
        (2, "nested .."),
        (3, "absolute path"),
        (4, "NTFS junction"),
    ] {
        assert!(
            tool_results[idx].1,
            "{label} must be rejected, got: {}",
            tool_results[idx].0
        );
        assert!(
            !tool_results[idx].0.contains("TOP_SECRET_OUTSIDE"),
            "{label} leaked outside content"
        );
    }

    // Result 5: binary file refused with message.
    assert!(tool_results[5].1, "binary file must be refused");
    assert!(
        tool_results[5].0.to_lowercase().contains("binary"),
        "binary refusal must explain binary: {}",
        tool_results[5].0
    );

    // Result 6 + Result 8: large supporting file reassembles via next_offset with no CAS content_ref.
    assert!(!tool_results[6].1);
    assert!(tool_results[6].2.is_none());
    let r6 = unwrap_json(&tool_results[6].0);
    assert_eq!(r6["description"], "Comprehensive skill for testing");
    assert_eq!(r6["next_offset"].as_u64(), Some(SKILL_CHUNK_BYTES as u64));
    assert!(!tool_results[8].1);
    assert!(tool_results[8].2.is_none());
    let r8 = unwrap_json(&tool_results[8].0);
    assert!(r8.get("next_offset").is_none());
    let combined_resource = format!(
        "{}{}",
        r6["content"].as_str().unwrap(),
        r8["content"].as_str().unwrap()
    );
    assert_eq!(combined_resource, large_resource);

    // Result 7: body chunk 1 continues from SKILL_CHUNK_BYTES and has next_offset for chunk 2.
    assert!(!tool_results[7].1);
    assert!(tool_results[7].2.is_none());
    let r7 = unwrap_json(&tool_results[7].0);
    let body_chunk_1 = r7["body"].as_str().unwrap();
    assert_eq!(
        format!("{body_chunk_0}{body_chunk_1}"),
        &long_body[..body_chunk_0.len() + body_chunk_1.len()]
    );
    assert!(r7["next_offset"].as_u64().is_some());
}

#[test]
fn oversize_skill_md_is_invalid_without_aborting_discovery() {
    let fixture = fixture(&[]);
    let ws = fixture.workspace.display_root();
    let profile = fixture.workspace.profile();

    let huge = format!(
        "---\nname: huge-skill\ndescription: Huge skill\n---\n{}",
        "x".repeat(300 * 1024)
    );
    assert!(huge.len() > 256 * 1024);
    write_skill(&ws.join(".agents/skills"), "huge-skill", &huge);
    write_skill(
        &ws.join(".agents/skills"),
        "small-skill",
        &render_skill_markdown("small-skill", "Small valid skill", "small body"),
    );

    let discovery = discover_skills(Some(ws), Some(fixture.workspace.id()), profile, None);

    let invalid = discovery
        .invalid
        .iter()
        .find(|i| i.name == "huge-skill")
        .expect("oversize skill reported invalid");
    assert_eq!(invalid.error, "SKILL.md lớn hơn 256 KiB");
    assert!(discovery.find_enabled("huge-skill").is_none());
    let small = discovery
        .find_enabled("small-skill")
        .expect("other skills still discovered");
    assert_eq!(small.name, "small-skill");

    let huge_summary = discovery
        .to_summaries()
        .into_iter()
        .find(|s| s.name == "huge-skill")
        .expect("huge skill in summaries");
    assert!(!huge_summary.enabled);
    assert!(
        huge_summary
            .description
            .contains("SKILL.md lớn hơn 256 KiB"),
        "{}",
        huge_summary.description
    );
}

#[tokio::test]
async fn activate_skill_reads_first_chunk_of_5mib_resource_without_reading_whole_file() {
    let fixture = fixture(&[("README.md", "workspace\n")]);
    let ws = fixture.workspace.display_root().to_path_buf();
    let skill_dir = ws.join(".agents").join("skills").join("big-resource-skill");
    write_skill(
        &ws.join(".agents").join("skills"),
        "big-resource-skill",
        &render_skill_markdown("big-resource-skill", "Has a 5 MiB resource", "small body"),
    );
    let big_resource = "x".repeat(5 * 1024 * 1024);
    fs::write(skill_dir.join("big.txt"), &big_resource).expect("write 5 MiB resource");

    let (session, _sink) = new_session(&fixture, 128_000).await;
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[
        (
            "activate_skill",
            json!({ "name": "big-resource-skill", "path": "big.txt" }),
        ),
        (
            "activate_skill",
            json!({ "name": "big-resource-skill", "path": "big.txt", "offset": SKILL_CHUNK_BYTES }),
        ),
    ]));
    gateway.push(text_reply("done"));

    let turn = session
        .prompt(prompt_blocks("Read the big resource"), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);

    let tool_results: Vec<(String, bool, Option<_>)> = session
        .items()
        .expect("items")
        .into_iter()
        .filter_map(|(_, item)| match item {
            windagent_agent_api::item::Item::ToolResult {
                tool,
                text,
                is_error,
                content_ref,
                ..
            } if tool == "activate_skill" => Some((text, is_error, content_ref)),
            _ => None,
        })
        .collect();
    assert_eq!(tool_results.len(), 2);

    let unwrap_json = |wrapped: &str| -> Value {
        let first_nl = wrapped.find('\n').expect("opening newline");
        let last_nl = wrapped.rfind('\n').expect("closing newline");
        serde_json::from_str(&wrapped[first_nl + 1..last_nl]).expect("valid JSON")
    };

    assert!(!tool_results[0].1, "{}", tool_results[0].0);
    assert!(tool_results[0].2.is_none(), "no CAS content_ref allowed");
    let r0 = unwrap_json(&tool_results[0].0);
    let content0 = r0["content"].as_str().expect("first chunk content");
    assert_eq!(content0.len(), SKILL_CHUNK_BYTES);
    assert_eq!(r0["next_offset"].as_u64(), Some(SKILL_CHUNK_BYTES as u64));
    assert_eq!(content0, &big_resource[..SKILL_CHUNK_BYTES]);

    assert!(!tool_results[1].1, "{}", tool_results[1].0);
    assert!(tool_results[1].2.is_none(), "no CAS content_ref allowed");
    let r1 = unwrap_json(&tool_results[1].0);
    let content1 = r1["content"].as_str().expect("second chunk content");
    assert_eq!(content1.len(), SKILL_CHUNK_BYTES);
    assert_eq!(
        r1["next_offset"].as_u64(),
        Some((SKILL_CHUNK_BYTES * 2) as u64)
    );
    assert_eq!(
        content1,
        &big_resource[SKILL_CHUNK_BYTES..SKILL_CHUNK_BYTES * 2]
    );
}

#[test]
fn every_bundled_skill_parses_and_matches_its_folder_name() {
    assert_eq!(BUNDLED_SKILLS.len(), 14);
    let names: Vec<&str> = BUNDLED_SKILLS.iter().map(|(name, _)| *name).collect();
    for expected in [
        "repo-orientation",
        "writing-spec",
        "working-checklist",
        "test-first-bugfix",
        "systematic-debugging",
        "scope-discipline",
        "verification-before-completion",
        "requesting-review",
        "time-and-budget",
    ] {
        assert!(
            names.contains(&expected),
            "missing bundled skill {expected}"
        );
    }
    for &(folder, raw) in BUNDLED_SKILLS {
        let parsed = parse_skill_markdown(raw, Some(folder))
            .unwrap_or_else(|error| panic!("bundled skill {folder} must parse: {error}"));
        assert_eq!(parsed.frontmatter.name, folder);
        assert!(
            !parsed.body.trim().is_empty(),
            "bundled {folder} body is empty"
        );
        assert!(
            parsed.frontmatter.description.starts_with("Use when")
                || parsed.frontmatter.description.starts_with("Use at")
                || parsed.frontmatter.description.starts_with("Use throughout"),
            "bundled {folder} description must say when to use it: {}",
            parsed.frontmatter.description
        );
    }
}

#[test]
fn bundled_skills_still_parse() {
    // P4.4 acceptance: cả 9 bundled skill (gồm 5 file P4.4 viết lại) vẫn parse,
    // khớp tên folder, description nói rõ khi dùng, body không rỗng.
    assert_eq!(BUNDLED_SKILLS.len(), 14);
    for &(folder, raw) in BUNDLED_SKILLS {
        let parsed = parse_skill_markdown(raw, Some(folder))
            .unwrap_or_else(|error| panic!("bundled skill {folder} must parse: {error}"));
        assert_eq!(parsed.frontmatter.name, folder);
        assert!(
            !parsed.body.trim().is_empty(),
            "bundled {folder} body is empty"
        );
        assert!(
            parsed.frontmatter.description.starts_with("Use when")
                || parsed.frontmatter.description.starts_with("Use at")
                || parsed.frontmatter.description.starts_with("Use throughout"),
            "bundled {folder} description must say when to use it: {}",
            parsed.frontmatter.description
        );
    }
}

#[test]
fn writing_spec_and_scope_discipline_agree_on_unnamed_callers() {
    // P4.4 acceptance (A4 §3.7 reconciliation): cả hai skill cùng nói
    //   named-by-spec nhận hành vi mới, unnamed giữ nguyên/raises.
    let body_of = |folder: &str| {
        let raw = BUNDLED_SKILLS
            .iter()
            .find(|(name, _)| *name == folder)
            .map(|(_, raw)| *raw)
            .unwrap_or_else(|| panic!("bundled {folder}"));
        parse_skill_markdown(raw, Some(folder))
            .expect("bundled skill must parse")
            .body
    };
    let spec = body_of("writing-spec");
    let scope = body_of("scope-discipline");
    for (label, body) in [("writing-spec", &spec), ("scope-discipline", &scope)] {
        assert!(
            body.contains("unnamed"),
            "{label} phải nói về caller unnamed:\n{body}"
        );
        assert!(
            body.contains("named"),
            "{label} phải nói về caller named:\n{body}"
        );
    }
    // writing-spec không được ra lệnh "update every caller" trần trụi:
    // cụm đó chỉ được xuất hiện trên dòng có kèm điều kiện named.
    for line in spec.lines() {
        if line.contains("update every caller") {
            assert!(
                line.contains("named"),
                "dòng 'update every caller' thiếu điều kiện named: {line}"
            );
        }
    }
}

#[test]
fn requesting_review_skill_v2_describes_marker_and_rulings() {
    // P5.2: requesting-review v2 phải mô tả đúng giao thức request_review —
    // khi nào gọi, marker nghĩa là gì, và ngữ pháp REVIEW RULING (CT-5) —
    // thay cho cách dispatch thủ công cũ qua spawn_agent.
    let raw = BUNDLED_SKILLS
        .iter()
        .find(|(name, _)| *name == "requesting-review")
        .map(|(_, raw)| *raw)
        .expect("bundled requesting-review skill");
    let parsed = parse_skill_markdown(raw, Some("requesting-review"))
        .expect("requesting-review v2 must parse");
    assert!(
        parsed.frontmatter.description.starts_with("Use when"),
        "{}",
        parsed.frontmatter.description
    );
    let body = &parsed.body;
    for needle in [
        "`request_review`",
        "REVIEW rev=",
        "verdict=ready",
        "verdict=fix-first",
        "verdict=invalid",
        "pre_existing=",
        "raw=",
        "REVIEW RULING F1: false-positive because \"<verbatim spec quote>\"",
        "REVIEW RULING F2: fixed-by `<command>`",
        "REVIEW RULING F3: deferred: <reason>",
        "REVIEW SKIPPED: <reason>",
        "at least 20 characters",
    ] {
        assert!(
            body.contains(needle),
            "skill body missing {needle:?}:\n{body}"
        );
    }
    assert!(
        !body.contains("spawn_agent"),
        "v2 must not dispatch reviewers by hand:\n{body}"
    );
}

#[test]
fn catalog_at_128k_lists_all_bundled_skills_first_within_budget() {
    let fixture = fixture(&[]);
    let ws = fixture.workspace.display_root();
    let profile = fixture.workspace.profile();
    write_skill(
        &ws.join(".agents/skills"),
        "aaa-workspace",
        &render_skill_markdown(
            "aaa-workspace",
            "Alphabetically first workspace skill",
            "body",
        ),
    );

    let discovery = discover_skills(Some(ws), Some(fixture.workspace.id()), profile, None);
    let res = build_skills_catalog(&discovery, 128_000);
    assert_eq!(res.included, 15, "14 bundled + 1 workspace skill: {res:?}");
    assert_eq!(res.omitted, 0);
    assert!(res.estimated_tokens <= res.budget_tokens);
    let text = res.text.as_deref().expect("catalog text");
    for (name, _) in BUNDLED_SKILLS {
        assert!(
            text.contains(&format!("**{name}**")),
            "bundled skill {name} missing from 128k catalog: {text}"
        );
    }
    let bundled_pos = text.find("**repo-orientation**").expect("bundled line");
    let workspace_pos = text.find("**aaa-workspace**").expect("workspace line");
    assert!(
        bundled_pos < workspace_pos,
        "bundled skills must be ordered before workspace skills: {text}"
    );
}

#[test]
fn workspace_skill_named_like_a_bundled_one_shadows_it() {
    let fixture = fixture(&[]);
    let ws = fixture.workspace.display_root();
    let profile = fixture.workspace.profile();
    write_skill(
        &ws.join(".agents/skills"),
        "writing-spec",
        &render_skill_markdown(
            "writing-spec",
            "Workspace override of the bundled skill",
            "workspace body",
        ),
    );

    let discovery = discover_skills(Some(ws), Some(fixture.workspace.id()), profile, None);
    let winner = discovery
        .find_enabled("writing-spec")
        .expect("shadow winner enabled");
    assert_eq!(winner.source, SkillSource::WorkspaceAgents);
    assert_eq!(
        winner.description,
        "Workspace override of the bundled skill"
    );
    assert!(
        discovery.entries.iter().any(|entry| {
            entry.name == "writing-spec" && entry.source == SkillSource::Bundled && entry.shadowed
        }),
        "bundled writing-spec must be shadowed: {:?}",
        discovery.entries
    );
}

#[test]
fn long_first_description_no_longer_starves_later_catalog_entries() {
    let entry = |name: &str, description: String| SkillEntry {
        name: name.to_string(),
        description,
        source: SkillSource::Profile,
        root: std::path::PathBuf::new(),
        path: format!("skills/{name}/SKILL.md"),
        enabled: true,
        shadowed: false,
        requires_tools: Vec::new(),
    };
    let discovery = SkillDiscovery {
        entries: vec![
            entry("long-skill", "x".repeat(1000)),
            entry("short-skill", "Short later skill.".to_string()),
        ],
        invalid: Vec::new(),
    };

    // 2% of 10,000 = 200 tokens: header + long line overflows, header + short
    // line + omission footer fits, so `continue` must reach the short entry.
    let res = build_skills_catalog(&discovery, 10_000);
    assert_eq!(res.budget_tokens, 200);
    assert_eq!(
        res.included, 1,
        "later short entry must be included: {res:?}"
    );
    assert_eq!(res.omitted, 1);
    assert!(res.estimated_tokens <= res.budget_tokens);
    let text = res.text.as_deref().expect("catalog text");
    assert!(
        text.contains("**short-skill**"),
        "short entry starved by long first entry: {text}"
    );
    assert!(
        !text.contains("**long-skill**"),
        "long entry must be skipped: {text}"
    );
    assert!(
        text.contains("Omitted 1 additional enabled skill(s)"),
        "omission footer missing: {text}"
    );
}

#[tokio::test]
async fn activate_bundled_and_profile_skills_return_unwrapped_bodies() {
    let fixture = fixture(&[("README.md", "workspace\n")]);
    let profile = fixture.workspace.profile();
    write_skill(
        &profile.skills_authored_dir(),
        "profile-plain",
        &render_skill_markdown(
            "profile-plain",
            "Plain profile skill",
            "profile body marker",
        ),
    );

    let (session, sink) = new_session(&fixture, 128_000).await;
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[
        ("activate_skill", json!({ "name": "writing-spec" })),
        ("activate_skill", json!({ "name": "profile-plain" })),
    ]));
    gateway.push(text_reply("done"));

    let turn = session
        .prompt(prompt_blocks("Activate skills"), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);

    let tool_results: Vec<(String, bool, Option<_>)> = session
        .items()
        .expect("items")
        .into_iter()
        .filter_map(|(_, item)| match item {
            windagent_agent_api::item::Item::ToolResult {
                tool,
                text,
                is_error,
                content_ref,
                ..
            } if tool == "activate_skill" => Some((text, is_error, content_ref)),
            _ => None,
        })
        .collect();
    assert_eq!(tool_results.len(), 2, "expected 2 activate_skill results");

    // Bundled: unwrapped JSON from the const body, no files, no CAS ref.
    assert!(!tool_results[0].1, "{}", tool_results[0].0);
    assert!(tool_results[0].2.is_none());
    assert!(
        !tool_results[0].0.starts_with("<untrusted"),
        "bundled skill body must be unwrapped: {}",
        tool_results[0].0
    );
    let bundled = serde_json::from_str::<Value>(&tool_results[0].0)
        .expect("bundled payload is plain JSON outside any untrusted block");
    assert_eq!(bundled["name"], "writing-spec");
    let discovery = session.skills().expect("skills");
    let bundled_desc = discovery
        .find_enabled("writing-spec")
        .expect("writing-spec")
        .description
        .clone();
    assert_eq!(bundled["description"], json!(bundled_desc));
    assert!(
        bundled["body"]
            .as_str()
            .is_some_and(|body| body.contains("# Writing Spec")),
        "bundled body mismatch: {bundled}"
    );
    assert_eq!(bundled["files"], json!([]));
    assert_eq!(bundled["truncated"], false);
    assert_eq!(bundled["root"], "");

    // Profile: also unwrapped.
    assert!(!tool_results[1].1, "{}", tool_results[1].0);
    assert!(
        !tool_results[1].0.starts_with("<untrusted"),
        "profile skill body must be unwrapped: {}",
        tool_results[1].0
    );
    let profile_payload = serde_json::from_str::<Value>(&tool_results[1].0)
        .expect("profile payload is plain JSON outside any untrusted block");
    assert_eq!(profile_payload["description"], "Plain profile skill");
    assert!(
        profile_payload["body"]
            .as_str()
            .is_some_and(|body| body.contains("profile body marker")),
        "profile body mismatch: {profile_payload}"
    );

    let activated: Vec<_> = sink
        .updates()
        .into_iter()
        .filter_map(|n| match n.update {
            SessionUpdate::SkillActivated {
                skill_name,
                source,
                path,
            } => Some((skill_name, source, path)),
            _ => None,
        })
        .collect();
    assert_eq!(activated.len(), 2, "one SkillActivated per activation");
    assert_eq!(activated[0].0, "writing-spec");
    assert_eq!(activated[0].1, SkillSource::Bundled);
    assert_eq!(activated[0].2, "bundled/writing-spec/SKILL.md");
    assert_eq!(activated[1].0, "profile-plain");
    assert_eq!(activated[1].1, SkillSource::Profile);
}

#[tokio::test]
async fn activate_skill_payload_over_96k_spills_to_cas() {
    let fixture = fixture(&[("README.md", "workspace\n")]);
    let ws = fixture.workspace.display_root().to_path_buf();
    // Control chars JSON-escape 6x: one 32 KiB chunk payload exceeds 96 KiB.
    let mut body = String::new();
    for _ in 0..SKILL_CHUNK_BYTES {
        body.push('\u{1}');
    }
    body.push_str("END_OF_BODY");
    write_skill(
        &ws.join(".agents").join("skills"),
        "heavy-escape",
        &render_skill_markdown("heavy-escape", "Body escapes past 96 KiB", &body),
    );

    let (session, _sink) = new_session(&fixture, 128_000).await;
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[(
        "activate_skill",
        json!({ "name": "heavy-escape" }),
    )]));
    gateway.push(text_reply("done"));
    let turn = session
        .prompt(prompt_blocks("Activate heavy-escape"), None)
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run turn");
    assert_eq!(outcome.state, TurnState::Completed);

    let tool_results: Vec<(String, bool, Option<_>)> = session
        .items()
        .expect("items")
        .into_iter()
        .filter_map(|(_, item)| match item {
            windagent_agent_api::item::Item::ToolResult {
                tool,
                text,
                is_error,
                content_ref,
                ..
            } if tool == "activate_skill" => Some((text, is_error, content_ref)),
            _ => None,
        })
        .collect();
    assert_eq!(tool_results.len(), 1);
    assert!(!tool_results[0].1, "{}", tool_results[0].0);
    let text = &tool_results[0].0;
    assert!(
        text.len() <= 96 * 1024,
        "inline phải dưới trần 96 KiB: {} byte",
        text.len()
    );
    assert!(
        text.starts_with("<untrusted source=\"skill:heavy-escape\">"),
        "{}",
        text
    );
    assert!(
        text.contains("[đã cắt; xem content_ref để đọc đầy đủ]"),
        "phải để lại marker cắt + ref: {}",
        &text[text.len().saturating_sub(200)..]
    );
    let content_ref = tool_results[0]
        .2
        .as_ref()
        .expect("quá 96 KiB phải spill CAS + content_ref");
    let hash = Sha256Hex::parse(content_ref.as_str()).expect("hash CAS hợp lệ");
    let stored = String::from_utf8(
        session
            .workspace()
            .objects()
            .get(&hash)
            .expect("CAS có bản đầy đủ"),
    )
    .expect("utf8");
    assert!(stored.len() > 96 * 1024);
    assert!(
        stored.contains("next_offset"),
        "bản đầy đủ vẫn giữ phân trang next_offset"
    );
}
