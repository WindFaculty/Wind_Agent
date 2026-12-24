//! Concrete built-in tool registration for [`ToolRegistry`].

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::tool_api::{DISABLE_WEB_TOOLS_ENV, ToolProfile, ToolRegistry};
use crate::tools::{
    activate_skill, artifact, browser, candidate_select, desktop, edit_tools, exec_tool,
    file_tools, gui, lsp, memory, orch, probe_tool, repo_map, request_review, scratchpad,
    search_symbol, solution_check, spawn_agent, spec, submit, submit_review, test_tool, text_check,
    todo, web_fetch, web_research, web_search, worker_orch, write_plan,
};

impl ToolRegistry {
    pub fn m1() -> Self {
        let web_tools_disabled = std::env::var_os(DISABLE_WEB_TOOLS_ENV).is_some();
        let mut registry = Self {
            tools: BTreeMap::new(),
            web_tools_disabled,
            profile: ToolProfile::from_env().unwrap_or_default(),
            only: None,
            skills: None,
        };
        registry.register(Arc::new(file_tools::ReadFile));
        registry.register(Arc::new(file_tools::ReadMany));
        registry.register(Arc::new(file_tools::ListDir));
        registry.register(Arc::new(file_tools::GlobTool));
        registry.register(Arc::new(file_tools::GrepTool));
        registry.register(Arc::new(search_symbol::SearchSymbol));
        registry.register(Arc::new(repo_map::RepoMapTool));
        registry.register(Arc::new(edit_tools::ApplyPatch));
        registry.register(Arc::new(edit_tools::EditTool));
        registry.register(Arc::new(edit_tools::WriteFile));
        registry.register(Arc::new(exec_tool::RunCommand));
        // P3.3/P3.4: run_tests và run_probe đăng ký mặc định, tắt bằng
        // WINDAGENT_TEST_TOOL=0; ToolProfile lọc quyền theo hồ sơ
        // (Autonomous/Interactive, không Review).
        if test_tool::enabled_from_env() {
            registry.register(Arc::new(test_tool::RunTests));
            registry.register(Arc::new(probe_tool::RunProbe));
        }
        if !web_tools_disabled {
            registry.register(Arc::new(web_fetch::WebFetch::new()));
            registry.register(Arc::new(web_search::WebSearch::new()));
            registry.register(Arc::new(web_research::WebResearch::new()));
        }
        registry.register(Arc::new(spawn_agent::SpawnAgent));
        registry.register(Arc::new(request_review::RequestReview));
        registry.register(Arc::new(submit::Submit));
        // Phase 5 company review verdict tool; hidden from session tool lists
        // unless a CompanyReviewService is bound and the session is in Plan.
        registry.register(Arc::new(submit_review::SubmitReview));
        // P5.6: candidate_select chỉ hiện ở hồ sơ Autonomous
        // (AUTONOMOUS_ONLY_TOOL_NAMES), thực thi lại từ chối phiên host.
        registry.register(Arc::new(candidate_select::CandidateSelect));
        registry.register(Arc::new(todo::TodoWrite));
        registry.register(Arc::new(spec::SpecWrite));
        // P1.4: registered normally for now; ToolProfile filtering (P2.1)
        // will gate `scratchpad_write` to Autonomous (read_artifact stays
        // useful interactively).
        registry.register(Arc::new(artifact::ReadArtifact));
        registry.register(Arc::new(scratchpad::ScratchpadWrite));
        registry.register_m3a_tools();
        registry.register_orch_tools();
        registry
    }

    /// Bộ công cụ dành cho `windagent-guest-runtime` chạy trong máy ảo Linux
    /// (ADR-G7-005): giữ công cụ tệp, chỉnh sửa, `run_command` (bash), test/probe,
    /// web_fetch/web_search, plan/skills/memory/todo/artifact; tắt trình duyệt
    /// Edge host, LSP Windows và các dịch vụ agent ngoài/sub-agent host-side.
    #[must_use]
    pub fn guest() -> Self {
        let mut registry = Self::m1();
        registry.unregister_browser_tools();
        for disabled in [
            "lsp",
            "lsp_rename",
            "spawn_agent",
            "request_review",
            "submit_review",
            "candidate_select",
        ] {
            registry.tools.remove(disabled);
        }
        registry
    }

    /// Central registration point for built-in M3a tools (TASK-G5-004).
    ///
    /// Later M3a phases add their static built-in tools here so parallel
    /// branches do not collide elsewhere in `ToolRegistry`:
    /// - F3 (plan/spec): `write_plan`
    /// - F4 (skills): `activate_skill`
    /// - F7 (memory): `memory`
    /// - F8 (lsp): `lsp`, `lsp_rename`
    ///
    /// Dynamic MCP tools (`mcp__<server>__<tool>`, F5) register per-session
    /// via [`Self::register`].
    pub fn register_m3a_tools(&mut self) {
        self.register(Arc::new(write_plan::WritePlan));
        self.register(Arc::new(lsp::Lsp));
        self.register(Arc::new(lsp::Rename));
        self.register(Arc::new(activate_skill::ActivateSkill));
        self.register(Arc::new(memory::MemoryTool));
    }

    /// Registers the seven coordinator tools (DES-ORCH-010). They are hidden
    /// from every session except an Orchestrate session with a bound
    /// orchestration service (`Session::tool_specs`/`Session::tool`) and are
    /// blocked again by the mode gate and the tools themselves.
    pub fn register_orch_tools(&mut self) {
        self.register(Arc::new(orch::OrchPlan));
        self.register(Arc::new(orch::OrchStart));
        self.register(Arc::new(orch::OrchStatus));
        self.register(Arc::new(orch::OrchReply));
        self.register(Arc::new(orch::OrchGate));
        self.register(Arc::new(orch::OrchStop));
        self.register(Arc::new(orch::OrchRetry));
    }

    /// Registers the three worker-only tools (`orch_ask`, `orch_note`,
    /// `orch_done`, DES-ORCH-010). They are never part of
    /// [`Self::m1`]: the host adds them only to orchestration worker
    /// registries, and `Session::tool_specs`/`Session::tool` hide them outside
    /// a worker session with a bound worker service.
    pub fn register_worker_orch_tools(&mut self) {
        self.register(Arc::new(worker_orch::OrchAsk));
        self.register(Arc::new(worker_orch::OrchNote));
        self.register(Arc::new(worker_orch::OrchDone));
    }

    /// Registers browser control tools unless [`DISABLE_WEB_TOOLS_ENV`] was set
    /// when this registry was built (for offline benchmarks).
    pub fn register_browser_tools(&mut self) {
        if self.web_tools_disabled {
            return;
        }
        browser::register_all(self);
        self.register(Arc::new(crate::browser_agent::BrowserTask));
        self.register(Arc::new(web_research::WebResearch::new()));
    }

    pub fn unregister_browser_tools(&mut self) {
        for name in browser::BROWSER_TOOL_NAMES {
            self.tools.remove(name);
        }
        self.tools.remove(browser::BROWSER_TASK_TOOL_NAME);
        self.tools.remove("web_research");
    }

    /// Registers `desktop_observe`/`desktop_act` backed by the host's safety
    /// gate. Only the orchestration host calls this, for workers.
    pub fn register_desktop_tools(&mut self, service: Arc<dyn desktop::DesktopService>) {
        self.register(Arc::new(desktop::DesktopObserve(Arc::clone(&service))));
        self.register(Arc::new(desktop::DesktopAct(service)));
    }

    /// Lệnh `solution_check` (FW2) trong `run_command`: không thuộc
    /// [`Self::m1`]; host đăng ký theo loại worker viết mã.
    pub fn register_solution_check(&mut self) {
        self.register(Arc::new(solution_check::RunCommandWithCheck));
    }

    /// `text_check` (FW3): không thuộc [`Self::m1`]; host đăng ký theo loại
    /// worker viết văn bản.
    pub fn register_text_check(&mut self) {
        self.register(Arc::new(text_check::TextCheck));
    }

    /// Registers the GUI tools (`gui_observe`, `gui_act`) for VM sessions with GUI enabled.
    pub fn register_gui_tools(&mut self) {
        self.register(Arc::new(gui::GuiObserve));
        self.register(Arc::new(gui::GuiAct));
    }

    pub fn unregister_gui_tools(&mut self) {
        for name in gui::GUI_TOOL_NAMES {
            self.tools.remove(name);
        }
    }

    /// Registers the `code_graph` tool for an installed graph service.
    pub fn register_code_graph_tool(&mut self, decide: bool) {
        self.register(Arc::new(crate::tools::code_graph::CodeGraph::new(decide)));
    }
}
