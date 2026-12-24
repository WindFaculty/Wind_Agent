//! Loại worker (FW4): một bảng khai báo duy nhất cho tool, skill và ngân sách.
//! Không ghi loại thì worker giữ nguyên hành vi cũ. Loại chỉ bớt tool.

use crate::BuiltinTools as _;
use std::sync::Arc;

use windagent_agent_api::tool::ToolRegistry;
use windagent_tools_exec::skill_script::{SKILL_SCRIPT_TOOL_NAME, SkillScript};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerKind {
    Code,
    Web,
    Docs,
    Desktop,
    Media,
}

/// Cửa sổ ngữ cảnh và effort không đặt theo loại: theo catalog và mặc định của
/// model cho tới khi có số đo.
#[derive(Debug)]
pub struct KindSpec {
    pub name: &'static str,
    /// Tool thêm vào [`CORE_TOOLS`]. Tên chưa đăng ký được hiểu là vắng mặt.
    pub tools: &'static [&'static str],
    pub skills: &'static [&'static str],
    pub max_output_tokens: u64,
}

pub const CORE_TOOLS: &[&str] = &[
    "read_file",
    "read_many",
    "list_dir",
    "glob",
    "grep",
    "edit",
    "write_file",
    "apply_patch",
    "run_command",
    "todo_write",
    "read_artifact",
    "activate_skill",
    "orch_ask",
    "orch_note",
    "orch_done",
];

const CODE: KindSpec = KindSpec {
    name: "code",
    // gui_* chỉ được đăng ký khi phiên có màn hình riêng trong máy ảo.
    tools: &[
        "search_symbol",
        "run_tests",
        "solution_check",
        "gui_observe",
        "gui_act",
    ],
    skills: &[
        "systematic-debugging",
        "test-first-bugfix",
        "verification-before-completion",
        "solution-checking",
    ],
    max_output_tokens: 32_768,
};
const WEB: KindSpec = KindSpec {
    name: "web",
    // browser_* chỉ được đăng ký khi trình duyệt đang bật, gui_* khi có màn hình.
    tools: &[
        "web_search",
        "web_fetch",
        "web_research",
        "browser_open",
        "browser_snapshot",
        "browser_click",
        "browser_type",
        "browser_press",
        "browser_select",
        "browser_scroll",
        "browser_back",
        "browser_screenshot",
        "browser_tabs",
        "gui_observe",
        "gui_act",
    ],
    skills: &[],
    max_output_tokens: 16_384,
};
const DOCS: KindSpec = KindSpec {
    name: "docs",
    tools: &["text_check", SKILL_SCRIPT_TOOL_NAME],
    skills: &["document-editing", "marketing-draft", "constraint-checking"],
    max_output_tokens: 32_768,
};
const DESKTOP: KindSpec = KindSpec {
    name: "desktop",
    tools: &["desktop_observe", "desktop_act"],
    skills: &[],
    max_output_tokens: 8_192,
};
const MEDIA: KindSpec = KindSpec {
    name: "media",
    tools: &[SKILL_SCRIPT_TOOL_NAME],
    skills: &["video-editing", "marketing-draft"],
    max_output_tokens: 16_384,
};

impl WorkerKind {
    pub const ALL: [Self; 5] = [
        Self::Code,
        Self::Web,
        Self::Docs,
        Self::Desktop,
        Self::Media,
    ];

    #[must_use]
    pub fn spec(self) -> &'static KindSpec {
        match self {
            Self::Code => &CODE,
            Self::Web => &WEB,
            Self::Docs => &DOCS,
            Self::Desktop => &DESKTOP,
            Self::Media => &MEDIA,
        }
    }

    pub fn parse(value: &str) -> Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.spec().name == value.trim())
            .ok_or_else(|| {
                let names: Vec<&str> = Self::ALL.iter().map(|kind| kind.spec().name).collect();
                format!(
                    "Loại worker không hợp lệ: {value}; dùng {}",
                    names.join(", ")
                )
            })
    }

    /// Thu hẹp registry của worker theo loại. Gọi sau khi đã đăng ký mọi tool
    /// riêng; tool đăng ký thêm về sau (ví dụ trình duyệt) cũng bị lọc.
    pub fn apply(self, registry: &mut ToolRegistry) {
        let spec = self.spec();
        if spec.tools.contains(&"solution_check") {
            registry.register_solution_check();
        }
        if spec.tools.contains(&"text_check") {
            registry.register_text_check();
        }
        registry.set_bundled_skills(spec.skills);
        if spec.tools.contains(&SKILL_SCRIPT_TOOL_NAME) {
            registry.register(Arc::new(SkillScript));
        }
        let allowed: Vec<&'static str> = CORE_TOOLS.iter().chain(spec.tools).copied().collect();
        registry.restrict_to(allowed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry(kind: WorkerKind) -> ToolRegistry {
        let mut registry = ToolRegistry::m1();
        registry.register_worker_orch_tools();
        kind.apply(&mut registry);
        registry
    }

    #[test]
    fn every_kind_keeps_the_core_and_only_removes_tools() {
        let mut full = ToolRegistry::m1();
        full.register_worker_orch_tools();
        // Host đăng ký thêm browser_* cho loại web khi trình duyệt bật.
        full.register_browser_tools();
        for kind in WorkerKind::ALL {
            let names = registry(kind).names();
            for core in CORE_TOOLS {
                assert!(names.iter().any(|name| name == core), "{kind:?}: {core}");
            }
            for name in &names {
                assert!(
                    name == SKILL_SCRIPT_TOOL_NAME
                        || windagent_agent_api::tool::OPT_IN_TOOL_NAMES.contains(&name.as_str())
                        || full.names().contains(name),
                    "{kind:?}: {name}"
                );
            }
        }
        assert!(
            !full
                .names()
                .iter()
                .any(|name| name == SKILL_SCRIPT_TOOL_NAME)
        );
    }

    #[test]
    fn skill_script_only_for_docs_and_media_and_missing_tools_are_skipped() {
        for kind in WorkerKind::ALL {
            let has = registry(kind)
                .names()
                .iter()
                .any(|name| name == SKILL_SCRIPT_TOOL_NAME);
            assert_eq!(
                has,
                matches!(kind, WorkerKind::Docs | WorkerKind::Media),
                "{kind:?}"
            );
        }
        // `desktop_*` chưa được đăng ký ở đây: bỏ qua, không lỗi.
        assert_eq!(
            registry(WorkerKind::Desktop).names().len(),
            CORE_TOOLS.len()
        );
    }

    #[test]
    fn filter_survives_tools_registered_later() {
        let mut docs = registry(WorkerKind::Docs);
        let before = docs.names();
        docs.register_browser_tools();
        assert_eq!(docs.names(), before);
    }

    #[test]
    fn unknown_kind_is_rejected() {
        assert_eq!(WorkerKind::parse(" docs "), Ok(WorkerKind::Docs));
        assert!(WorkerKind::parse("Docs").is_err());
        assert!(WorkerKind::parse("").is_err());
    }

    #[test]
    fn every_listed_skill_is_bundled_and_has_its_tools() {
        for kind in WorkerKind::ALL {
            let registry = registry(kind);
            let names = registry.names();
            for skill in kind.spec().skills {
                let raw = windagent_skill::bundled_skill_markdown(skill)
                    .unwrap_or_else(|| panic!("{kind:?}: {skill}"));
                let parsed =
                    windagent_skill::parse_skill_markdown(raw, Some(skill)).expect("skill");
                for tool in &parsed.frontmatter.requires_tools {
                    let provided = registry
                        .get("run_command")
                        .is_some_and(|run| run.provides(tool));
                    assert!(
                        provided || names.contains(tool),
                        "{kind:?}: {skill} cần {tool}"
                    );
                }
            }
        }
    }

    /// Phần tool của trần 12.000 token (byte/2,89); system prompt và catalog
    /// lấy phần còn lại.
    #[test]
    fn tool_specs_stay_under_the_cap() {
        for kind in WorkerKind::ALL {
            let bytes: usize = registry(kind)
                .specs()
                .iter()
                .map(|spec| {
                    spec.name.len() + spec.description.len() + spec.parameters.to_string().len()
                })
                .sum();
            let tokens = bytes * 100 / 289;
            println!("{}: {tokens} token", kind.spec().name);
            assert!(tokens <= 9_000, "{kind:?}: {tokens}");
        }
    }
}
