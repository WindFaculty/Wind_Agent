//! Maps settings between v3 `HostSettings` and the v4 sections.

use windagent_api_v4::error::ApiError;
use windagent_api_v4::ns::code::LspLanguage;
use windagent_api_v4::ns::model::DecisionBackendRef;
use windagent_api_v4::ns::session::Permission;
use windagent_api_v4::ns::setting as v4;
use windagent_api_v4::ns::usage::{BudgetPeriod, BudgetScope};
use windagent_api_v4::ns::vm::VmNetworkPreset;
use windagent_api_v4::value::{ModelRef, SafeU64};

use crate::v4::convert;
use crate::v4::error;

pub(super) fn u32_of(value: windagent_types::SafeU64) -> u32 {
    u32::try_from(value.get()).unwrap_or(u32::MAX)
}

fn u64_of(value: u32) -> windagent_types::SafeU64 {
    windagent_types::SafeU64::new(u64::from(value))
}

/// Seconds to milliseconds.
pub(super) fn ms(seconds: windagent_types::SafeU64) -> SafeU64 {
    SafeU64::new(seconds.get().saturating_mul(1000))
}

/// Milliseconds to whole seconds, rounded up so a positive value stays positive.
fn secs(millis: SafeU64) -> windagent_types::SafeU64 {
    windagent_types::SafeU64::saturating(millis.get().div_ceil(1000))
}

/// The types of the domains that the tables below translate.
mod domain {
    pub use windagent_agent_api::ContextProfile;
    pub use windagent_extension_api::{AcpAgentSource, AcpInstallMethod};
    pub use windagent_gateway_api::{SafetyBackend, SafetyJudgeMode, SearchBackend};
    pub use windagent_policy_api::SandboxMode;
}

macro_rules! pairs {
    ($(
        $to_v4:ident / $to_domain:ident: $old:ident = $new:ident { $($variant:ident),+ $(,)? }
    )+) => {$(
        pub(super) fn $to_v4(value: domain::$old) -> v4::$new {
            match value { $(domain::$old::$variant => v4::$new::$variant),+ }
        }

        fn $to_domain(value: v4::$new) -> domain::$old {
            match value { $(v4::$new::$variant => domain::$old::$variant),+ }
        }
    )+};
}

pairs! {
    safety_backend_v4 / safety_backend_domain: SafetyBackend = SafetyBackend { Local, Api, LocalThenApi }
    safety_mode_v4 / safety_mode_domain: SafetyJudgeMode = SafetyJudgeMode { Decision, Chat }
    search_backend_v4 / search_backend_domain: SearchBackend = SearchBackend { GeminiGrounding, Exa, Browser }
    sandbox_mode_v4 / sandbox_mode_domain: SandboxMode = SandboxMode { Restricted, JobOnly }
    context_profile_v4 / context_profile_domain: ContextProfile = ContextProfile { Auto, Interactive, Autonomous }
    acp_install_v4 / acp_install_domain: AcpInstallMethod = AcpInstallMethod { Binary, Npx, Uvx }
    acp_source_v4 / acp_source_domain: AcpAgentSource = AcpSource { Preset, Registry, User }
}

pub(super) fn budget_scope_v4(value: windagent_gateway_api::BudgetScope) -> BudgetScope {
    match value {
        windagent_gateway_api::BudgetScope::Total => BudgetScope::Total,
        windagent_gateway_api::BudgetScope::Provider => BudgetScope::Provider,
        windagent_gateway_api::BudgetScope::Background => BudgetScope::Background,
        windagent_gateway_api::BudgetScope::Department => BudgetScope::Department,
        windagent_gateway_api::BudgetScope::Project => BudgetScope::Project,
        windagent_gateway_api::BudgetScope::Employee => BudgetScope::Employee,
        windagent_gateway_api::BudgetScope::Task => BudgetScope::Task,
    }
}

fn budget_scope_domain(value: BudgetScope) -> windagent_gateway_api::BudgetScope {
    match value {
        BudgetScope::Total => windagent_gateway_api::BudgetScope::Total,
        BudgetScope::Provider => windagent_gateway_api::BudgetScope::Provider,
        BudgetScope::Background => windagent_gateway_api::BudgetScope::Background,
        BudgetScope::Department => windagent_gateway_api::BudgetScope::Department,
        BudgetScope::Project => windagent_gateway_api::BudgetScope::Project,
        BudgetScope::Employee => windagent_gateway_api::BudgetScope::Employee,
        BudgetScope::Task => windagent_gateway_api::BudgetScope::Task,
    }
}

pub(super) fn budget_period_v4(value: windagent_gateway_api::BudgetPeriod) -> BudgetPeriod {
    match value {
        windagent_gateway_api::BudgetPeriod::Day => BudgetPeriod::Day,
        windagent_gateway_api::BudgetPeriod::Month => BudgetPeriod::Month,
    }
}

fn budget_period_domain(value: BudgetPeriod) -> windagent_gateway_api::BudgetPeriod {
    match value {
        BudgetPeriod::Day => windagent_gateway_api::BudgetPeriod::Day,
        BudgetPeriod::Month => windagent_gateway_api::BudgetPeriod::Month,
    }
}

pub(super) fn network_v4(value: windagent_vm_api::VmNetworkPreset) -> VmNetworkPreset {
    match value {
        windagent_vm_api::VmNetworkPreset::Default => VmNetworkPreset::Default,
        windagent_vm_api::VmNetworkPreset::ProxyOnly => VmNetworkPreset::ProxyOnly,
        windagent_vm_api::VmNetworkPreset::Offline => VmNetworkPreset::Offline,
    }
}

fn network_domain(value: VmNetworkPreset) -> windagent_vm_api::VmNetworkPreset {
    match value {
        VmNetworkPreset::Default => windagent_vm_api::VmNetworkPreset::Default,
        VmNetworkPreset::ProxyOnly => windagent_vm_api::VmNetworkPreset::ProxyOnly,
        VmNetworkPreset::Offline => windagent_vm_api::VmNetworkPreset::Offline,
    }
}

pub(super) fn lsp_language_v4(value: windagent_code_api::LspLanguage) -> LspLanguage {
    match value {
        windagent_code_api::LspLanguage::Rust => LspLanguage::Rust,
        windagent_code_api::LspLanguage::Typescript => LspLanguage::Typescript,
        windagent_code_api::LspLanguage::Python => LspLanguage::Python,
    }
}

fn lsp_language_domain(value: LspLanguage) -> windagent_code_api::LspLanguage {
    match value {
        LspLanguage::Rust => windagent_code_api::LspLanguage::Rust,
        LspLanguage::Typescript => windagent_code_api::LspLanguage::Typescript,
        LspLanguage::Python => windagent_code_api::LspLanguage::Python,
    }
}

pub(super) fn permission_v4(mode: windagent_setting_api::HostPermissionMode) -> Permission {
    match mode {
        windagent_setting_api::HostPermissionMode::Auto => Permission::Auto,
        windagent_setting_api::HostPermissionMode::Ask => Permission::AskRisky,
        windagent_setting_api::HostPermissionMode::ReadOnly => Permission::ReadOnly,
    }
}

fn permission_domain(permission: Permission) -> windagent_setting_api::HostPermissionMode {
    match permission {
        Permission::Auto => windagent_setting_api::HostPermissionMode::Auto,
        Permission::AskRisky => windagent_setting_api::HostPermissionMode::Ask,
        Permission::ReadOnly => windagent_setting_api::HostPermissionMode::ReadOnly,
    }
}

pub(super) fn decision_v4(
    reference: &windagent_gateway_api::DecisionBackendRef,
) -> DecisionBackendRef {
    DecisionBackendRef {
        backend: match reference.backend {
            windagent_gateway_api::DecisionBackend::Ollama => {
                windagent_api_v4::ns::model::DecisionBackend::Ollama
            }
            windagent_gateway_api::DecisionBackend::Openrouter => {
                windagent_api_v4::ns::model::DecisionBackend::Openrouter
            }
            windagent_gateway_api::DecisionBackend::Gemini => {
                windagent_api_v4::ns::model::DecisionBackend::Gemini
            }
        },
        model: reference.model.clone(),
    }
}

fn decision_domain(reference: &DecisionBackendRef) -> windagent_gateway_api::DecisionBackendRef {
    use windagent_api_v4::ns::model::DecisionBackend as V4;
    windagent_gateway_api::DecisionBackendRef {
        backend: match reference.backend {
            V4::Ollama => windagent_gateway_api::DecisionBackend::Ollama,
            V4::Openrouter => windagent_gateway_api::DecisionBackend::Openrouter,
            V4::Gemini => windagent_gateway_api::DecisionBackend::Gemini,
        },
        model: reference.model.clone(),
    }
}

pub(super) fn model_v4(model: &windagent_types::ModelRef) -> ModelRef {
    convert::model_ref(model.clone())
}

fn model_domain(model: &ModelRef) -> windagent_types::ModelRef {
    convert::domain_model_ref(model.clone())
}

/// Replaces the sections present in `patch`; the rest of `next` is kept.
pub(super) fn apply_patch(
    next: &mut windagent_setting_api::HostSettings,
    patch: v4::SettingUpdateParams,
) -> Result<(), ApiError> {
    if let Some(agent) = patch.agent {
        apply_agent(next, agent);
    }
    if let Some(safety) = patch.safety {
        apply_safety(next, safety);
    }
    if let Some(search) = patch.web_search {
        next.web_search = Some(windagent_gateway_api::WebSearchSettings {
            backends: search
                .backends
                .into_iter()
                .map(search_backend_domain)
                .collect(),
            max_results: u64_of(search.max_results),
        });
    }
    if let Some(browser) = patch.browser {
        next.browser = Some(windagent_desktop_api::BrowserSettings {
            enabled: browser.enabled,
            driver_decision: browser.driver_decision.as_ref().map(decision_domain),
            max_steps: u64_of(browser.max_steps),
        });
    }
    if let Some(sandbox) = patch.sandbox {
        next.sandbox = Some(windagent_policy_api::SandboxSettings {
            mode: sandbox_mode_domain(sandbox.mode),
        });
    }
    if let Some(budget) = patch.budget {
        next.budgets = budget
            .items
            .into_iter()
            .map(|item| windagent_gateway_api::Budget {
                id: item.budget_id.0,
                scope: budget_scope_domain(item.scope),
                provider_id: item
                    .provider_id
                    .map(|id| windagent_types::ProviderId::from(id.0.as_str())),
                scope_id: item.scope_id,
                period: budget_period_domain(item.period),
                limit_usd: item.limit_usd,
            })
            .collect();
    }
    if let Some(routing) = patch.routing {
        apply_routing(next, routing);
    }
    if let Some(git_ai) = patch.git_ai {
        next.git_ai = Some(windagent_scm_api::GitAiSettings {
            enabled: git_ai.enabled,
            model_ref: git_ai.model_ref.as_ref().map(model_domain),
            commit_message_template: git_ai.commit_message_template,
            pull_request_template: git_ai.pull_request_template,
        });
    }
    if let Some(memory) = patch.memory {
        apply_memory(next, memory);
    }
    if let Some(lsp) = patch.lsp {
        apply_lsp(next, lsp);
    }
    if let Some(checkpoint) = patch.checkpoint {
        next.checkpoints = Some(windagent_session_api::CheckpointSettings {
            enabled: checkpoint.enabled,
            keep_turns: u64_of(checkpoint.keep_turns),
            keep_rescues: u64_of(checkpoint.keep_rescues),
            max_untracked_bytes: convert::domain_num(checkpoint.max_untracked_bytes),
        });
    }
    if let Some(code_graph) = patch.code_graph {
        next.code_graph = Some(windagent_code_api::CodeGraphSettings {
            agent_tool: code_graph.agent_tool,
        });
    }
    if let Some(context) = patch.context {
        next.context = Some(windagent_agent_api::ContextSettings {
            profile: context_profile_domain(context.profile),
            prepare: context.prepare.map(convert::domain_num),
            compact: context.compact.map(convert::domain_num),
            hard: context.hard.map(convert::domain_num),
            keep_recent_results: context.keep_recent_results.map(u64_of),
            mask_tranche_bytes: context.mask_tranche_bytes.map(convert::domain_num),
            repo_map_tokens: context.repo_map_tokens.map(u64_of),
            tail_verbatim_tokens: context.tail_verbatim_tokens.map(u64_of),
            system_budget_bytes: context.system_budget_bytes.map(convert::domain_num),
        });
    }
    if let Some(background) = patch.background {
        next.background = Some(windagent_setting_api::BackgroundSettings {
            enabled: background.enabled,
            max_parallel_runs: u64_of(background.max_parallel_runs),
            per_run_max_turns: u64_of(background.per_run_max_turns),
            per_run_max_tokens: convert::domain_num(background.per_run_max_tokens),
            per_run_timeout_secs: secs(background.per_run_timeout_ms),
        });
    }
    if let Some(notification) = patch.notification {
        let mut tray = next.tray.clone().unwrap_or_default();
        tray.notify_needs_approval = notification.needs_decision;
        tray.notify_failed = notification.failed;
        tray.notify_done = notification.done;
        next.tray = Some(tray);
    }
    if let Some(voice) = patch.voice {
        if voice.voice.trim().is_empty() {
            return Err(error::invalid(
                "voice.voice",
                "Tên giọng đọc không được để trống.",
            ));
        }
        next.voice = Some(windagent_assistant_api::VoiceSettings {
            voice: voice.voice,
            read_aloud: voice.read_aloud,
        });
    }
    if let Some(tray) = patch.tray {
        let mut current = next.tray.clone().unwrap_or_default();
        current.close_to_tray = tray.close_to_tray;
        current.autostart = tray.autostart;
        next.tray = Some(current);
    }
    if let Some(orchestration) = patch.orchestration {
        apply_orchestration(next, orchestration);
    }
    if let Some(trigger) = patch.trigger {
        if trigger.webhook_port > 65_535 {
            return Err(error::invalid(
                "trigger.webhook_port",
                "Cổng phải từ 0 đến 65535.",
            ));
        }
        let mut current = next.orchestration.clone().unwrap_or_default();
        current.triggers = windagent_schedule_api::TriggerSettings {
            enabled: trigger.enabled,
            webhook_bind: trigger.webhook_bind,
            webhook_port: u64_of(trigger.webhook_port),
            webhook_rate_limit_per_min: u64_of(trigger.webhook_rate_limit_per_min),
            default_poll_interval_secs: u64_of(trigger.default_poll_interval_secs),
        };
        next.orchestration = Some(current);
    }
    if let Some(insight) = patch.insight {
        next.look_around = Some(windagent_memory_api::LookAroundSettings {
            enabled: insight.enabled,
            schedule: insight.schedule,
            timezone: insight.timezone,
            model: insight.model_ref.as_ref().map(model_domain),
            workspace_id: insight
                .workspace_id
                .map(|id| windagent_types::WorkspaceId::from(id.0.as_str())),
            max_items: u64_of(insight.max_items),
        });
    }
    if let Some(vm) = patch.vm {
        next.vm = Some(windagent_vm_api::VmSettings {
            processors: u64_of(vm.processors),
            ram_mib: convert::domain_num(vm.ram_mib),
            ram_max_mib: vm.ram_max_mib.map(convert::domain_num),
            scratch_gib: u64_of(vm.scratch_gib),
            root_workload: vm.root_workload,
            network: network_domain(vm.network),
            work_quota_mib: vm.work_quota_mib.map(convert::domain_num),
            data_root: vm.data_root,
            runtime_root: vm.runtime_root,
            scratch_template: vm.scratch_template,
            gui: vm.gui,
        });
    }
    if let Some(shared) = patch.shared_vm {
        next.agent_vm = Some(windagent_vm_api::AgentVmSettings {
            processors: u64_of(shared.processors),
            memory_mib: convert::domain_num(shared.memory_mib),
            disk_gib: u64_of(shared.disk_gib),
            vm_name: shared.vm_name,
            shared_sessions: shared.shared_sessions,
            autoscale_cpu: shared.autoscale_cpu,
            autoscale_memory: shared.autoscale_memory,
            max_vcpu: shared.max_vcpu.map(u64_of),
            max_memory_mib: shared.max_memory_mib.map(convert::domain_num),
        });
    }
    if let Some(agents) = patch.external_agents {
        next.external_agents = agents
            .items
            .into_iter()
            .map(|entry| windagent_extension_api::ExternalAgentSetting {
                agent: entry.agent,
                enabled: entry.enabled,
                model: entry.model_ref.as_ref().map(model_domain),
            })
            .collect();
    }
    if let Some(agents) = patch.acp_agents {
        next.acp_agents = agents.items.into_iter().map(acp_agent_domain).collect();
    }
    Ok(())
}

fn apply_agent(next: &mut windagent_setting_api::HostSettings, agent: v4::AgentSetting) {
    next.default_execution = Some(convert::domain_execution(agent.default_execution));
    next.host_permission_mode = Some(permission_domain(agent.permission));
    next.default_model = agent.default_model.as_ref().map(model_domain);
    next.summary_model = agent.summary_model.as_ref().map(model_domain);
    next.max_steps = windagent_types::SafeU64::new(u64::from(agent.max_steps));
    next.command_timeout_s = secs(agent.command_timeout_ms);
    next.deny_path_globs = agent.deny_path_globs;
    next.deny_command_prefixes = agent.deny_command_prefixes;
    next.worktree_check_command = agent.worktree_check_command;
}

fn apply_safety(next: &mut windagent_setting_api::HostSettings, safety: v4::SafetySetting) {
    next.safety_judge = Some(windagent_gateway_api::SafetyJudgeSettings {
        enabled: safety.enabled,
        backend: safety_backend_domain(safety.backend),
        model: safety.model,
        mode: safety_mode_domain(safety.mode),
        block_threshold: format!("{}", safety.block_threshold),
        deadline_ms: convert::domain_num(safety.deadline_ms),
        load_timeout_ms: convert::domain_num(safety.load_timeout_ms),
        max_consecutive_blocks: u64_of(safety.max_consecutive_blocks),
        api_model: safety.api_model.as_ref().map(model_domain),
        api_deadline_ms: convert::domain_num(safety.api_deadline_ms),
    });
}

fn apply_routing(next: &mut windagent_setting_api::HostSettings, routing: v4::RoutingSetting) {
    next.routing = Some(windagent_gateway_api::RoutingSettings {
        free_first: routing.free_first,
        fallback_chain: routing.fallback_chain.iter().map(model_domain).collect(),
        breaker: windagent_gateway_api::BreakerSettings {
            failures: u64_of(routing.breaker.failures),
            window_s: secs(routing.breaker.window_ms),
            cooldown_s: secs(routing.breaker.cooldown_ms),
        },
        policy: routing
            .policy
            .map(|policy| windagent_gateway_api::GatewayPolicySettings {
                auth_quarantine_cooldown_s: policy.auth_quarantine_cooldown_ms.map(secs),
                quota_quarantine_cooldown_s: policy.quota_quarantine_cooldown_ms.map(secs),
                max_derived_candidates: policy.max_derived_candidates.map(u64_of),
                all_blocked_wait_ms: policy.all_blocked_wait_ms.map(convert::domain_num),
                adaptive_pacing: policy.adaptive_pacing,
                pacing_interval_ms: policy.pacing_interval_ms.map(convert::domain_num),
                max_inflight_per_provider: policy.max_inflight_per_provider.map(u64_of),
                quality_guard: policy.quality_guard,
            }),
    });
}

fn apply_memory(next: &mut windagent_setting_api::HostSettings, memory: v4::MemorySetting) {
    next.memory = Some(windagent_memory_api::MemorySettings {
        enabled: memory.enabled,
        model: memory.model_ref.as_ref().map(model_domain),
        fallback_model: memory.fallback_model_ref.as_ref().map(model_domain),
        idle_after_s: secs(memory.idle_after_ms),
        upkeep: windagent_memory_api::MemoryUpkeepSettings {
            enabled: memory.upkeep.enabled,
            schedule: memory.upkeep.schedule,
            timezone: memory.upkeep.timezone,
            model: memory.upkeep.model_ref.as_ref().map(model_domain),
            only_when_changed: memory.upkeep.only_when_changed,
            max_loss_percent: u64_of(memory.upkeep.max_loss_percent),
        },
    });
}

fn apply_lsp(next: &mut windagent_setting_api::HostSettings, lsp: v4::LspSetting) {
    next.lsp = Some(windagent_code_api::LspSettings {
        enabled: lsp.enabled,
        attach_diagnostics: lsp.attach_diagnostics,
        idle_stop_s: secs(lsp.idle_stop_ms),
        max_servers: u64_of(lsp.max_servers),
        installed: lsp
            .installed
            .into_iter()
            .map(|entry| windagent_code_api::LspInstalledEntry {
                language: lsp_language_domain(entry.language),
                path: entry.path,
                version: entry.version,
                artifacts: entry
                    .artifacts
                    .into_iter()
                    .map(|artifact| windagent_code_api::LspArtifact {
                        name: artifact.name,
                        version: artifact.version,
                        sha256: artifact.sha256,
                    })
                    .collect(),
            })
            .collect(),
    });
}

fn apply_orchestration(
    next: &mut windagent_setting_api::HostSettings,
    orchestration: v4::OrchestrationSetting,
) {
    let triggers = next
        .orchestration
        .as_ref()
        .map(|current| current.triggers.clone())
        .unwrap_or_default();
    next.orchestration = Some(windagent_setting_api::OrchestrationSettings {
        enabled: orchestration.enabled,
        circuit_breaker_failures: orchestration.circuit_breaker_failures,
        max_depth: orchestration.max_depth,
        max_parallel_workers: u64_of(orchestration.max_parallel_workers),
        min_free_disk_gb: u64_of(orchestration.min_free_disk_gb),
        coordinator_can_approve: orchestration.coordinator_can_approve,
        worker_desktop: orchestration.worker_desktop,
        triggers,
        external_workers_enabled: orchestration.external_workers_enabled,
    });
}

fn acp_agent_domain(agent: v4::AcpAgentConfig) -> windagent_extension_api::AcpAgentConfig {
    windagent_extension_api::AcpAgentConfig {
        name: agent.name,
        command: agent.command,
        args: agent.args,
        id: agent.id,
        env: agent
            .env
            .into_iter()
            .map(|var| windagent_extension_api::AcpEnvVar {
                name: var.name,
                value: var.value,
                credential: var.credential,
            })
            .collect(),
        install_method: agent.install_method.map(acp_install_domain),
        resolved_command: agent.resolved_command,
        source: acp_source_domain(agent.source),
        declaration_pin: agent.declaration_pin.map(|pin| {
            windagent_extension_api::AcpDeclarationPin {
                resolved_command: pin.resolved_command,
                args: pin.args,
                package_version: pin.package_version,
                hash: pin.hash,
            }
        }),
    }
}
