//! Maps settings between v3 `HostSettings` and the v4 sections.

use windagent_api_v4::error::ApiError;
use windagent_api_v4::ns::code::LspLanguage;
use windagent_api_v4::ns::model::DecisionBackendRef;
use windagent_api_v4::ns::session::Permission;
use windagent_api_v4::ns::setting as v4;
use windagent_api_v4::ns::usage::{BudgetPeriod, BudgetScope};
use windagent_api_v4::ns::vm::VmNetworkPreset;
use windagent_api_v4::value::{ModelRef, SafeU64};
use windagent_protocol::v3;

use crate::v4::convert;
use crate::v4::error;

pub(super) fn u32_of(value: v3::SafeU64) -> u32 {
    u32::try_from(value.get()).unwrap_or(u32::MAX)
}

fn u64_of(value: u32) -> v3::SafeU64 {
    v3::SafeU64::new(u64::from(value))
}

/// Seconds to milliseconds.
pub(super) fn ms(seconds: v3::SafeU64) -> SafeU64 {
    SafeU64::new(seconds.get().saturating_mul(1000))
}

/// Milliseconds to whole seconds, rounded up so a positive value stays positive.
fn secs(millis: SafeU64) -> v3::SafeU64 {
    v3::SafeU64::saturating(millis.get().div_ceil(1000))
}

macro_rules! pairs {
    ($(
        $to_v4:ident / $to_v3:ident: $old:ident = $new:ident { $($variant:ident),+ $(,)? }
    )+) => {$(
        pub(super) fn $to_v4(value: v3::$old) -> v4::$new {
            match value { $(v3::$old::$variant => v4::$new::$variant),+ }
        }

        fn $to_v3(value: v4::$new) -> v3::$old {
            match value { $(v4::$new::$variant => v3::$old::$variant),+ }
        }
    )+};
}

pairs! {
    safety_backend_v4 / safety_backend_v3: SafetyBackend = SafetyBackend { Local, Api, LocalThenApi }
    safety_mode_v4 / safety_mode_v3: SafetyJudgeMode = SafetyJudgeMode { Decision, Chat }
    search_backend_v4 / search_backend_v3: SearchBackend = SearchBackend { GeminiGrounding, Exa, Browser }
    sandbox_mode_v4 / sandbox_mode_v3: SandboxMode = SandboxMode { Restricted, JobOnly }
    context_profile_v4 / context_profile_v3: ContextProfile = ContextProfile { Auto, Interactive, Autonomous }
    acp_install_v4 / acp_install_v3: AcpInstallMethod = AcpInstallMethod { Binary, Npx, Uvx }
    acp_source_v4 / acp_source_v3: AcpAgentSource = AcpSource { Preset, Registry, User }
}

pub(super) fn budget_scope_v4(value: v3::BudgetScope) -> BudgetScope {
    match value {
        v3::BudgetScope::Total => BudgetScope::Total,
        v3::BudgetScope::Provider => BudgetScope::Provider,
        v3::BudgetScope::Background => BudgetScope::Background,
        v3::BudgetScope::Department => BudgetScope::Department,
        v3::BudgetScope::Project => BudgetScope::Project,
        v3::BudgetScope::Employee => BudgetScope::Employee,
        v3::BudgetScope::Task => BudgetScope::Task,
    }
}

fn budget_scope_v3(value: BudgetScope) -> v3::BudgetScope {
    match value {
        BudgetScope::Total => v3::BudgetScope::Total,
        BudgetScope::Provider => v3::BudgetScope::Provider,
        BudgetScope::Background => v3::BudgetScope::Background,
        BudgetScope::Department => v3::BudgetScope::Department,
        BudgetScope::Project => v3::BudgetScope::Project,
        BudgetScope::Employee => v3::BudgetScope::Employee,
        BudgetScope::Task => v3::BudgetScope::Task,
    }
}

pub(super) fn budget_period_v4(value: v3::BudgetPeriod) -> BudgetPeriod {
    match value {
        v3::BudgetPeriod::Day => BudgetPeriod::Day,
        v3::BudgetPeriod::Month => BudgetPeriod::Month,
    }
}

fn budget_period_v3(value: BudgetPeriod) -> v3::BudgetPeriod {
    match value {
        BudgetPeriod::Day => v3::BudgetPeriod::Day,
        BudgetPeriod::Month => v3::BudgetPeriod::Month,
    }
}

pub(super) fn network_v4(value: v3::VmNetworkPreset) -> VmNetworkPreset {
    match value {
        v3::VmNetworkPreset::Default => VmNetworkPreset::Default,
        v3::VmNetworkPreset::ProxyOnly => VmNetworkPreset::ProxyOnly,
        v3::VmNetworkPreset::Offline => VmNetworkPreset::Offline,
    }
}

fn network_v3(value: VmNetworkPreset) -> v3::VmNetworkPreset {
    match value {
        VmNetworkPreset::Default => v3::VmNetworkPreset::Default,
        VmNetworkPreset::ProxyOnly => v3::VmNetworkPreset::ProxyOnly,
        VmNetworkPreset::Offline => v3::VmNetworkPreset::Offline,
    }
}

pub(super) fn lsp_language_v4(value: v3::LspLanguage) -> LspLanguage {
    match value {
        v3::LspLanguage::Rust => LspLanguage::Rust,
        v3::LspLanguage::Typescript => LspLanguage::Typescript,
        v3::LspLanguage::Python => LspLanguage::Python,
    }
}

fn lsp_language_v3(value: LspLanguage) -> v3::LspLanguage {
    match value {
        LspLanguage::Rust => v3::LspLanguage::Rust,
        LspLanguage::Typescript => v3::LspLanguage::Typescript,
        LspLanguage::Python => v3::LspLanguage::Python,
    }
}

pub(super) fn permission_v4(mode: v3::HostPermissionMode) -> Permission {
    match mode {
        v3::HostPermissionMode::Auto => Permission::Auto,
        v3::HostPermissionMode::Ask => Permission::AskRisky,
        v3::HostPermissionMode::ReadOnly => Permission::ReadOnly,
    }
}

fn permission_v3(permission: Permission) -> v3::HostPermissionMode {
    match permission {
        Permission::Auto => v3::HostPermissionMode::Auto,
        Permission::AskRisky => v3::HostPermissionMode::Ask,
        Permission::ReadOnly => v3::HostPermissionMode::ReadOnly,
    }
}

pub(super) fn decision_v4(reference: &v3::DecisionBackendRef) -> DecisionBackendRef {
    DecisionBackendRef {
        backend: match reference.backend {
            v3::DecisionBackend::Ollama => windagent_api_v4::ns::model::DecisionBackend::Ollama,
            v3::DecisionBackend::Openrouter => {
                windagent_api_v4::ns::model::DecisionBackend::Openrouter
            }
            v3::DecisionBackend::Gemini => windagent_api_v4::ns::model::DecisionBackend::Gemini,
        },
        model: reference.model.clone(),
    }
}

fn decision_v3(reference: &DecisionBackendRef) -> v3::DecisionBackendRef {
    use windagent_api_v4::ns::model::DecisionBackend as V4;
    v3::DecisionBackendRef {
        backend: match reference.backend {
            V4::Ollama => v3::DecisionBackend::Ollama,
            V4::Openrouter => v3::DecisionBackend::Openrouter,
            V4::Gemini => v3::DecisionBackend::Gemini,
        },
        model: reference.model.clone(),
    }
}

pub(super) fn model_v4(model: &v3::ModelRef) -> ModelRef {
    convert::model_ref(model.clone())
}

fn model_v3(model: &ModelRef) -> v3::ModelRef {
    convert::v3_model_ref(model.clone())
}

/// Replaces the sections present in `patch`; the rest of `next` is kept.
pub(super) fn apply_patch(
    next: &mut v3::HostSettings,
    patch: v4::SettingUpdateParams,
) -> Result<(), ApiError> {
    if let Some(agent) = patch.agent {
        apply_agent(next, agent);
    }
    if let Some(safety) = patch.safety {
        apply_safety(next, safety);
    }
    if let Some(search) = patch.web_search {
        next.web_search = Some(v3::WebSearchSettings {
            backends: search.backends.into_iter().map(search_backend_v3).collect(),
            max_results: u64_of(search.max_results),
        });
    }
    if let Some(browser) = patch.browser {
        next.browser = Some(v3::BrowserSettings {
            enabled: browser.enabled,
            driver_decision: browser.driver_decision.as_ref().map(decision_v3),
            max_steps: u64_of(browser.max_steps),
        });
    }
    if let Some(sandbox) = patch.sandbox {
        next.sandbox = Some(v3::SandboxSettings {
            mode: sandbox_mode_v3(sandbox.mode),
        });
    }
    if let Some(budget) = patch.budget {
        next.budgets = budget
            .items
            .into_iter()
            .map(|item| v3::Budget {
                id: item.budget_id.0,
                scope: budget_scope_v3(item.scope),
                provider_id: item
                    .provider_id
                    .map(|id| v3::ProviderId::from(id.0.as_str())),
                scope_id: item.scope_id,
                period: budget_period_v3(item.period),
                limit_usd: item.limit_usd,
            })
            .collect();
    }
    if let Some(routing) = patch.routing {
        apply_routing(next, routing);
    }
    if let Some(git_ai) = patch.git_ai {
        next.git_ai = Some(v3::GitAiSettings {
            enabled: git_ai.enabled,
            model_ref: git_ai.model_ref.as_ref().map(model_v3),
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
        next.checkpoints = Some(v3::CheckpointSettings {
            enabled: checkpoint.enabled,
            keep_turns: u64_of(checkpoint.keep_turns),
            keep_rescues: u64_of(checkpoint.keep_rescues),
            max_untracked_bytes: convert::v3_num(checkpoint.max_untracked_bytes),
        });
    }
    if let Some(code_graph) = patch.code_graph {
        next.code_graph = Some(v3::CodeGraphSettings {
            agent_tool: code_graph.agent_tool,
        });
    }
    if let Some(context) = patch.context {
        next.context = Some(v3::ContextSettings {
            profile: context_profile_v3(context.profile),
            prepare: context.prepare.map(convert::v3_num),
            compact: context.compact.map(convert::v3_num),
            hard: context.hard.map(convert::v3_num),
            keep_recent_results: context.keep_recent_results.map(u64_of),
            mask_tranche_bytes: context.mask_tranche_bytes.map(convert::v3_num),
            repo_map_tokens: context.repo_map_tokens.map(u64_of),
            tail_verbatim_tokens: context.tail_verbatim_tokens.map(u64_of),
            system_budget_bytes: context.system_budget_bytes.map(convert::v3_num),
        });
    }
    if let Some(background) = patch.background {
        next.background = Some(v3::BackgroundSettings {
            enabled: background.enabled,
            max_parallel_runs: u64_of(background.max_parallel_runs),
            per_run_max_turns: u64_of(background.per_run_max_turns),
            per_run_max_tokens: convert::v3_num(background.per_run_max_tokens),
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
        next.voice = Some(v3::VoiceSettings {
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
        current.triggers = v3::TriggerSettings {
            enabled: trigger.enabled,
            webhook_bind: trigger.webhook_bind,
            webhook_port: u64_of(trigger.webhook_port),
            webhook_rate_limit_per_min: u64_of(trigger.webhook_rate_limit_per_min),
            default_poll_interval_secs: u64_of(trigger.default_poll_interval_secs),
        };
        next.orchestration = Some(current);
    }
    if let Some(insight) = patch.insight {
        next.look_around = Some(v3::LookAroundSettings {
            enabled: insight.enabled,
            schedule: insight.schedule,
            timezone: insight.timezone,
            model: insight.model_ref.as_ref().map(model_v3),
            workspace_id: insight
                .workspace_id
                .map(|id| v3::WorkspaceId::from(id.0.as_str())),
            max_items: u64_of(insight.max_items),
        });
    }
    if let Some(vm) = patch.vm {
        next.vm = Some(v3::VmSettings {
            processors: u64_of(vm.processors),
            ram_mib: convert::v3_num(vm.ram_mib),
            ram_max_mib: vm.ram_max_mib.map(convert::v3_num),
            scratch_gib: u64_of(vm.scratch_gib),
            root_workload: vm.root_workload,
            network: network_v3(vm.network),
            work_quota_mib: vm.work_quota_mib.map(convert::v3_num),
            data_root: vm.data_root,
            runtime_root: vm.runtime_root,
            scratch_template: vm.scratch_template,
            gui: vm.gui,
        });
    }
    if let Some(shared) = patch.shared_vm {
        next.agent_vm = Some(v3::AgentVmSettings {
            processors: u64_of(shared.processors),
            memory_mib: convert::v3_num(shared.memory_mib),
            disk_gib: u64_of(shared.disk_gib),
            vm_name: shared.vm_name,
            shared_sessions: shared.shared_sessions,
            autoscale_cpu: shared.autoscale_cpu,
            autoscale_memory: shared.autoscale_memory,
            max_vcpu: shared.max_vcpu.map(u64_of),
            max_memory_mib: shared.max_memory_mib.map(convert::v3_num),
        });
    }
    if let Some(agents) = patch.external_agents {
        next.external_agents = agents
            .items
            .into_iter()
            .map(|entry| v3::ExternalAgentSetting {
                agent: entry.agent,
                enabled: entry.enabled,
                model: entry.model_ref.as_ref().map(model_v3),
            })
            .collect();
    }
    if let Some(agents) = patch.acp_agents {
        next.acp_agents = agents.items.into_iter().map(acp_agent_v3).collect();
    }
    Ok(())
}

fn apply_agent(next: &mut v3::HostSettings, agent: v4::AgentSetting) {
    next.default_execution = Some(convert::v3_execution(agent.default_execution));
    next.host_permission_mode = Some(permission_v3(agent.permission));
    next.default_model = agent.default_model.as_ref().map(model_v3);
    next.summary_model = agent.summary_model.as_ref().map(model_v3);
    next.max_steps = v3::SafeU64::new(u64::from(agent.max_steps));
    next.command_timeout_s = secs(agent.command_timeout_ms);
    next.deny_path_globs = agent.deny_path_globs;
    next.deny_command_prefixes = agent.deny_command_prefixes;
    next.worktree_check_command = agent.worktree_check_command;
}

fn apply_safety(next: &mut v3::HostSettings, safety: v4::SafetySetting) {
    next.safety_judge = Some(v3::SafetyJudgeSettings {
        enabled: safety.enabled,
        backend: safety_backend_v3(safety.backend),
        model: safety.model,
        mode: safety_mode_v3(safety.mode),
        block_threshold: format!("{}", safety.block_threshold),
        deadline_ms: convert::v3_num(safety.deadline_ms),
        load_timeout_ms: convert::v3_num(safety.load_timeout_ms),
        max_consecutive_blocks: u64_of(safety.max_consecutive_blocks),
        api_model: safety.api_model.as_ref().map(model_v3),
        api_deadline_ms: convert::v3_num(safety.api_deadline_ms),
    });
}

fn apply_routing(next: &mut v3::HostSettings, routing: v4::RoutingSetting) {
    next.routing = Some(v3::RoutingSettings {
        free_first: routing.free_first,
        fallback_chain: routing.fallback_chain.iter().map(model_v3).collect(),
        breaker: v3::BreakerSettings {
            failures: u64_of(routing.breaker.failures),
            window_s: secs(routing.breaker.window_ms),
            cooldown_s: secs(routing.breaker.cooldown_ms),
        },
        policy: routing.policy.map(|policy| v3::GatewayPolicySettings {
            auth_quarantine_cooldown_s: policy.auth_quarantine_cooldown_ms.map(secs),
            quota_quarantine_cooldown_s: policy.quota_quarantine_cooldown_ms.map(secs),
            max_derived_candidates: policy.max_derived_candidates.map(u64_of),
            all_blocked_wait_ms: policy.all_blocked_wait_ms.map(convert::v3_num),
            adaptive_pacing: policy.adaptive_pacing,
            pacing_interval_ms: policy.pacing_interval_ms.map(convert::v3_num),
            max_inflight_per_provider: policy.max_inflight_per_provider.map(u64_of),
            quality_guard: policy.quality_guard,
        }),
    });
}

fn apply_memory(next: &mut v3::HostSettings, memory: v4::MemorySetting) {
    next.memory = Some(v3::MemorySettings {
        enabled: memory.enabled,
        model: memory.model_ref.as_ref().map(model_v3),
        fallback_model: memory.fallback_model_ref.as_ref().map(model_v3),
        idle_after_s: secs(memory.idle_after_ms),
        upkeep: v3::MemoryUpkeepSettings {
            enabled: memory.upkeep.enabled,
            schedule: memory.upkeep.schedule,
            timezone: memory.upkeep.timezone,
            model: memory.upkeep.model_ref.as_ref().map(model_v3),
            only_when_changed: memory.upkeep.only_when_changed,
            max_loss_percent: u64_of(memory.upkeep.max_loss_percent),
        },
    });
}

fn apply_lsp(next: &mut v3::HostSettings, lsp: v4::LspSetting) {
    next.lsp = Some(v3::LspSettings {
        enabled: lsp.enabled,
        attach_diagnostics: lsp.attach_diagnostics,
        idle_stop_s: secs(lsp.idle_stop_ms),
        max_servers: u64_of(lsp.max_servers),
        installed: lsp
            .installed
            .into_iter()
            .map(|entry| v3::LspInstalledEntry {
                language: lsp_language_v3(entry.language),
                path: entry.path,
                version: entry.version,
                artifacts: entry
                    .artifacts
                    .into_iter()
                    .map(|artifact| v3::LspArtifact {
                        name: artifact.name,
                        version: artifact.version,
                        sha256: artifact.sha256,
                    })
                    .collect(),
            })
            .collect(),
    });
}

fn apply_orchestration(next: &mut v3::HostSettings, orchestration: v4::OrchestrationSetting) {
    let triggers = next
        .orchestration
        .as_ref()
        .map(|current| current.triggers.clone())
        .unwrap_or_default();
    next.orchestration = Some(v3::OrchestrationSettings {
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

fn acp_agent_v3(agent: v4::AcpAgentConfig) -> v3::AcpAgentConfig {
    v3::AcpAgentConfig {
        name: agent.name,
        command: agent.command,
        args: agent.args,
        id: agent.id,
        env: agent
            .env
            .into_iter()
            .map(|var| v3::AcpEnvVar {
                name: var.name,
                value: var.value,
                credential: var.credential,
            })
            .collect(),
        install_method: agent.install_method.map(acp_install_v3),
        resolved_command: agent.resolved_command,
        source: acp_source_v3(agent.source),
        declaration_pin: agent.declaration_pin.map(|pin| v3::AcpDeclarationPin {
            resolved_command: pin.resolved_command,
            args: pin.args,
            package_version: pin.package_version,
            hash: pin.hash,
        }),
    }
}
