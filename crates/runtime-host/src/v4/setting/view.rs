//! Settings sections as v4 objects.

use windagent_api_v4::ns::code::LspArtifact;
use windagent_api_v4::ns::setting::{self as v4, LspInstalled};
use windagent_api_v4::ns::vm::VmSettings;
use windagent_api_v4::value::{BudgetId, ProviderId, SafeU64};

use crate::v4::convert;
use crate::v4::setting::convert::{
    acp_install_v4, acp_source_v4, budget_period_v4, budget_scope_v4, context_profile_v4,
    decision_v4, lsp_language_v4, model_v4, ms, network_v4, permission_v4, safety_backend_v4,
    safety_mode_v4, sandbox_mode_v4, search_backend_v4, u32_of,
};

/// The whole `Setting` view of the stored settings with `revision`.
#[must_use]
pub(super) fn setting_view(
    settings: &windagent_setting_api::HostSettings,
    revision: u64,
) -> v4::Setting {
    let tray = settings.tray.clone().unwrap_or_default();
    v4::Setting {
        revision: SafeU64::new(revision),
        agent: agent_view(settings),
        safety: safety_view(settings),
        web_search: web_search_view(settings),
        browser: browser_view(settings),
        sandbox: sandbox_view(settings),
        budget: budget_view(settings),
        routing: routing_view(settings),
        git_ai: git_ai_view(settings),
        memory: memory_view(settings),
        lsp: lsp_view(settings),
        checkpoint: checkpoint_view(settings),
        code_graph: code_graph_view(settings),
        context: context_view(settings),
        background: background_view(settings),
        notification: v4::NotificationSetting {
            needs_decision: tray.notify_needs_approval,
            failed: tray.notify_failed,
            done: tray.notify_done,
        },
        voice: voice_view(settings),
        tray: v4::TraySetting {
            close_to_tray: tray.close_to_tray,
            autostart: tray.autostart,
        },
        orchestration: orchestration_view(settings),
        trigger: trigger_view(settings),
        insight: insight_view(settings),
        vm: vm_view(settings),
        shared_vm: shared_vm_view(settings),
        external_agents: v4::ExternalAgentsSetting {
            items: settings
                .external_agents
                .iter()
                .map(|entry| v4::ExternalAgentConfig {
                    agent: entry.agent.clone(),
                    enabled: entry.enabled,
                    model_ref: entry.model.as_ref().map(model_v4),
                })
                .collect(),
        },
        acp_agents: v4::AcpAgentsSetting {
            items: settings.acp_agents.iter().map(acp_agent_view).collect(),
        },
    }
}

fn agent_view(settings: &windagent_setting_api::HostSettings) -> v4::AgentSetting {
    v4::AgentSetting {
        default_execution: convert::execution(settings.effective_default_execution()),
        permission: permission_v4(settings.host_permission_mode.unwrap_or_default()),
        default_model: settings.default_model.as_ref().map(model_v4),
        summary_model: settings.summary_model.as_ref().map(model_v4),
        max_steps: u32_of(settings.max_steps),
        command_timeout_ms: ms(settings.command_timeout_s),
        deny_path_globs: settings.deny_path_globs.clone(),
        deny_command_prefixes: settings.deny_command_prefixes.clone(),
        worktree_check_command: settings.worktree_check_command.clone(),
    }
}

fn safety_view(settings: &windagent_setting_api::HostSettings) -> v4::SafetySetting {
    let judge = settings.safety_judge.clone().unwrap_or_default();
    v4::SafetySetting {
        enabled: judge.enabled,
        backend: safety_backend_v4(judge.backend),
        model: judge.model,
        mode: safety_mode_v4(judge.mode),
        block_threshold: judge.block_threshold.trim().parse::<f64>().unwrap_or(0.05),
        deadline_ms: convert::num(judge.deadline_ms),
        load_timeout_ms: convert::num(judge.load_timeout_ms),
        max_consecutive_blocks: u32_of(judge.max_consecutive_blocks),
        api_model: judge.api_model.as_ref().map(model_v4),
        api_deadline_ms: convert::num(judge.api_deadline_ms),
    }
}

fn web_search_view(settings: &windagent_setting_api::HostSettings) -> v4::WebSearchSetting {
    let search =
        settings
            .web_search
            .clone()
            .unwrap_or_else(|| windagent_gateway_api::WebSearchSettings {
                backends: vec![
                    windagent_gateway_api::SearchBackend::GeminiGrounding,
                    windagent_gateway_api::SearchBackend::Exa,
                    windagent_gateway_api::SearchBackend::Browser,
                ],
                max_results: windagent_types::SafeU64::new(5),
            });
    v4::WebSearchSetting {
        backends: search.backends.into_iter().map(search_backend_v4).collect(),
        max_results: u32_of(search.max_results),
    }
}

fn browser_view(settings: &windagent_setting_api::HostSettings) -> v4::BrowserSetting {
    let browser =
        settings
            .browser
            .clone()
            .unwrap_or_else(|| windagent_desktop_api::BrowserSettings {
                enabled: true,
                driver_decision: None,
                max_steps: windagent_types::SafeU64::new(30),
            });
    v4::BrowserSetting {
        enabled: browser.enabled,
        driver_decision: browser.driver_decision.as_ref().map(decision_v4),
        max_steps: u32_of(browser.max_steps),
    }
}

fn sandbox_view(settings: &windagent_setting_api::HostSettings) -> v4::SandboxSetting {
    let sandbox = settings
        .sandbox
        .clone()
        .unwrap_or(windagent_policy_api::SandboxSettings {
            mode: windagent_policy_api::SandboxMode::Restricted,
        });
    v4::SandboxSetting {
        mode: sandbox_mode_v4(sandbox.mode),
    }
}

fn budget_view(settings: &windagent_setting_api::HostSettings) -> v4::BudgetSetting {
    v4::BudgetSetting {
        items: settings
            .budgets
            .iter()
            .map(|budget| v4::Budget {
                budget_id: BudgetId::from(budget.id.clone()),
                scope: budget_scope_v4(budget.scope),
                provider_id: budget
                    .provider_id
                    .as_ref()
                    .map(|id| ProviderId::from(id.as_str())),
                scope_id: budget.scope_id.clone(),
                period: budget_period_v4(budget.period),
                limit_usd: budget.limit_usd.clone(),
            })
            .collect(),
    }
}

fn routing_view(settings: &windagent_setting_api::HostSettings) -> v4::RoutingSetting {
    let routing =
        settings
            .routing
            .clone()
            .unwrap_or_else(|| windagent_gateway_api::RoutingSettings {
                free_first: true,
                fallback_chain: Vec::new(),
                breaker: windagent_gateway_api::BreakerSettings {
                    failures: windagent_types::SafeU64::new(5),
                    window_s: windagent_types::SafeU64::new(60),
                    cooldown_s: windagent_types::SafeU64::new(60),
                },
                policy: None,
            });
    v4::RoutingSetting {
        free_first: routing.free_first,
        fallback_chain: routing.fallback_chain.iter().map(model_v4).collect(),
        breaker: v4::BreakerSetting {
            failures: u32_of(routing.breaker.failures),
            window_ms: ms(routing.breaker.window_s),
            cooldown_ms: ms(routing.breaker.cooldown_s),
        },
        policy: routing.policy.as_ref().map(policy_view),
    }
}

fn policy_view(policy: &windagent_gateway_api::GatewayPolicySettings) -> v4::GatewayPolicySetting {
    v4::GatewayPolicySetting {
        auth_quarantine_cooldown_ms: policy.auth_quarantine_cooldown_s.map(ms),
        quota_quarantine_cooldown_ms: policy.quota_quarantine_cooldown_s.map(ms),
        max_derived_candidates: policy.max_derived_candidates.map(u32_of),
        all_blocked_wait_ms: policy.all_blocked_wait_ms.map(convert::num),
        adaptive_pacing: policy.adaptive_pacing,
        pacing_interval_ms: policy.pacing_interval_ms.map(convert::num),
        max_inflight_per_provider: policy.max_inflight_per_provider.map(u32_of),
        quality_guard: policy.quality_guard,
    }
}

fn git_ai_view(settings: &windagent_setting_api::HostSettings) -> v4::GitAiSetting {
    let git_ai = settings.effective_git_ai_settings();
    v4::GitAiSetting {
        enabled: git_ai.enabled,
        model_ref: git_ai.model_ref.as_ref().map(model_v4),
        commit_message_template: git_ai.commit_message_template,
        pull_request_template: git_ai.pull_request_template,
    }
}

fn memory_view(settings: &windagent_setting_api::HostSettings) -> v4::MemorySetting {
    let memory = settings.memory.clone().unwrap_or_default();
    v4::MemorySetting {
        enabled: memory.enabled,
        model_ref: memory.model.as_ref().map(model_v4),
        fallback_model_ref: memory.fallback_model.as_ref().map(model_v4),
        idle_after_ms: ms(memory.idle_after_s),
        upkeep: v4::MemoryUpkeepSetting {
            enabled: memory.upkeep.enabled,
            schedule: memory.upkeep.schedule,
            timezone: memory.upkeep.timezone,
            model_ref: memory.upkeep.model.as_ref().map(model_v4),
            only_when_changed: memory.upkeep.only_when_changed,
            max_loss_percent: u32_of(memory.upkeep.max_loss_percent),
        },
    }
}

fn lsp_view(settings: &windagent_setting_api::HostSettings) -> v4::LspSetting {
    let lsp = settings.lsp.clone().unwrap_or_default();
    v4::LspSetting {
        enabled: lsp.enabled,
        attach_diagnostics: lsp.attach_diagnostics,
        idle_stop_ms: ms(lsp.idle_stop_s),
        max_servers: u32_of(lsp.max_servers),
        installed: lsp
            .installed
            .into_iter()
            .map(|entry| LspInstalled {
                language: lsp_language_v4(entry.language),
                path: entry.path,
                version: entry.version,
                artifacts: entry.artifacts.into_iter().map(artifact_view).collect(),
            })
            .collect(),
    }
}

fn artifact_view(artifact: windagent_code_api::LspArtifact) -> LspArtifact {
    LspArtifact {
        name: artifact.name,
        version: artifact.version,
        sha256: artifact.sha256,
    }
}

fn checkpoint_view(settings: &windagent_setting_api::HostSettings) -> v4::CheckpointSetting {
    let checkpoint = settings.checkpoints.clone().unwrap_or_default();
    v4::CheckpointSetting {
        enabled: checkpoint.enabled,
        keep_turns: u32_of(checkpoint.keep_turns),
        keep_rescues: u32_of(checkpoint.keep_rescues),
        max_untracked_bytes: convert::num(checkpoint.max_untracked_bytes),
    }
}

fn code_graph_view(settings: &windagent_setting_api::HostSettings) -> v4::CodeGraphSetting {
    let code_graph = settings.code_graph.clone().unwrap_or_default();
    v4::CodeGraphSetting {
        agent_tool: code_graph.agent_tool,
    }
}

fn context_view(settings: &windagent_setting_api::HostSettings) -> v4::ContextSetting {
    let context = settings.context.clone().unwrap_or_default();
    v4::ContextSetting {
        profile: context_profile_v4(context.profile),
        prepare: context.prepare.map(convert::num),
        compact: context.compact.map(convert::num),
        hard: context.hard.map(convert::num),
        keep_recent_results: context.keep_recent_results.map(u32_of),
        mask_tranche_bytes: context.mask_tranche_bytes.map(convert::num),
        repo_map_tokens: context.repo_map_tokens.map(u32_of),
        tail_verbatim_tokens: context.tail_verbatim_tokens.map(u32_of),
        system_budget_bytes: context.system_budget_bytes.map(convert::num),
    }
}

fn background_view(settings: &windagent_setting_api::HostSettings) -> v4::BackgroundSetting {
    let background = settings.background.clone().unwrap_or_default();
    v4::BackgroundSetting {
        enabled: background.enabled,
        max_parallel_runs: u32_of(background.max_parallel_runs),
        per_run_max_turns: u32_of(background.per_run_max_turns),
        per_run_max_tokens: convert::num(background.per_run_max_tokens),
        per_run_timeout_ms: ms(background.per_run_timeout_secs),
    }
}

fn voice_view(settings: &windagent_setting_api::HostSettings) -> v4::VoiceSetting {
    let voice = settings.voice.clone().unwrap_or_default();
    v4::VoiceSetting {
        voice: voice.voice,
        read_aloud: voice.read_aloud,
    }
}

fn orchestration_view(settings: &windagent_setting_api::HostSettings) -> v4::OrchestrationSetting {
    let orchestration = settings.orchestration.clone().unwrap_or_default();
    v4::OrchestrationSetting {
        enabled: orchestration.enabled,
        circuit_breaker_failures: orchestration.circuit_breaker_failures,
        max_depth: orchestration.max_depth,
        max_parallel_workers: u32_of(orchestration.max_parallel_workers),
        min_free_disk_gb: u32_of(orchestration.min_free_disk_gb),
        coordinator_can_approve: orchestration.coordinator_can_approve,
        worker_desktop: orchestration.worker_desktop,
        external_workers_enabled: orchestration.external_workers_enabled,
    }
}

fn trigger_view(settings: &windagent_setting_api::HostSettings) -> v4::TriggerSetting {
    let trigger = settings.effective_trigger_settings();
    v4::TriggerSetting {
        enabled: trigger.enabled,
        webhook_bind: trigger.webhook_bind,
        webhook_port: u32_of(trigger.webhook_port),
        webhook_rate_limit_per_min: u32_of(trigger.webhook_rate_limit_per_min),
        default_poll_interval_secs: u32_of(trigger.default_poll_interval_secs),
    }
}

fn insight_view(settings: &windagent_setting_api::HostSettings) -> v4::InsightSetting {
    let insight = settings.effective_look_around();
    v4::InsightSetting {
        enabled: insight.enabled,
        schedule: insight.schedule,
        timezone: insight.timezone,
        model_ref: insight.model.as_ref().map(model_v4),
        workspace_id: insight.workspace_id.map(|id| id.0.into()),
        max_items: u32_of(insight.max_items),
    }
}

fn vm_view(settings: &windagent_setting_api::HostSettings) -> VmSettings {
    let vm = settings
        .vm
        .clone()
        .unwrap_or_else(|| windagent_vm_api::VmSettings {
            processors: windagent_types::SafeU64::new(2),
            ram_mib: windagent_types::SafeU64::new(4096),
            ram_max_mib: None,
            scratch_gib: windagent_types::SafeU64::new(8),
            root_workload: true,
            network: windagent_vm_api::VmNetworkPreset::Default,
            work_quota_mib: None,
            data_root: None,
            runtime_root: None,
            scratch_template: None,
            gui: false,
        });
    VmSettings {
        processors: u32_of(vm.processors),
        ram_mib: convert::num(vm.ram_mib),
        ram_max_mib: vm.ram_max_mib.map(convert::num),
        scratch_gib: u32_of(vm.scratch_gib),
        root_workload: vm.root_workload,
        network: network_v4(vm.network),
        work_quota_mib: vm.work_quota_mib.map(convert::num),
        data_root: vm.data_root,
        runtime_root: vm.runtime_root,
        scratch_template: vm.scratch_template,
        gui: vm.gui,
    }
}

fn shared_vm_view(settings: &windagent_setting_api::HostSettings) -> v4::SharedVmSetting {
    let agent_vm = settings.agent_vm.clone().unwrap_or_default();
    v4::SharedVmSetting {
        processors: u32_of(agent_vm.processors),
        memory_mib: convert::num(agent_vm.memory_mib),
        disk_gib: u32_of(agent_vm.disk_gib),
        vm_name: agent_vm.vm_name,
        shared_sessions: agent_vm.shared_sessions,
        autoscale_cpu: agent_vm.autoscale_cpu,
        autoscale_memory: agent_vm.autoscale_memory,
        max_vcpu: agent_vm.max_vcpu.map(u32_of),
        max_memory_mib: agent_vm.max_memory_mib.map(convert::num),
    }
}

fn acp_agent_view(agent: &windagent_extension_api::AcpAgentConfig) -> v4::AcpAgentConfig {
    v4::AcpAgentConfig {
        name: agent.name.clone(),
        command: agent.command.clone(),
        args: agent.args.clone(),
        id: agent.id.clone(),
        env: agent
            .env
            .iter()
            .map(|var| v4::AcpEnvVar {
                name: var.name.clone(),
                value: var.value.clone(),
                credential: var.credential.clone(),
            })
            .collect(),
        install_method: agent.install_method.map(acp_install_v4),
        source: acp_source_v4(agent.source),
        resolved_command: agent.resolved_command.clone(),
        declaration_pin: agent
            .declaration_pin
            .as_ref()
            .map(|pin| v4::AcpDeclarationPin {
                resolved_command: pin.resolved_command.clone(),
                args: pin.args.clone(),
                package_version: pin.package_version.clone(),
                hash: pin.hash.clone(),
            }),
    }
}
