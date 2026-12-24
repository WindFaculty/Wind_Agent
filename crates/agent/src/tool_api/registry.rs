//! Tool registry core (profile filtering, specs) without concrete tools.

use std::collections::BTreeMap;
use std::sync::Arc;

use windagent_gateway_api::ToolSpec;
use windagent_session_api::SessionMode;

use super::contract::{Tool, ToolManifest, ToolProfile};

/// Environment variable that disables registering web and browser tools
/// (`web_fetch`, `web_search`, `browser_*`, `browser_task`). Exists for
/// offline benchmarks.
pub const DISABLE_WEB_TOOLS_ENV: &str = "WINDAGENT_DISABLE_WEB_TOOLS";

/// The tools a program was built with. A session starts from `standard` and
/// switches the optional groups as its surroundings change.
pub trait Toolset: Send + Sync {
    fn standard(&self) -> ToolRegistry;
    fn set_browser(&self, registry: &mut ToolRegistry, on: bool);
    fn set_gui(&self, registry: &mut ToolRegistry, on: bool);
    /// `decide` offers only the questions that help choose what to read.
    fn add_code_graph(&self, registry: &mut ToolRegistry, decide: bool);
}

/// Name to implementation. F7 adds `web_fetch` and `spawn_agent` with
/// [`ToolRegistry::register`]; the agent loop does not change.
#[derive(Default, Clone)]
pub struct ToolRegistry {
    tools: BTreeMap<String, Arc<dyn Tool>>,
    /// Read once from [`DISABLE_WEB_TOOLS_ENV`] when built via
    /// [`ToolRegistry::m1`] so offline benchmarks never expose web/browser tools.
    web_tools_disabled: bool,
    /// Hồ sơ công cụ của registry này (M4 P2.1): lưu trên registry và đọc lúc
    /// [`Self::specs`] (request-time). Mặc định `Interactive` (toàn bộ registry
    /// như cũ); phiên đích danh đặt qua [`Self::set_profile`] hoặc
    /// [`Self::filtered`].
    profile: ToolProfile,
    /// Bộ lọc cuối theo loại worker (FW4): tên ngoài danh sách không đăng ký
    /// được nữa.
    only: Option<Vec<&'static str>>,
    /// Skill bundled được phép hiện theo loại worker; `None` là tất cả.
    skills: Option<&'static [&'static str]>,
}

impl ToolRegistry {
    pub fn set_bundled_skills(&mut self, names: &'static [&'static str]) {
        self.skills = Some(names);
    }

    #[must_use]
    pub fn bundled_skills(&self) -> Option<&'static [&'static str]> {
        self.skills
    }

    /// Giữ lại đúng các công cụ trong `names`, kể cả với công cụ đăng ký sau.
    pub fn restrict_to(&mut self, names: Vec<&'static str>) {
        self.retain_only(&names);
        self.only = Some(names);
    }

    /// An empty registry that follows the environment.
    ///
    /// Reads [`DISABLE_WEB_TOOLS_ENV`] once when built: when set to any value
    /// (for offline benchmarks), `web_fetch`, `web_search` and any later
    /// [`Self::register_browser_tools`] calls are skipped.
    #[must_use]
    pub fn from_env() -> Self {
        Self {
            tools: BTreeMap::new(),
            web_tools_disabled: std::env::var_os(DISABLE_WEB_TOOLS_ENV).is_some(),
            profile: ToolProfile::from_env().unwrap_or_default(),
            only: None,
            skills: None,
        }
    }

    #[must_use]
    pub fn web_tools_disabled(&self) -> bool {
        self.web_tools_disabled
    }

    pub fn remove(&mut self, name: &str) {
        self.tools.remove(name);
    }

    /// PH21: an empty registry (zero tools) for host-enforced `ToolProfile::None`.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            tools: BTreeMap::new(),
            web_tools_disabled: true,
            profile: ToolProfile::None,
            only: None,
            skills: None,
        }
    }

    /// Returns a copy without one tool (child sessions at the depth limit).
    #[must_use]
    pub fn without(&self, name: &str) -> Self {
        let mut registry = self.clone();
        registry.tools.remove(name);
        registry
    }

    /// Hồ sơ công cụ hiện lưu trên registry này.
    #[must_use]
    pub fn profile(&self) -> ToolProfile {
        self.profile
    }

    /// Đặt hồ sơ công cụ; [`Self::specs`] sẽ chỉ đưa ra các công cụ được hồ sơ
    /// cho phép. Không gỡ công cụ khỏi registry.
    pub fn set_profile(&mut self, profile: ToolProfile) {
        self.profile = profile;
    }

    /// Giữ lại đúng các công cụ có tên trong `names`, gỡ mọi công cụ còn lại.
    pub fn retain_only(&mut self, names: &[&str]) {
        self.tools.retain(|name, _| names.contains(&name.as_str()));
    }

    /// Bản sao chỉ còn các công cụ mà `profile` cho phép, đồng thời lưu hồ sơ
    /// đó lên registry. Công cụ chưa đăng ký được hiểu là vắng mặt.
    #[must_use]
    pub fn filtered(&self, profile: ToolProfile) -> Self {
        let mut registry = self.clone();
        registry.profile = profile;
        registry.tools.retain(|name, _| profile.allows(name));
        registry
    }

    /// Tên mọi công cụ đã đăng ký, theo thứ tự của `BTreeMap` (ổn định).
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        self.tools.keys().cloned().collect()
    }

    pub fn register(&mut self, tool: Arc<dyn Tool>) {
        if let Some(only) = &self.only
            && !only.contains(&tool.manifest().name.as_str())
        {
            return;
        }
        self.tools.insert(tool.manifest().name.clone(), tool);
    }

    /// Removes all dynamic `mcp__*` tools registered on this session.
    pub fn unregister_mcp_tools(&mut self) {
        self.tools.retain(|name, _| !name.starts_with("mcp__"));
    }

    /// Replaces the dynamic `mcp__*` tools registered on this session (DES-G5-107).
    pub fn replace_mcp_tools(&mut self, tools: Vec<Arc<dyn Tool>>) {
        self.unregister_mcp_tools();
        for tool in tools {
            self.register(tool);
        }
    }

    #[must_use]
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.get(name).cloned()
    }

    /// Lọc theo hồ sơ tại request-time: chỉ công cụ đã đăng ký (capability
    /// `web` chỉ khi registered) và được [`ToolProfile::allows`] cho phép mới
    /// được gửi cho model. `Interactive` giữ nguyên toàn bộ registry như cũ,
    /// mode gate vẫn chặn lúc thực thi.
    #[must_use]
    pub fn specs(&self) -> Vec<ToolSpec> {
        self.specs_for(self.profile)
    }

    /// Hồ sơ hiệu lực cho một phiên ở `mode`: hồ sơ đã đặt trên registry
    /// (hoặc override môi trường) thắng; registry còn `Interactive` thì suy
    /// từ mode (M4 CT-1), để phiên Autonomous tự nhận allowlist của nó.
    #[must_use]
    pub fn effective_profile(&self, mode: SessionMode) -> ToolProfile {
        if self.profile == ToolProfile::Interactive && ToolProfile::from_env().is_none() {
            ToolProfile::from_mode(mode, false)
        } else {
            self.profile
        }
    }

    /// Như [`Self::specs`] nhưng với hồ sơ cho trước (phiên host).
    #[must_use]
    pub fn specs_for(&self, profile: ToolProfile) -> Vec<ToolSpec> {
        self.specs_in(profile, false)
    }

    /// Như [`Self::specs_for`], mô tả theo loại phiên (`vm`).
    #[must_use]
    pub fn specs_in(&self, profile: ToolProfile, vm: bool) -> Vec<ToolSpec> {
        self.tools
            .values()
            .filter(|tool| profile.allows(&tool.manifest().name))
            .map(|tool| {
                let manifest = tool.manifest_for(profile);
                ToolSpec {
                    name: manifest.name.clone(),
                    description: tool.description_in(profile, vm),
                    parameters: manifest.parameters.clone(),
                    kind: windagent_gateway_api::ToolKindIr::Function,
                }
            })
            .collect()
    }

    #[must_use]
    pub fn manifests(&self) -> Vec<&ToolManifest> {
        self.tools.values().map(|tool| tool.manifest()).collect()
    }
}
