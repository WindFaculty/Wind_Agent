//! Rules for settings before they are saved, gathered from the modules that
//! use them.

use std::collections::HashSet;
use std::net::IpAddr;

use windagent_setting_api::HostSettings;

use crate::base::settings::scoped_budget_without_scope_id;

/// Upper bound for `settings.max_steps`.
pub const MAX_STEPS_LIMIT: u64 = 10_000;

/// Upper bound for `settings.command_timeout_s`.
pub const COMMAND_TIMEOUT_LIMIT_S: u64 = 1800;

/// Upper bound for `settings.ui_layout` (64 KiB).
pub const UI_LAYOUT_LIMIT_BYTES: usize = 64 * 1024;

const AUTO_MODEL_DEADLINE_MS_RANGE: std::ops::RangeInclusive<u64> = 50..=5000;

const BROWSER_MAX_STEPS_RANGE: std::ops::RangeInclusive<u64> = 1..=200;

/// Validates the configured webhook bind address: only `127.0.0.1` or `::1`.
pub(crate) fn parse_webhook_bind(bind: &str) -> Result<IpAddr, String> {
    let ip: IpAddr = bind
        .trim()
        .parse()
        .map_err(|_| "webhook_bind phải là IP loopback 127.0.0.1 hoặc ::1".to_string())?;
    if !windagent_net::is_loopback_address(ip) {
        return Err("webhook_bind chỉ được là 127.0.0.1 hoặc ::1".to_string());
    }
    Ok(ip)
}

pub fn validate_settings(settings: &HostSettings) -> Result<(), String> {
    if let Some(judge) = &settings.safety_judge {
        if !judge
            .block_threshold
            .parse::<f64>()
            .is_ok_and(|p| (0.0..=1.0).contains(&p))
        {
            return Err("Ngưỡng chặn phải nằm trong khoảng từ 0 đến 1.".into());
        }
        if judge.enabled && (judge.model.trim().is_empty() || judge.deadline_ms.get() == 0) {
            return Err("Cần tên model và thời hạn phán xét lớn hơn 0 ms.".into());
        }
    }
    if !(1..=MAX_STEPS_LIMIT).contains(&settings.max_steps.get()) {
        return Err(format!("max_steps phải từ 1 đến {MAX_STEPS_LIMIT}"));
    }
    if !(1..=COMMAND_TIMEOUT_LIMIT_S).contains(&settings.command_timeout_s.get()) {
        return Err(format!(
            "command_timeout_s phải từ 1 đến {COMMAND_TIMEOUT_LIMIT_S}"
        ));
    }
    for agent in &settings.external_agents {
        if agent.agent.trim().is_empty() {
            return Err("external_agents.agent không được rỗng".to_string());
        }
    }
    let mut names = HashSet::new();
    let mut ids = HashSet::new();
    for agent in &settings.acp_agents {
        if agent.name.trim().is_empty() || agent.command.trim().is_empty() {
            return Err("ACP agent cần name và command".to_string());
        }
        if !names.insert(agent.name.trim()) {
            return Err(format!("ACP agent trùng tên: {}", agent.name));
        }
        if let Some(id) = agent.id.as_deref().map(str::trim) {
            if id.is_empty() {
                return Err("ACP agent id không được rỗng".to_string());
            }
            if !ids.insert(id) {
                return Err(format!("ACP agent trùng id: {id}"));
            }
        }
        for var in &agent.env {
            if var.name.trim().is_empty() {
                return Err(format!("ACP agent '{}' có biến env rỗng", agent.name));
            }
            // SEC-G5-106: exactly one of plain value / credential reference;
            // secret-shaped names may only use the credential form.
            match (&var.value, &var.credential) {
                (Some(_), None) => {
                    if windagent_agent::exec::is_scrubbed_variable(std::ffi::OsStr::new(
                        var.name.trim(),
                    )) {
                        return Err(format!(
                            "ACP agent '{}' biến env '{}' có tên dạng bí mật: chỉ được dùng credential",
                            agent.name, var.name
                        ));
                    }
                }
                (None, Some(target)) => {
                    windagent_extension::mcp::naming::validate_credential_target(target)?;
                }
                _ => {
                    return Err(format!(
                        "ACP agent '{}' biến env '{}' cần đúng một giá trị value hoặc credential",
                        agent.name, var.name
                    ));
                }
            }
        }
    }
    if settings
        .ui_layout
        .as_ref()
        .is_some_and(|layout| layout.len() > UI_LAYOUT_LIMIT_BYTES)
    {
        return Err(format!("ui_layout vượt quá {UI_LAYOUT_LIMIT_BYTES} byte"));
    }
    if let Some(orchestration) = &settings.orchestration {
        let triggers = &orchestration.triggers;
        parse_webhook_bind(&triggers.webhook_bind)?;
        if triggers.webhook_port.get() > 65535 {
            return Err("webhook_port phải từ 0 đến 65535".to_string());
        }
        if !(1..=600).contains(&triggers.webhook_rate_limit_per_min.get()) {
            return Err("webhook_rate_limit_per_min phải từ 1 đến 600".to_string());
        }
        if !(1..=3600).contains(&triggers.default_poll_interval_secs.get()) {
            return Err("default_poll_interval_secs phải từ 1 đến 3600".to_string());
        }
    }
    if let Some(git_ai) = &settings.git_ai {
        const GIT_AI_TEMPLATE_LIMIT_BYTES: usize = 16 * 1024;
        if git_ai.commit_message_template.len() > GIT_AI_TEMPLATE_LIMIT_BYTES
            || git_ai.pull_request_template.len() > GIT_AI_TEMPLATE_LIMIT_BYTES
        {
            return Err(format!(
                "git_ai template vượt quá {GIT_AI_TEMPLATE_LIMIT_BYTES} byte"
            ));
        }
    }
    for budget in &settings.budgets {
        if budget.id.trim().is_empty() {
            return Err("budget.id không được rỗng".to_string());
        }
        if scoped_budget_without_scope_id(budget) {
            return Err(format!(
                "budget {} thiếu scope_id cho phạm vi {:?}",
                budget.id, budget.scope
            ));
        }
        if !non_negative_decimal(&budget.limit_usd) {
            return Err(format!("budget {} limit_usd không hợp lệ", budget.id));
        }
    }
    if let Some(auto_model) = &settings.auto_model
        && !(AUTO_MODEL_DEADLINE_MS_RANGE).contains(&auto_model.deadline_ms.get())
    {
        return Err("auto_model.deadline_ms phải từ 50 đến 5000".to_string());
    }
    if let Some(browser) = &settings.browser
        && !(BROWSER_MAX_STEPS_RANGE).contains(&browser.max_steps.get())
    {
        return Err("browser.max_steps phải từ 1 đến 200".to_string());
    }
    if let Some(web_search) = &settings.web_search
        && !(1..=20).contains(&web_search.max_results.get())
    {
        return Err("web_search.max_results phải từ 1 đến 20".to_string());
    }
    if let Some(mcp_servers) = &settings.mcp_servers {
        let mut ids = HashSet::new();
        for server in mcp_servers {
            let valid_id = windagent_extension::mcp::naming::validate_server_id(&server.id)?;
            if !ids.insert(valid_id) {
                return Err(format!("MCP server trùng id: {}", server.id));
            }
            match &server.transport {
                windagent_extension_api::McpTransport::Stdio { command, env, .. } => {
                    if command.trim().is_empty() {
                        return Err(format!("MCP server '{}' thiếu command", server.id));
                    }
                    for var in env {
                        if var.name.trim().is_empty() {
                            return Err(format!("MCP server '{}' có biến env rỗng", server.id));
                        }
                        windagent_extension::mcp::naming::validate_credential_target(
                            &var.credential,
                        )?;
                    }
                }
                windagent_extension_api::McpTransport::Http { url, headers } => {
                    windagent_extension::mcp::net::validate_mcp_url_syntax(url)?;
                    for header in headers {
                        if header.name.trim().is_empty() {
                            return Err(format!("MCP server '{}' có tên header rỗng", server.id));
                        }
                        windagent_extension::mcp::naming::validate_credential_target(
                            &header.credential,
                        )?;
                    }
                }
            }
        }
    }
    if let Some(memory) = &settings.memory {
        if memory.idle_after_s.get() > 86_400 {
            return Err("memory.idle_after_s phải từ 0 đến 86400".to_string());
        }
        crate::cron::validate_schedule(
            &memory.upkeep.schedule,
            memory.upkeep.timezone.as_deref(),
            "memory.upkeep",
        )?;
        if !(1..=50).contains(&memory.upkeep.max_loss_percent.get()) {
            return Err("memory.upkeep.max_loss_percent phải từ 1 đến 50".to_string());
        }
    }
    if let Some(look_around) = &settings.look_around {
        crate::cron::validate_schedule(
            &look_around.schedule,
            look_around.timezone.as_deref(),
            "look_around",
        )?;
        if !(1..=20).contains(&look_around.max_items.get()) {
            return Err("look_around.max_items phải từ 1 đến 20".to_string());
        }
    }
    if let Some(background) = &settings.background {
        // DES-G5-316: the parallel cap is 1..=6 and every per-run ceiling
        // must be positive.
        if !(1..=6).contains(&background.max_parallel_runs.get()) {
            return Err("background.max_parallel_runs phải từ 1 đến 6".to_string());
        }
        if background.per_run_max_turns.get() == 0 {
            return Err("background.per_run_max_turns phải dương".to_string());
        }
        if background.per_run_max_tokens.get() == 0 {
            return Err("background.per_run_max_tokens phải dương".to_string());
        }
        if background.per_run_timeout_secs.get() == 0 {
            return Err("background.per_run_timeout_secs phải dương".to_string());
        }
    }
    if let Some(orchestration) = &settings.orchestration {
        if !(1..=6).contains(&orchestration.max_parallel_workers.get()) {
            return Err("orchestration.max_parallel_workers phải từ 1 đến 6".to_string());
        }
        if orchestration.min_free_disk_gb.get() > 1_000_000 {
            return Err("orchestration.min_free_disk_gb phải từ 0 đến 1000000".to_string());
        }
    }
    if let Some(voice) = &settings.voice
        && voice.voice.trim().is_empty()
    {
        return Err("voice.voice không được để trống".to_string());
    }
    if let Some(agent_vm) = &settings.agent_vm {
        let processors = u32::try_from(agent_vm.processors.get())
            .map_err(|_| "agent_vm.processors quá lớn".to_string())?;
        windagent_vm::AgentVmSpec {
            processors,
            memory_mib: agent_vm.memory_mib.get(),
            disk_gib: agent_vm.disk_gib.get(),
        }
        .validate()
        .map_err(|error| format!("agent_vm không hợp lệ: {error}"))?;
    }
    Ok(())
}

/// Plain decimal USD amount; negative and non-numeric values are rejected.
fn non_negative_decimal(value: &str) -> bool {
    let trimmed = value.trim();
    !trimmed.is_empty()
        && trimmed
            .parse::<f64>()
            .is_ok_and(|amount| amount.is_finite() && amount >= 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::settings::default_settings;
    use windagent_desktop_api::BrowserSettings;
    use windagent_gateway_api::{AutoModelSettings, Budget, BudgetPeriod, BudgetScope, ModelTiers};
    use windagent_types::SafeU64;

    #[test]
    fn settings_validation_accepts_defaults_and_rejects_out_of_range() {
        let defaults = default_settings();
        assert!(validate_settings(&defaults).is_ok());
        let mut too_many_steps = defaults.clone();
        too_many_steps.max_steps = SafeU64::new(0);
        assert!(validate_settings(&too_many_steps).is_err());
        let mut long_timeout = defaults;
        long_timeout.command_timeout_s = SafeU64::new(1801);
        assert!(validate_settings(&long_timeout).is_err());
    }

    #[test]
    fn settings_validation_covers_the_m2_fields() {
        let mut settings = default_settings();
        settings.ui_layout = Some("x".repeat(UI_LAYOUT_LIMIT_BYTES + 1));
        assert!(validate_settings(&settings).is_err());
        settings.ui_layout = Some("x".repeat(UI_LAYOUT_LIMIT_BYTES));
        assert!(validate_settings(&settings).is_ok());

        settings.budgets = vec![Budget {
            id: "daily".to_string(),
            scope: BudgetScope::Total,
            provider_id: None,
            scope_id: None,
            period: BudgetPeriod::Day,
            limit_usd: "-0.01".to_string(),
        }];
        assert!(validate_settings(&settings).is_err());
        settings.budgets[0].limit_usd = "0".to_string();
        assert!(validate_settings(&settings).is_ok());
        settings.budgets[0].limit_usd = "not money".to_string();
        assert!(validate_settings(&settings).is_err());
        settings.budgets.clear();

        settings.auto_model = Some(AutoModelSettings {
            classifier: None,
            deadline_ms: SafeU64::new(49),
            tiers: ModelTiers {
                light: Vec::new(),
                standard: Vec::new(),
                strong: Vec::new(),
            },
        });
        assert!(validate_settings(&settings).is_err());
        settings
            .auto_model
            .as_mut()
            .expect("auto model")
            .deadline_ms = SafeU64::new(50);
        assert!(validate_settings(&settings).is_ok());

        settings.browser = Some(BrowserSettings {
            enabled: true,
            driver_decision: None,
            max_steps: SafeU64::new(201),
        });
        assert!(validate_settings(&settings).is_err());
        settings.browser.as_mut().expect("browser").max_steps = SafeU64::new(200);
        assert!(validate_settings(&settings).is_ok());

        settings.web_search = Some(windagent_gateway_api::WebSearchSettings {
            backends: vec![
                windagent_gateway_api::SearchBackend::GeminiGrounding,
                windagent_gateway_api::SearchBackend::Exa,
            ],
            max_results: SafeU64::new(21),
        });
        assert!(validate_settings(&settings).is_err());
        settings
            .web_search
            .as_mut()
            .expect("web_search")
            .max_results = SafeU64::new(8);
        assert!(validate_settings(&settings).is_ok());
    }

    #[test]
    fn settings_validation_rejects_scoped_budgets_without_scope_id() {
        let mut settings = default_settings();
        for scope in [
            BudgetScope::Department,
            BudgetScope::Project,
            BudgetScope::Employee,
            BudgetScope::Task,
        ] {
            settings.budgets = vec![Budget {
                id: "scoped".to_string(),
                scope,
                provider_id: None,
                scope_id: None,
                period: BudgetPeriod::Day,
                limit_usd: "5".to_string(),
            }];
            let error = validate_settings(&settings).expect_err("missing scope_id must reject");
            assert!(error.contains("scope_id"), "{scope:?}: {error}");
            settings.budgets[0].scope_id = Some("  ".to_string());
            assert!(validate_settings(&settings).is_err(), "{scope:?}");
            settings.budgets[0].scope_id = Some("eng".to_string());
            assert!(validate_settings(&settings).is_ok(), "{scope:?}");
        }
    }

    #[test]
    fn settings_validation_covers_the_m3b_background_fields() {
        use windagent_setting_api::{BackgroundSettings, TraySettings};

        let mut settings = default_settings();
        // Absent sections mean the DES-G5-316 defaults and are valid.
        assert!(settings.background.is_none());
        assert!(settings.tray.is_none());
        settings.background = Some(BackgroundSettings::default());
        settings.tray = Some(TraySettings::default());
        assert!(validate_settings(&settings).is_ok());

        let set_background = |settings: &mut HostSettings, f: &dyn Fn(&mut BackgroundSettings)| {
            f(settings.background.as_mut().expect("background"));
        };
        set_background(&mut settings, &|bg| {
            bg.max_parallel_runs = SafeU64::new(0);
        });
        assert!(validate_settings(&settings).is_err());
        set_background(&mut settings, &|bg| {
            bg.max_parallel_runs = SafeU64::new(7);
        });
        assert!(validate_settings(&settings).is_err());
        set_background(&mut settings, &|bg| {
            bg.max_parallel_runs = SafeU64::new(6);
        });
        assert!(validate_settings(&settings).is_ok());

        set_background(&mut settings, &|bg| {
            bg.per_run_max_turns = SafeU64::new(0);
        });
        assert!(validate_settings(&settings).is_err());
        set_background(&mut settings, &|bg| {
            bg.per_run_max_turns = SafeU64::new(60);
            bg.per_run_max_tokens = SafeU64::new(0);
        });
        assert!(validate_settings(&settings).is_err());
        set_background(&mut settings, &|bg| {
            bg.per_run_max_tokens = SafeU64::new(2_000_000);
            bg.per_run_timeout_secs = SafeU64::new(0);
        });
        assert!(validate_settings(&settings).is_err());
        set_background(&mut settings, &|bg| {
            bg.per_run_timeout_secs = SafeU64::new(1800);
        });
        assert!(validate_settings(&settings).is_ok());
    }

    #[test]
    fn settings_validation_covers_orchestration_parallel_and_disk_fields() {
        use windagent_setting_api::OrchestrationSettings;

        let mut settings = default_settings();
        settings.orchestration = Some(OrchestrationSettings::default());
        assert!(validate_settings(&settings).is_ok());
        settings
            .orchestration
            .as_mut()
            .unwrap()
            .max_parallel_workers = SafeU64::new(0);
        assert!(validate_settings(&settings).is_err());
        settings
            .orchestration
            .as_mut()
            .unwrap()
            .max_parallel_workers = SafeU64::new(7);
        assert!(validate_settings(&settings).is_err());
        settings
            .orchestration
            .as_mut()
            .unwrap()
            .max_parallel_workers = SafeU64::new(6);
        assert!(validate_settings(&settings).is_ok());
        // 0 disables the disk check; values above the cap are rejected.
        settings.orchestration.as_mut().unwrap().min_free_disk_gb = SafeU64::new(0);
        assert!(validate_settings(&settings).is_ok());
        settings.orchestration.as_mut().unwrap().min_free_disk_gb = SafeU64::new(1_000_000);
        assert!(validate_settings(&settings).is_ok());
        settings.orchestration.as_mut().unwrap().min_free_disk_gb = SafeU64::new(1_000_001);
        assert!(validate_settings(&settings).is_err());
    }

    #[test]
    fn webhook_bind_accepts_only_loopback_literals() {
        assert!(parse_webhook_bind("127.0.0.1").is_ok());
        assert!(parse_webhook_bind("::1").is_ok());
        for bad in ["0.0.0.0", "::", "192.168.1.5", "8.8.8.8", "localhost", ""] {
            assert!(parse_webhook_bind(bad).is_err(), "{bad}");
        }
    }
}
