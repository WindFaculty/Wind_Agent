//! Tool registry and the M1 tool contract (API-G3-010).
//!
//! Every manifest carries the model-facing English description and a JSON
//! Schema generated from a `deny_unknown_fields` params struct. Execution is
//! async; policy is evaluated by the agent loop before a tool runs.

pub mod activate_skill;
pub mod artifact;
pub mod browser;
pub mod candidate_select;
pub mod code_graph;
pub mod desktop;
pub(crate) mod edit_tools;
pub(crate) mod exec_tool;
pub(crate) mod file_tools;
pub mod gui;
pub(crate) mod lsp;
pub(crate) mod lsp_diagnostics;
pub(crate) mod memory;
pub mod orch;
pub mod output;
mod plain_read;
pub mod probe_tool;
pub mod repo_map;
pub mod request_review;
pub mod scratchpad;
pub mod search_symbol;
pub mod skill_script;
pub mod solution_check;
pub(crate) mod spawn_agent;
pub mod spec;
pub mod submit;
pub mod submit_review;
pub mod test_report;
pub mod test_tool;
pub mod text_check;
pub(crate) mod todo;
pub(crate) mod web_fetch;
pub(crate) mod web_research;
pub(crate) mod web_search;
pub mod worker_orch;
pub(crate) mod write_plan;

pub use activate_skill::ActivateSkill;
pub(crate) use spawn_agent::external_agent_name;
pub use web_fetch::{HostResolver, WebFetch};
pub use web_research::WebResearch;
pub use web_search::{BrowserManagerSearchBackend, WebSearch};
pub use write_plan::WritePlan;

// TẠM (gỡ sau khi gộp với nhánh runtime-host): giữ đường dẫn cũ cho runtime-host.
// Sau khi gộp sẽ đổi import trong runtime-host sang crate::tool_api rồi bỏ khối này.
pub use crate::tool_api::*;

#[cfg(test)]
mod tests {
    #[test]
    fn a_vm_id_maps_only_its_path() {
        for (id, expected) in [
            ("/tmp/work/src/a.rs#Owner.name", "src/a.rs#Owner.name"),
            ("/tmp/work/src/a.rs:12", "src/a.rs:12"),
            ("src/a.rs", "src/a.rs"),
        ] {
            assert_eq!(super::vm_relative_id(id).unwrap(), expected);
        }
    }

    use std::ffi::OsString;
    use std::sync::Mutex;

    use super::{DISABLE_WEB_TOOLS_ENV, ToolRegistry, browser};

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    struct EnvGuard {
        var: &'static str,
        previous: Option<OsString>,
    }

    impl EnvGuard {
        fn set(var: &'static str, value: &str) -> Self {
            let previous = std::env::var_os(var);
            // Serialized by `ENV_LOCK` across all env-mutating tests in this module.
            unsafe { std::env::set_var(var, value) };
            Self { var, previous }
        }

        fn unset(var: &'static str) -> Self {
            let previous = std::env::var_os(var);
            // Serialized by `ENV_LOCK` across all env-mutating tests in this module.
            unsafe { std::env::remove_var(var) };
            Self { var, previous }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            match &self.previous {
                Some(value) => unsafe { std::env::set_var(self.var, value) },
                None => unsafe { std::env::remove_var(self.var) },
            }
        }
    }

    #[test]
    fn tool_summary_serializes() {
        use super::ToolSummary;
        use windagent_protocol::v3::ContentRef;

        let summary = ToolSummary {
            target: "src/lib.rs".to_string(),
            exit_code: Some(0),
            total_bytes: 12_345,
            omitted_bytes: 345,
            artifact: Some(ContentRef::from("abc123")),
        };
        let encoded = serde_json::to_value(&summary).expect("serialize summary");
        assert_eq!(encoded["target"], "src/lib.rs");
        assert_eq!(encoded["exit_code"], 0);
        assert_eq!(encoded["total_bytes"], 12_345);
        assert_eq!(encoded["omitted_bytes"], 345);
        let decoded: ToolSummary = serde_json::from_value(encoded).expect("deserialize summary");
        assert_eq!(decoded, summary);
    }

    #[test]
    fn disable_web_tools_env_omits_web_and_browser_tools() {
        let _lock = ENV_LOCK.lock().expect("env lock");

        {
            let _unset = EnvGuard::unset(DISABLE_WEB_TOOLS_ENV);
            let mut enabled = ToolRegistry::m1();
            enabled.register_browser_tools();
            assert!(enabled.get("web_fetch").is_some());
            assert!(enabled.get("web_search").is_some());
            for name in browser::BROWSER_TOOL_NAMES {
                assert!(enabled.get(name).is_some(), "expected {name} when enabled");
            }
            assert!(enabled.get(browser::BROWSER_TASK_TOOL_NAME).is_some());
        }

        let mut disabled = {
            let _set = EnvGuard::set(DISABLE_WEB_TOOLS_ENV, "1");
            ToolRegistry::m1()
        };
        // Env var was unset on drop, yet the already-built registry remembers it was disabled.
        disabled.register_browser_tools();
        assert!(disabled.get("read_file").is_some());
        assert!(disabled.get("web_fetch").is_none());
        assert!(disabled.get("web_search").is_none());
        for name in browser::BROWSER_TOOL_NAMES {
            assert!(
                disabled.get(name).is_none(),
                "unexpected {name} when disabled"
            );
        }
        assert!(disabled.get(browser::BROWSER_TASK_TOOL_NAME).is_none());

        // Setting to empty string still counts as set.
        let _empty = EnvGuard::set(DISABLE_WEB_TOOLS_ENV, "");
        let mut disabled_empty = ToolRegistry::m1();
        disabled_empty.register_browser_tools();
        assert!(disabled_empty.get("web_fetch").is_none());
        assert!(disabled_empty.get("web_search").is_none());
        assert!(
            disabled_empty
                .get(browser::BROWSER_TASK_TOOL_NAME)
                .is_none()
        );
    }

    #[test]
    fn profiles_have_exact_membership() {
        use super::{AUTONOMOUS_TOOL_NAMES, REVIEW_TOOL_NAMES, ToolProfile};
        use windagent_protocol::v3::SessionMode;

        // Autonomous: đúng danh sách quyết định overlap (21 tên), kể cả các tên
        // chưa tồn tại (`search_symbol`, `submit`, ...).
        let expected_autonomous = [
            "read_file",
            "read_many",
            "list_dir",
            "glob",
            "grep",
            "search_symbol",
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
            "submit",
            "request_review",
            "candidate_select",
        ];
        assert_eq!(AUTONOMOUS_TOOL_NAMES, expected_autonomous.as_slice());
        for name in expected_autonomous {
            assert!(
                ToolProfile::Autonomous.allows(name),
                "autonomous phải cho phép {name}"
            );
        }
        for name in [
            "web_fetch",
            "web_search",
            "memory",
            "write_plan",
            "lsp",
            "lsp_rename",
            "browser_open",
            "mcp__server__tool",
        ] {
            assert!(
                !ToolProfile::Autonomous.allows(name),
                "autonomous phải từ chối {name}"
            );
        }

        // Review: 6 công cụ đọc lõi + `lsp` có điều kiện (tối đa 7).
        let expected_review = [
            "read_file",
            "read_many",
            "list_dir",
            "glob",
            "grep",
            "search_symbol",
        ];
        assert_eq!(REVIEW_TOOL_NAMES, expected_review.as_slice());
        for name in expected_review {
            assert!(
                ToolProfile::Review.allows(name),
                "review phải cho phép {name}"
            );
        }
        assert!(
            ToolProfile::Review.allows("lsp"),
            "review cho phép lsp khi LSP gắn kèm"
        );
        for name in [
            "edit",
            "apply_patch",
            "write_file",
            "run_command",
            "run_tests",
            "todo_write",
            "activate_skill",
            "spawn_agent",
            "submit",
            "write_plan",
            "memory",
            "web_fetch",
            "web_search",
            "lsp_rename",
        ] {
            assert!(
                !ToolProfile::Review.allows(name),
                "review là read-only, phải từ chối {name}"
            );
        }

        // Interactive: toàn bộ registry như cũ.
        for name in [
            "read_file",
            "edit",
            "run_command",
            "write_plan",
            "memory",
            "lsp",
            "web_fetch",
            "spawn_agent",
            "mcp__server__tool",
            "browser_open",
        ] {
            assert!(
                ToolProfile::Interactive.allows(name),
                "interactive phải cho phép {name}"
            );
        }
        for name in crate::tools::AUTONOMOUS_ONLY_TOOL_NAMES {
            assert!(
                !ToolProfile::Interactive.allows(name),
                "{name} chỉ dành cho autonomous"
            );
            assert!(ToolProfile::Autonomous.allows(name), "{name}");
        }

        // Suy từ mode (M4 CT-1): reviewer con -> Review; Autonomous -> Autonomous;
        // còn lại -> Interactive.
        assert_eq!(
            ToolProfile::from_mode(SessionMode::Plan, true),
            ToolProfile::Review
        );
        assert_eq!(
            ToolProfile::from_mode(SessionMode::Autonomous, false),
            ToolProfile::Autonomous
        );
        for mode in [SessionMode::Normal, SessionMode::Plan, SessionMode::Spec] {
            assert_eq!(
                ToolProfile::from_mode(mode, false),
                ToolProfile::Interactive,
                "{mode:?} thường là Interactive"
            );
        }
        assert_eq!(
            ToolProfile::parse("Autonomous"),
            Some(ToolProfile::Autonomous)
        );
        assert_eq!(ToolProfile::parse("review"), Some(ToolProfile::Review));
        assert_eq!(ToolProfile::parse("bogus"), None);
    }

    #[test]
    fn filtered_preserves_order() {
        use super::{AUTONOMOUS_TOOL_NAMES, TOOL_PROFILE_ENV, ToolProfile};

        let _lock = ENV_LOCK.lock().expect("env lock");
        let _profile_env = EnvGuard::unset(TOOL_PROFILE_ENV);
        let mut base = ToolRegistry::m1();
        base.register_browser_tools();

        // filtered(Autonomous): giữ đúng các công cụ hiện có thuộc allowlist,
        // theo thứ tự BTreeMap; specs() khớp với tên đã giữ.
        let autonomous = base.filtered(ToolProfile::Autonomous);
        let expected: Vec<String> = base
            .names()
            .into_iter()
            .filter(|name| AUTONOMOUS_TOOL_NAMES.contains(&name.as_str()))
            .collect();
        assert_eq!(autonomous.names(), expected);
        assert_eq!(autonomous.profile(), ToolProfile::Autonomous);
        let spec_names: Vec<String> = autonomous
            .specs()
            .into_iter()
            .map(|spec| spec.name)
            .collect();
        assert_eq!(spec_names, expected);
        for hidden in ["web_fetch", "memory", "write_plan", "lsp"] {
            assert!(
                !expected.iter().any(|name| name == hidden),
                "{hidden} không được vào hồ sơ autonomous"
            );
        }

        // filtered(Interactive) giữ mọi công cụ trừ công cụ chỉ dành cho
        // autonomous (hành vi cũ cho các công cụ sẵn có).
        let interactive = base.filtered(ToolProfile::Interactive);
        let expected_interactive: Vec<String> = base
            .names()
            .into_iter()
            .filter(|name| !crate::tools::AUTONOMOUS_ONLY_TOOL_NAMES.contains(&name.as_str()))
            .collect();
        assert_eq!(interactive.names(), expected_interactive);

        // retain_only giữ đúng tên được liệt kê.
        let mut retained = base.clone();
        retained.retain_only(&["grep", "read_file"]);
        assert_eq!(
            retained.names(),
            ["grep".to_string(), "read_file".to_string()]
        );

        // set_profile lọc ở specs() mà không gỡ công cụ khỏi registry.
        let mut env_registry = ToolRegistry::m1();
        env_registry.set_profile(ToolProfile::Review);
        let review_specs: Vec<String> = env_registry
            .specs()
            .into_iter()
            .map(|spec| spec.name)
            .collect();
        assert!(review_specs.iter().all(|name| {
            matches!(
                name.as_str(),
                "read_file" | "read_many" | "list_dir" | "glob" | "grep" | "search_symbol" | "lsp"
            )
        }));
        assert!(env_registry.get("edit").is_some());

        // Override môi trường (test-only) được m1() đọc một lần lúc dựng.
        let from_env_registry = {
            let _set = EnvGuard::set(TOOL_PROFILE_ENV, "autonomous");
            ToolRegistry::m1()
        };
        assert_eq!(from_env_registry.profile(), ToolProfile::Autonomous);
        assert!(
            from_env_registry
                .specs()
                .iter()
                .all(|spec| ToolProfile::Autonomous.allows(&spec.name))
        );
    }

    #[test]
    fn patch_targets_includes_move_destination() {
        use super::{FileActionKind, patch_targets};
        let targets = patch_targets(
            "*** Begin Patch\n*** Update File: .windagent/plans/x.md\n@@\n-a\n+b\n*** Move to: .git/hooks/pre-commit\n*** End Patch\n",
        );
        assert!(targets.contains(&(".windagent/plans/x.md".to_string(), FileActionKind::Write)));
        assert!(targets.contains(&(".git/hooks/pre-commit".to_string(), FileActionKind::Write)));
    }

    #[test]
    fn head_tail_budget_keeps_closing_tag_and_limit() {
        use super::head_tail;
        let wrapped = format!(
            "<untrusted source=\"tool:read_file\">\n{}\n</untrusted>",
            "a".repeat(40_000)
        );
        let note = "\n[đã cắt; xem content_ref để đọc đầy đủ]";
        let limit = 16 * 1024;
        let budget = limit - note.len();
        let mut inline = head_tail(&wrapped, budget);
        inline.push_str(note);
        assert!(inline.len() <= limit, "{} bytes", inline.len());
        assert!(inline.starts_with("<untrusted "), "{inline}");
        assert!(inline.ends_with(note), "{inline}");
        assert!(
            inline.contains("</untrusted>"),
            "closing tag must survive: {inline}"
        );
    }

    #[test]
    fn escape_untrusted_close_is_case_insensitive() {
        use super::escape_untrusted_close;
        let escaped = escape_untrusted_close("x</untrusted>y</UNTRUSTED>z</UnTrUsTeD>");
        assert!(!escaped.to_ascii_lowercase().contains("</untrusted>"));
        assert_eq!(escaped.matches("&lt;/untrusted&gt;").count(), 3);
    }
}

#[cfg(test)]
mod environment_description_tests {
    use super::{ToolProfile, ToolRegistry};

    /// Phiên host không được thấy chữ nào về VM: model đi tìm `/tmp/work` và
    /// bị dừng vì ra ngoài workspace.
    #[test]
    fn host_specs_never_mention_the_vm() {
        let mut registry = ToolRegistry::m1();
        registry.register_solution_check();
        registry.register_text_check();
        registry.register_worker_orch_tools();
        for profile in [ToolProfile::Interactive, ToolProfile::Autonomous] {
            for spec in registry.specs_in(profile, false) {
                // `Session::tool_specs` không quảng bá tool này ở host.
                if spec.name == "candidate_select" {
                    continue;
                }
                // Thư mục nháp trong workspace không phải `/tmp` của máy ảo.
                let text = format!("{} {}", spec.description, spec.parameters)
                    .replace(".windagent/tmp", "");
                for word in ["VM", "/tmp", "guest"] {
                    assert!(!text.contains(word), "{}: {word}: {text}", spec.name);
                }
            }
        }
    }

    #[test]
    fn vm_specs_keep_the_vm_text() {
        let specs = ToolRegistry::m1().specs_in(ToolProfile::Interactive, true);
        for name in [
            "run_command",
            "read_file",
            "write_file",
            "grep",
            "run_probe",
        ] {
            let spec = specs.iter().find(|spec| spec.name == name).expect(name);
            assert!(spec.description.contains("VM"), "{name}");
        }
    }
}
