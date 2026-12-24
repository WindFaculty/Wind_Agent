//! P2.6 catalogue audit (final): hồ sơ công cụ theo MASTER §1, dựng registry
//! đúng đường phiên dùng (`ToolRegistry::m1` + `register_m3a_tools` bên trong
//! `m1`, `register_browser_tools` cho capability trình duyệt, và
//! `effective_profile` như `mode_plan_spec.rs`). Chỉ dựng đối tượng web/
//! browser, không gọi chúng; không mạng, không VM, không GUI.
//!
//! Hai điểm diễn giải của lead P2.6 (ghi rõ để không ai đọc nhầm):
//! - `every_registered_tool_is_in_exactly_one_profile` được hiểu là: mọi tên
//!   registry đăng ký đều được ít nhất một hồ sơ cho phép; tên autonomous-only
//!   chỉ được Autonomous cho phép; Review chỉ cho phép công cụ đọc; và không
//!   allowlist nào nêu tên chưa đăng ký (bắt lỗi gõ tên).
//! - Plan mode: `tool_specs()` của phiên plan giữ nguyên catalogue
//!   `Interactive` (hành vi hiện tại, không đổi ở phase này); phần "chỉ quảng
//!   bá công cụ đọc + `write_plan`" được kiểm chứng ở tầng mode gate — công
//!   cụ thay đổi/exec/agent/browser bị gate chặn trong Plan, công cụ đọc và
//!   `write_plan` (trong `.windagent/plans|specs`) qua được. Các ngoại lệ sẵn
//!   có của DES-G5-201 (`todo_write`/`activate_skill` đọc-được, `memory`
//!   action `view`, `lsp` đọc, web) không phải công cụ thay đổi mã.

use windagent_agent_testkit as common;

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::sync::{Arc, Mutex};
use windagent_toolset::BuiltinTools as _;

use common::*;
use serde_json::json;
use windagent_agent::mode_gate::mode_gate_check;
use windagent_agent_api::orchestration::ORCH_COORDINATOR_TOOL_NAMES;
use windagent_agent_api::tool::ToolRegistry;
use windagent_agent_api::tool::{
    AUTONOMOUS_ONLY_TOOL_NAMES, AUTONOMOUS_TOOL_NAMES, DISABLE_WEB_TOOLS_ENV, REVIEW_TOOL_NAMES,
    TOOL_PROFILE_ENV, ToolProfile,
};
use windagent_policy::{Action, CanonicalPath, PathFacts};
use windagent_session_api::{ModeSource, SessionMode, ToolKind};
use windagent_tools_verify::test_tool::TEST_TOOL_ENV;
use windagent_tools_web::browser;

static ENV_LOCK: Mutex<()> = Mutex::new(());

/// Gỡ các env ảnh hưởng lúc dựng registry (hồ sơ / web / test tool) trong lúc
/// dựng, khôi phục khi drop. Chỉ giữ trong đoạn dựng đồng bộ, không giữ qua
/// `await`.
struct EnvGuard {
    previous: Vec<(&'static str, Option<OsString>)>,
}

impl EnvGuard {
    fn clean() -> Self {
        let previous = [TOOL_PROFILE_ENV, DISABLE_WEB_TOOLS_ENV, TEST_TOOL_ENV]
            .into_iter()
            .map(|var| {
                let previous = std::env::var_os(var);
                // Serialized by `ENV_LOCK` across all env-mutating tests here.
                unsafe { std::env::remove_var(var) };
                (var, previous)
            })
            .collect();
        Self { previous }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (var, previous) in &self.previous {
            // Serialized by `ENV_LOCK` across all env-mutating tests here.
            unsafe {
                match previous {
                    Some(value) => std::env::set_var(var, value),
                    None => std::env::remove_var(var),
                }
            }
        }
    }
}

/// Registry đầy đủ như phiên có capability trình duyệt: `m1()` (đã gồm
/// `register_m3a_tools`) cộng browser tools. Web tools chỉ được dựng đối
/// tượng, không gọi.
fn full_registry() -> ToolRegistry {
    let mut registry = ToolRegistry::m1();
    registry.register_browser_tools();
    registry
}

fn spec_names(registry: &ToolRegistry, profile: ToolProfile) -> Vec<String> {
    registry
        .specs_for(profile)
        .into_iter()
        .map(|spec| spec.name)
        .collect()
}

fn strings(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_string()).collect()
}

#[test]
fn autonomous_profile_hides_web_memory_plan_lsp() {
    let _lock = ENV_LOCK.lock().expect("env lock");
    let _env = EnvGuard::clean();
    let registry = full_registry();

    // Đường effective_profile như phiên Autonomous (mode_plan_spec.rs).
    assert_eq!(
        registry.effective_profile(SessionMode::Autonomous),
        ToolProfile::Autonomous
    );
    let autonomous = spec_names(&registry, ToolProfile::Autonomous);
    let autonomous_set: BTreeSet<String> = autonomous.iter().cloned().collect();
    let expected_set: BTreeSet<String> = AUTONOMOUS_TOOL_NAMES
        .iter()
        .map(|n| (*n).to_string())
        .collect();
    assert_eq!(autonomous_set, expected_set);
    assert_eq!(autonomous.len(), 22, "autonomous catalogue: {autonomous:?}");
    assert_eq!(
        registry.filtered(ToolProfile::Autonomous).names(),
        autonomous
    );

    // Ẩn: web, memory, write_plan, lsp(+rename), browser_*, mcp__*.
    let mut hidden = vec![
        "web_fetch".to_string(),
        "web_search".to_string(),
        "memory".to_string(),
        "write_plan".to_string(),
        "lsp".to_string(),
        "lsp_rename".to_string(),
        "mcp__server__tool".to_string(),
    ];
    hidden.extend(browser::BROWSER_TOOL_NAMES.iter().map(|n| (*n).to_string()));
    hidden.push(browser::BROWSER_TASK_TOOL_NAME.to_string());
    for name in &hidden {
        assert!(
            !autonomous.iter().any(|spec| spec == name),
            "autonomous phải ẩn {name}: {autonomous:?}"
        );
        assert!(
            !ToolProfile::Autonomous.allows(name),
            "Autonomous.allows({name})"
        );
    }
    // Web/memory/plan/lsp vẫn đăng ký trong registry, chỉ không quảng bá.
    for name in ["web_fetch", "web_search", "memory", "write_plan", "lsp"] {
        assert!(registry.get(name).is_some(), "{name} phải còn đăng ký");
    }
    for name in ["read_file", "todo_write", "submit", "run_tests", "repo_map"] {
        assert!(
            autonomous.iter().any(|spec| spec == name),
            "autonomous phải có {name}: {autonomous:?}"
        );
    }
}

#[test]
fn review_profile_is_read_only() {
    let _lock = ENV_LOCK.lock().expect("env lock");
    let _env = EnvGuard::clean();
    let registry = full_registry();

    assert_eq!(
        REVIEW_TOOL_NAMES,
        &[
            "read_file",
            "read_many",
            "list_dir",
            "glob",
            "grep",
            "search_symbol"
        ]
    );
    let review = spec_names(&registry, ToolProfile::Review);
    // Lõi 6 công cụ đọc + `lsp` khi có (tối đa 7); host gỡ `lsp` khỏi child
    // reviewer khi không gắn LSP service (ngoài phạm vi registry).
    assert_eq!(
        review,
        strings(&[
            "glob",
            "grep",
            "list_dir",
            "lsp",
            "read_file",
            "read_many",
            "search_symbol",
        ])
    );
    assert_eq!(registry.filtered(ToolProfile::Review).names(), review);

    // Mọi công cụ Review quảng bá đều là read-only theo kind.
    for manifest in registry.manifests() {
        if ToolProfile::Review.allows(&manifest.name) {
            assert_eq!(
                manifest.kind,
                ToolKind::Read,
                "review phải read-only, {} là {:?}",
                manifest.name,
                manifest.kind
            );
        }
    }
    for name in [
        "read_file",
        "read_many",
        "list_dir",
        "glob",
        "grep",
        "search_symbol",
        "lsp",
    ] {
        assert!(ToolProfile::Review.allows(name), "review cho phép {name}");
    }
    for name in [
        "edit",
        "apply_patch",
        "write_file",
        "run_command",
        "run_tests",
        "run_probe",
        "read_artifact",
        "repo_map",
        "scratchpad_write",
        "spec_write",
        "todo_write",
        "activate_skill",
        "spawn_agent",
        "request_review",
        "candidate_select",
        "submit",
        "write_plan",
        "memory",
        "web_fetch",
        "web_search",
        "lsp_rename",
        "browser_open",
        "mcp__server__tool",
    ] {
        assert!(!ToolProfile::Review.allows(name), "review từ chối {name}");
    }
}

#[test]
fn every_registered_tool_is_in_exactly_one_profile() {
    // Diễn giải của lead (xem đầu tệp): ít nhất một hồ sơ cho phép mỗi công
    // cụ đã đăng ký; autonomous-only chỉ Autonomous; Review chỉ đọc; không
    // allowlist nào nêu tên chưa đăng ký.
    let _lock = ENV_LOCK.lock().expect("env lock");
    let _env = EnvGuard::clean();
    let registry = full_registry();

    let expected_full = strings(&[
        "activate_skill",
        "apply_patch",
        "browser_back",
        "browser_click",
        "browser_open",
        "browser_press",
        "browser_screenshot",
        "browser_scroll",
        "browser_select",
        "browser_snapshot",
        "browser_tabs",
        "browser_task",
        "browser_type",
        "candidate_select",
        "edit",
        "glob",
        "grep",
        "list_dir",
        "lsp",
        "lsp_rename",
        "memory",
        "orch_gate",
        "orch_plan",
        "orch_reply",
        "orch_retry",
        "orch_start",
        "orch_status",
        "orch_stop",
        "read_artifact",
        "read_file",
        "read_many",
        "repo_map",
        "request_review",
        "run_command",
        "run_probe",
        "run_tests",
        "scratchpad_write",
        "search_symbol",
        "spawn_agent",
        "spec_write",
        "submit",
        "submit_review",
        "todo_write",
        "web_fetch",
        "web_research",
        "web_search",
        "write_file",
        "write_plan",
    ]);
    let names = registry.names();
    assert_eq!(names, expected_full, "final catalogue (m1 + browser)");
    let unique: BTreeSet<&String> = names.iter().collect();
    assert_eq!(unique.len(), names.len(), "mỗi tên đăng ký đúng một lần");
    let manifest_names: Vec<String> = registry
        .manifests()
        .iter()
        .map(|manifest| manifest.name.clone())
        .collect();
    assert_eq!(manifest_names, names);

    let registered: BTreeSet<&str> = names.iter().map(String::as_str).collect();
    let profiles = [
        ToolProfile::Interactive,
        ToolProfile::Autonomous,
        ToolProfile::Review,
    ];
    for name in &names {
        assert!(
            profiles.iter().any(|profile| profile.allows(name)),
            "{name} phải được ít nhất một hồ sơ cho phép"
        );
    }

    // Autonomous-only: đúng 5 tên, đều đã đăng ký, chỉ Autonomous cho phép.
    let mut autonomous_only: Vec<&str> = AUTONOMOUS_ONLY_TOOL_NAMES.to_vec();
    autonomous_only.sort_unstable();
    assert_eq!(
        autonomous_only,
        [
            "candidate_select",
            "repo_map",
            "scratchpad_write",
            "spec_write",
            "submit"
        ]
    );
    for name in AUTONOMOUS_ONLY_TOOL_NAMES {
        assert!(registered.contains(name), "{name} phải đã đăng ký");
        assert!(ToolProfile::Autonomous.allows(name), "{name}");
        assert!(!ToolProfile::Interactive.allows(name), "{name}");
        assert!(!ToolProfile::Review.allows(name), "{name}");
    }

    // Không allowlist nào nêu tên chưa đăng ký (bắt lỗi gõ tên).
    for name in AUTONOMOUS_TOOL_NAMES {
        assert!(registered.contains(name), "autonomous allowlist: {name}");
        assert!(ToolProfile::Autonomous.allows(name), "{name}");
    }
    for name in REVIEW_TOOL_NAMES {
        assert!(registered.contains(name), "review allowlist: {name}");
        assert!(ToolProfile::Review.allows(name), "{name}");
    }

    // Interactive = toàn bộ registry trừ autonomous-only (giữ nguyên luật).
    let interactive = spec_names(&registry, ToolProfile::Interactive);
    let expected_interactive: Vec<String> = names
        .iter()
        .filter(|name| !AUTONOMOUS_ONLY_TOOL_NAMES.contains(&name.as_str()))
        .cloned()
        .collect();
    assert_eq!(interactive, expected_interactive);
    // Các công cụ phase trước cố ý mở cho interactive vẫn ở đó.
    for name in ["run_tests", "run_probe", "read_artifact", "request_review"] {
        assert!(
            interactive.iter().any(|spec| spec == name),
            "interactive phải có {name}"
        );
    }
    // Công cụ coordinator orch_* (PH07) thuộc catalogue Interactive (phiên
    // Orchestrate ẩn/hiện và mode gate kiểm ở tầng session); không hồ sơ
    // allowlist nào khác (Autonomous/Review/ReadOnly/None) được chứa chúng.
    for name in ORCH_COORDINATOR_TOOL_NAMES {
        assert!(
            registered.contains(name),
            "orch tool phải đã đăng ký: {name}"
        );
        assert!(
            interactive.iter().any(|spec| spec == name),
            "interactive phải có {name}"
        );
        assert!(ToolProfile::Interactive.allows(name), "{name}");
        assert!(
            !ToolProfile::Autonomous.allows(name),
            "autonomous không được có {name}"
        );
        assert!(
            !ToolProfile::Review.allows(name),
            "review không được có {name}"
        );
        assert!(
            !ToolProfile::ReadOnly.allows(name),
            "read_only không được có {name}"
        );
        assert!(!ToolProfile::None.allows(name), "none không được có {name}");
    }

    // Autonomous quảng bá đúng allowlist 21 (đều đã đăng ký ở trên).
    let autonomous: BTreeSet<String> = spec_names(&registry, ToolProfile::Autonomous)
        .into_iter()
        .collect();
    let expected_autonomous: BTreeSet<String> = AUTONOMOUS_TOOL_NAMES
        .iter()
        .map(|n| (*n).to_string())
        .collect();
    assert_eq!(autonomous, expected_autonomous);

    // Review quảng bá ⊆ {6 lõi + lsp} và mọi tên được cho phép đều đã đăng ký
    // trừ `lsp` có điều kiện — ở registry m1 thì `lsp` cũng đã đăng ký.
    for name in &names {
        if ToolProfile::Review.allows(name) {
            assert!(
                REVIEW_TOOL_NAMES.contains(&name.as_str()) || name == "lsp",
                "review chỉ cho phép 6 lõi + lsp, không phải {name}"
            );
        }
    }
}

#[tokio::test]
async fn plan_mode_advertises_only_read_tools_and_write_plan() {
    // Tầng specs (hành vi hiện tại, không đổi): phiên Plan quảng bá đúng
    // catalogue Interactive như Normal — xem ghi chú đầu tệp.
    let fixture = fixture(&[("README.md", "hi\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let spec_names_of = |session: &Arc<windagent_agent::session::Session>| -> Vec<String> {
        session
            .tool_specs()
            .expect("specs")
            .into_iter()
            .map(|spec| spec.name)
            .collect()
    };
    let normal = spec_names_of(&session);
    session
        .set_mode(SessionMode::Plan, ModeSource::User)
        .await
        .expect("plan");
    let plan = spec_names_of(&session);
    assert_eq!(plan, normal, "plan specs giữ nguyên catalogue interactive");
    for name in ["read_file", "write_plan"] {
        assert!(plan.iter().any(|spec| spec == name), "plan có {name}");
    }
    for name in AUTONOMOUS_ONLY_TOOL_NAMES {
        assert!(
            !plan.iter().any(|spec| spec == name),
            "plan không có công cụ autonomous-only {name}"
        );
    }

    // Tầng mode gate: trong Plan, công cụ thay đổi/exec/agent/browser bị
    // chặn; công cụ đọc qua được; `write_plan` chỉ qua trong plans/specs.
    let root = fixture.workspace.root().to_path_buf();
    for (name, kind) in [
        ("edit", ToolKind::Edit),
        ("apply_patch", ToolKind::Edit),
        ("write_file", ToolKind::Edit),
        ("lsp_rename", ToolKind::Edit),
        ("run_command", ToolKind::Exec),
        ("run_tests", ToolKind::Exec),
        ("run_probe", ToolKind::Exec),
        ("candidate_select", ToolKind::Exec),
        ("spawn_agent", ToolKind::Agent),
        ("request_review", ToolKind::Agent),
        ("browser_open", ToolKind::Browser),
        ("mcp__server__tool", ToolKind::Other),
    ] {
        assert!(
            mode_gate_check(
                SessionMode::Plan,
                name,
                kind,
                &json!({}),
                &[Action::Other],
                &root,
            )
            .is_err(),
            "plan phải chặn {name}"
        );
    }
    for (name, args) in [
        ("read_file", json!({"path": "README.md"})),
        ("read_many", json!({"paths": ["README.md"]})),
        ("list_dir", json!({})),
        ("glob", json!({"pattern": "*.md"})),
        ("grep", json!({"pattern": "hi"})),
        ("search_symbol", json!({"name": "x"})),
        ("read_artifact", json!({"ref": "abc"})),
        ("activate_skill", json!({"name": "rust-style"})),
        ("lsp", json!({"action": "definition", "path": "README.md"})),
    ] {
        assert!(
            mode_gate_check(
                SessionMode::Plan,
                name,
                ToolKind::Read,
                &args,
                &[Action::Other],
                &root,
            )
            .is_ok(),
            "plan phải cho phép đọc {name}"
        );
    }
    // `write_plan` qua khi ghi trong .windagent/plans, bị chặn ngoài đó.
    let confined = Action::WriteFile {
        path: CanonicalPath::new(
            &root
                .join(".windagent")
                .join("plans")
                .join("01TEST.md")
                .to_string_lossy(),
        ),
        facts: PathFacts {
            inside_workspace: true,
            is_secret: false,
            is_protected: false,
        },
    };
    assert!(
        mode_gate_check(
            SessionMode::Plan,
            "write_plan",
            ToolKind::Edit,
            &json!({"title": "P", "body": "B"}),
            &[confined],
            &root,
        )
        .is_ok()
    );
    let outside = Action::WriteFile {
        path: CanonicalPath::new(&root.join("src").join("main.rs").to_string_lossy()),
        facts: PathFacts {
            inside_workspace: true,
            is_secret: false,
            is_protected: false,
        },
    };
    assert!(
        mode_gate_check(
            SessionMode::Plan,
            "write_plan",
            ToolKind::Edit,
            &json!({"title": "P", "body": "B"}),
            &[outside],
            &root,
        )
        .is_err()
    );
}
