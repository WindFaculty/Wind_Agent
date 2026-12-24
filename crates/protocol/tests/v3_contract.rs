//! TC-M1-020 · protocol v3 fixtures must pass the generated schema and serde.

use std::fs;

use jsonschema::Validator;
use serde_json::{Value, json};
use windagent_protocol::v3::*;

const SCHEMA: &str = include_str!("../schema/protocol.v3.schema.json");

#[derive(Debug, Clone, Copy)]
enum FixtureKind {
    InitializeParams,
    InitializeResult,
    SessionPromptParams,
    SessionLoadParams,
    ChangesetGetResult,
    SettingsUpdateParams,
    SessionUpdateNotification,
    WorkspaceUpdateNotification,
    HostUpdateNotification,
    RpcError,
}

impl FixtureKind {
    fn from_file_name(name: &str) -> Self {
        if name.starts_with("initialize.params.") {
            Self::InitializeParams
        } else if name.starts_with("initialize.result.") {
            Self::InitializeResult
        } else if name.starts_with("session.prompt.") {
            Self::SessionPromptParams
        } else if name.starts_with("session.load.") {
            Self::SessionLoadParams
        } else if name.starts_with("changeset.get.") {
            Self::ChangesetGetResult
        } else if name.starts_with("settings.update.") {
            Self::SettingsUpdateParams
        } else if name.starts_with("session.update.") {
            Self::SessionUpdateNotification
        } else if name.starts_with("workspace.update.") {
            Self::WorkspaceUpdateNotification
        } else if name.starts_with("host.update.") {
            Self::HostUpdateNotification
        } else if name.starts_with("error.") {
            Self::RpcError
        } else {
            panic!("unknown fixture kind: {name}")
        }
    }

    fn definition(self) -> &'static str {
        match self {
            Self::InitializeParams => "InitializeParams",
            Self::InitializeResult => "InitializeResult",
            Self::SessionPromptParams => "SessionPromptParams",
            Self::SessionLoadParams => "SessionLoadParams",
            Self::ChangesetGetResult => "ChangesetGetResult",
            Self::SettingsUpdateParams => "SettingsUpdateParams",
            Self::SessionUpdateNotification => "SessionUpdateNotification",
            Self::WorkspaceUpdateNotification => "WorkspaceUpdateNotification",
            Self::HostUpdateNotification => "HostUpdateNotification",
            Self::RpcError => "RpcError",
        }
    }

    fn deserializes(self, value: Value) -> Result<(), serde_json::Error> {
        match self {
            Self::InitializeParams => serde_json::from_value::<InitializeParams>(value).map(drop),
            Self::InitializeResult => serde_json::from_value::<InitializeResult>(value).map(drop),
            Self::SessionPromptParams => {
                serde_json::from_value::<SessionPromptParams>(value).map(drop)
            }
            Self::SessionLoadParams => serde_json::from_value::<SessionLoadParams>(value).map(drop),
            Self::ChangesetGetResult => {
                serde_json::from_value::<ChangesetGetResult>(value).map(drop)
            }
            Self::SettingsUpdateParams => {
                serde_json::from_value::<SettingsUpdateParams>(value).map(drop)
            }
            Self::SessionUpdateNotification => {
                serde_json::from_value::<SessionUpdateNotification>(value).map(drop)
            }
            Self::WorkspaceUpdateNotification => {
                serde_json::from_value::<WorkspaceUpdateNotification>(value).map(drop)
            }
            Self::HostUpdateNotification => {
                serde_json::from_value::<HostUpdateNotification>(value).map(drop)
            }
            Self::RpcError => serde_json::from_value::<RpcError>(value).map(drop),
        }
    }
}

fn validator(definition: &str) -> Validator {
    let mut schema: Value = serde_json::from_str(SCHEMA).expect("generated schema is JSON");
    schema
        .as_object_mut()
        .expect("schema root is an object")
        .insert(
            "$ref".to_string(),
            Value::String(format!("#/$defs/{definition}")),
        );
    jsonschema::validator_for(&schema).expect("generated schema compiles")
}

fn fixtures(directory: &str) -> Vec<(String, Value)> {
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(directory);
    let mut paths: Vec<_> = fs::read_dir(&directory)
        .unwrap_or_else(|error| panic!("read {}: {error}", directory.display()))
        .map(|entry| entry.expect("readable directory entry").path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .collect();
    paths.sort();

    paths
        .into_iter()
        .map(|path| {
            let name = path
                .file_name()
                .expect("fixture has a file name")
                .to_string_lossy()
                .into_owned();
            let raw = fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
            let value = serde_json::from_str(&raw)
                .unwrap_or_else(|error| panic!("parse {}: {error}", path.display()));
            (name, value)
        })
        .collect()
}

#[test]
fn good_fixtures_validate_against_schema_and_deserialize() {
    let good = fixtures("tests/fixtures/v3/good");
    assert_eq!(good.len(), 40, "expected 40 good fixtures");

    let mut session_updates = 0;
    for (name, value) in good {
        let kind = FixtureKind::from_file_name(&name);
        let validator = validator(kind.definition());
        let errors: Vec<String> = validator
            .iter_errors(&value)
            .map(|error| error.to_string())
            .collect();
        assert!(errors.is_empty(), "{name} should be valid, got {errors:?}");
        kind.deserializes(value.clone())
            .unwrap_or_else(|error| panic!("{name} should deserialize, got {error}"));
        if name.starts_with("session.update.") {
            session_updates += 1;
        }
    }
    assert_eq!(session_updates, 31, "one fixture per SessionUpdate variant");
}

#[test]
fn bad_fixtures_are_rejected_by_schema_and_serde() {
    let bad = fixtures("tests/fixtures/v3/bad");
    assert_eq!(bad.len(), 5, "expected 5 bad fixtures");

    for (name, value) in bad {
        let kind = FixtureKind::from_file_name(&name);
        let validator = validator(kind.definition());
        assert!(
            !validator.is_valid(&value),
            "{name} should be rejected by the schema"
        );
        assert!(
            kind.deserializes(value).is_err(),
            "{name} should be rejected by serde"
        );
    }
}

#[test]
fn every_session_update_variant_round_trips_through_serde() {
    let mut variants = std::collections::HashSet::new();

    for (name, value) in fixtures("tests/fixtures/v3/good") {
        if !name.starts_with("session.update.") {
            continue;
        }
        let notification: SessionUpdateNotification = serde_json::from_value(value)
            .unwrap_or_else(|error| panic!("{name} should deserialize, got {error}"));
        let encoded = serde_json::to_value(&notification).expect("notification serializes");
        let decoded: SessionUpdateNotification =
            serde_json::from_value(encoded.clone()).expect("round-trip input deserializes");
        assert_eq!(decoded, notification, "{name} should round-trip");
        variants.insert(std::mem::discriminant(&notification.update));
    }

    assert_eq!(variants.len(), 31);
}

#[test]
fn schema_metadata_and_safe_integer_limit_are_present() {
    let schema: Value = serde_json::from_str(SCHEMA).expect("generated schema is JSON");
    assert_eq!(
        schema["$schema"],
        "https://json-schema.org/draft/2020-12/schema"
    );
    assert_eq!(schema["x-protocol-version"], 3);
    assert_eq!(
        schema["$defs"]["SafeU64"]["maximum"],
        json!(9_007_199_254_740_991u64)
    );
    for definition in [
        "InitializeParams",
        "InitializeResult",
        "SessionUpdateNotification",
        "WorkspaceUpdateNotification",
        "HostUpdateNotification",
        "ErrorCode",
        "RpcError",
    ] {
        assert!(
            schema["$defs"][definition].is_object(),
            "missing definition {definition}"
        );
    }
}

fn round_trip<T>(value: &T)
where
    T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
{
    let encoded = serde_json::to_value(value).expect("serializes");
    let decoded: T = serde_json::from_value(encoded).expect("round-trip deserializes");
    assert_eq!(&decoded, value);
}

fn model(provider: &str, model: &str) -> ModelRef {
    ModelRef {
        provider_id: ProviderId::from(provider),
        model_id: ModelId::from(model),
    }
}

#[test]
fn m2_protocol_types_round_trip_through_serde() {
    round_trip(&ProvidersTestParams {
        provider_id: ProviderId::from("nvidia"),
    });
    round_trip(&ProvidersTestResult {
        ok: false,
        codex_limits: vec![],
        latency_ms: Some(SafeU64::new(42)),
        error_code: Some("not_implemented".to_string()),
    });
    round_trip(&OllamaStatusResult {
        running: true,
        version: Some("0.6.0".to_string()),
        gpu: Some(GpuInfo {
            name: "RTX 4060".to_string(),
            vram_total_mib: SafeU64::new(8_192),
            vram_used_mib: SafeU64::new(4_096),
        }),
        loaded: vec![OllamaLoaded {
            model: "qwen3:4b".to_string(),
            size_vram_mib: SafeU64::new(3_200),
            until_ms: Some(SafeU64::new(1_700_000_000_000)),
        }],
    });
    round_trip(&OllamaPullParams {
        model: "qwen3:4b".to_string(),
    });
    round_trip(&OllamaPullResult {});
    round_trip(&HostUpdateNotification {
        seq: SafeU64::new(7),
        update: HostUpdate::OllamaPull {
            model: "qwen3:4b".to_string(),
            completed: SafeU64::new(512),
            total: SafeU64::new(1024),
            status: "pulling digest".to_string(),
        },
    });

    round_trip(&ModelCatalogEntry {
        provider_id: ProviderId::from("ollama"),
        model_id: ModelId::from("qwen3:4b"),
        display_name: "Qwen3 4B".to_string(),
        protocol: Protocol::Ollama,
        context_window: Some(SafeU64::new(32_768)),
        max_output_tokens: None,
        supports_tools: true,
        supports_reasoning: false,
        has_key: true,
        free: true,
        local: true,
        price: Some(ModelPrice {
            input_usd_per_mtok: "0.10".to_string(),
            output_usd_per_mtok: "0.40".to_string(),
        }),
        health: Some(ModelHealth {
            state: HealthState::Degraded,
            retry_at_ms: Some(SafeU64::new(1_700_000_000_000)),
        }),
        vram_mib: Some(SafeU64::new(3_200)),
        rate_limit: Some(ModelRateLimit {
            rpm_used: SafeU64::new(2),
            rpm_limit: Some(SafeU64::new(15)),
            tpm_used: SafeU64::new(4_200),
            tpm_limit: Some(SafeU64::new(250_000)),
            rpd_used: SafeU64::new(10),
            rpd_limit: Some(SafeU64::new(500)),
            tpd_used: SafeU64::new(18_000),
            tpd_limit: None,
            rpd_reset_at_ms: Some(SafeU64::new(1_700_050_000_000)),
            cooldown_until_ms: None,
            daily_exhausted: false,
            tier: Some("Free Tier".to_string()),
            source: Some(RateLimitSource::Api),
            last_quota_id: Some("GenerateRequestsPerMinutePerProjectPerModel-FreeTier".to_string()),
        }),
    });

    round_trip(&BudgetsStatusResult {
        budgets: vec![BudgetStatus {
            id: "daily".to_string(),
            scope: BudgetScope::Total,
            provider_id: None,
            scope_id: None,
            period: BudgetPeriod::Day,
            limit_usd: "5".to_string(),
            spent_usd: "0".to_string(),
            reserved_usd: "0".to_string(),
            state: BudgetState::Warn,
        }],
    });

    round_trip(&BrowserStatusResult {
        installed: true,
        edge_path: Some("C:/Edge/msedge.exe".to_string()),
        profile_exists: true,
        running: true,
        runs: vec![BrowserRunInfo {
            run_id: "run-1".to_string(),
            session_id: SessionId::from("ses-1"),
            url: Some("https://example.com".to_string()),
            state: BrowserRunState::WaitingOwner,
        }],
    });
    round_trip(&BrowserOpenProfileResult {});
    round_trip(&BrowserRunParams {
        run_id: "run-1".to_string(),
    });
    round_trip(&BrowserRunResult {});
    round_trip(&BrowserUpdate {
        session_id: SessionId::from("ses-1"),
        run_id: "run-1".to_string(),
        url: "https://example.com".to_string(),
        title: Some("Example".to_string()),
        frame: Some(ContentRef::from("blob-1")),
        state: BrowserRunState::Running,
    });

    round_trip(&UsageGroup {
        key: "nvidia".to_string(),
        input_tokens: SafeU64::new(1),
        output_tokens: SafeU64::new(2),
        reasoning_tokens: SafeU64::new(3),
        cache_tokens: SafeU64::new(4),
        calls: SafeU64::new(5),
        cost_usd: Some("0.01".to_string()),
    });

    round_trip(&ExternalAgentSetting {
        agent: "codex".to_string(),
        enabled: true,
        model: Some(model("openrouter", "flint")),
    });
}

#[test]
fn m2_session_updates_round_trip_through_serde() {
    round_trip(&SessionUpdateNotification {
        session_id: SessionId::from("ses-1"),
        seq: SafeU64::new(1),
        update: SessionUpdate::RoutingDecided {
            turn_id: TurnId::from("turn-1"),
            chosen: model("openrouter", "flint"),
            cause: RoutingCause::Auto,
            tier: Some(ModelTier::Standard),
            task_type: Some("code_edit".to_string()),
            source: RoutingSource::DecisionModel,
            classifier: Some(model("ollama", "qwen3:4b")),
            confidence: Some("0.82".to_string()),
            latency_ms: SafeU64::new(120),
            note: Some("ngân sách còn dư".to_string()),
        },
    });
    round_trip(&SessionUpdateNotification {
        session_id: SessionId::from("ses-1"),
        seq: SafeU64::new(2),
        update: SessionUpdate::BrowserStep {
            tool_call_id: ToolCallId::from("tc-1"),
            run_id: "run-1".to_string(),
            step: SafeU64::new(3),
            action: "click".to_string(),
            target: Some("#submit".to_string()),
            url: "https://example.com".to_string(),
            ok: true,
            note: None,
        },
    });
}

#[test]
fn m1_host_settings_load_with_defaults_for_new_fields() {
    let m1 = json!({
        "default_model": { "provider_id": "nvidia", "model_id": "minimax" },
        "summary_model": { "provider_id": "openai", "model_id": "gpt-5.2" },
        "max_steps": 200,
        "command_timeout_s": 120,
        "external_agents": [{ "agent": "codex", "enabled": true }],
        "acp_agents": [{ "name": "local", "command": "acp", "args": ["--stdio"] }]
    });
    let settings: HostSettings = serde_json::from_value(m1.clone()).expect("M1 settings load");
    assert!(settings.budgets.is_empty());
    assert!(settings.routing.is_none());
    assert!(settings.auto_model.is_none());
    assert!(settings.web_search.is_none());
    assert!(settings.browser.is_none());
    assert!(settings.sandbox.is_none());
    assert!(settings.ui_layout.is_none());
    assert!(settings.skills.is_none());
    assert!(settings.mcp_servers.is_none());
    assert!(settings.hooks.is_none());
    assert!(settings.memory.is_none());
    assert!(settings.lsp.is_none());
    assert!(settings.checkpoints.is_none());
    assert!(settings.external_agents[0].model.is_none());
    // Optional new fields stay off the wire when unset.
    let encoded = serde_json::to_value(&settings).expect("serializes");
    for key in [
        "routing",
        "auto_model",
        "web_search",
        "browser",
        "sandbox",
        "ui_layout",
        "skills",
        "mcp_servers",
        "hooks",
        "memory",
        "lsp",
        "checkpoints",
    ] {
        assert!(encoded.get(key).is_none(), "{key} should be omitted");
    }
}

#[test]
fn m2_host_settings_round_trip_all_new_fields() {
    let settings = HostSettings {
        default_execution: None,
        host_permission_mode: None,
        safety_judge: None,
        disabled_models: vec![model("openrouter", "disabled")],
        disabled_providers: Vec::new(),
        enabled_paid_models: vec![model("openrouter", "paid")],
        default_model: Some(ModelRef::auto()),
        summary_model: None,
        max_steps: SafeU64::new(200),
        command_timeout_s: SafeU64::new(120),
        deny_path_globs: Vec::new(),
        deny_command_prefixes: Vec::new(),
        worktree_check_command: None,
        external_agents: Vec::new(),
        acp_agents: Vec::new(),
        budgets: vec![Budget {
            id: "monthly".to_string(),
            scope: BudgetScope::Provider,
            provider_id: Some(ProviderId::from("openrouter")),
            scope_id: None,
            period: BudgetPeriod::Month,
            limit_usd: "20.50".to_string(),
        }],
        rate_limits: vec![ModelRateLimitConfig {
            provider_id: ProviderId::from("gemini"),
            model_id: ModelId::from("gemini-2.5-flash"),
            rpm: Some(SafeU64::new(15)),
            tpm: Some(SafeU64::new(250_000)),
            rpd: Some(SafeU64::new(500)),
            tpd: None,
        }],
        routing: Some(RoutingSettings {
            free_first: true,
            fallback_chain: vec![model("openrouter", "flint")],
            breaker: BreakerSettings {
                failures: SafeU64::new(5),
                window_s: SafeU64::new(60),
                cooldown_s: SafeU64::new(60),
            },
            policy: None,
        }),
        auto_model: Some(AutoModelSettings {
            classifier: Some(DecisionBackendRef {
                backend: DecisionBackend::Ollama,
                model: "qwen3:4b".to_string(),
            }),
            deadline_ms: SafeU64::new(1_500),
            tiers: ModelTiers {
                light: vec![model("ollama", "qwen3:4b")],
                standard: vec![model("openrouter", "flint")],
                strong: vec![model("openai", "gpt-5.2")],
            },
        }),
        web_search: Some(WebSearchSettings {
            backends: vec![SearchBackend::GeminiGrounding, SearchBackend::Exa],
            max_results: SafeU64::new(5),
        }),
        browser: Some(BrowserSettings {
            enabled: true,
            driver_decision: Some(DecisionBackendRef {
                backend: DecisionBackend::Gemini,
                model: "gemini-2.5-flash".to_string(),
            }),
            max_steps: SafeU64::new(40),
        }),
        sandbox: Some(SandboxSettings {
            mode: SandboxMode::JobOnly,
        }),
        vm: Some(windagent_protocol::v3::VmSettings::default()),
        agent_vm: Some(AgentVmSettings {
            processors: SafeU64::new(2),
            memory_mib: SafeU64::new(4096),
            disk_gib: SafeU64::new(32),
            vm_name: None,
            shared_sessions: true,
            autoscale_cpu: true,
            autoscale_memory: true,
            max_vcpu: None,
            max_memory_mib: None,
        }),
        ui_layout: Some("{\"panels\":[1,2]}".to_string()),
        skills: None,
        mcp_servers: None,
        hooks: None,
        memory: None,
        lsp: None,
        checkpoints: None,
        background: None,
        tray: None,
        context: None,
        company: None,
        orchestration: None,
        git_ai: None,
        look_around: None,
        code_graph: None,
        voice: None,
    };
    round_trip(&settings);
}

#[test]
fn auto_model_ref_is_a_fixed_sentinel() {
    let auto = ModelRef::auto();
    assert!(auto.is_auto());
    assert_eq!(auto.provider_id.as_str(), AUTO_PROVIDER_ID);
    assert_eq!(auto.model_id.as_str(), AUTO_MODEL_ID);
    assert_eq!(auto.provider_id.as_str(), "auto");
    assert_eq!(auto.model_id.as_str(), "auto");
    assert!(!model("openrouter", "auto").is_auto());
    assert!(!model("auto", "flint").is_auto());
}

#[test]
fn tool_call_update_citations_round_trip() {
    round_trip(&SessionUpdate::ToolCallUpdate {
        tool_call_id: ToolCallId::from("call-1"),
        status: ToolStatus::Completed,
        output_preview: Some("ok".to_string()),
        content_ref: None,
        citations: Some(vec![SearchCitation {
            n: SafeU64::new(1),
            title: "Rust Docs".to_string(),
            url: "https://doc.rust-lang.org/".to_string(),
            date: Some("2026-12-01".to_string()),
            backend: SearchBackend::Exa,
        }]),
    });
}

fn round_trip_strict<T>(value: &T)
where
    T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
{
    let encoded = serde_json::to_value(value).expect("serializes");
    let decoded: T = serde_json::from_value(encoded.clone()).expect("round-trip deserializes");
    assert_eq!(&decoded, value);

    let mut with_extra = encoded;
    with_extra
        .as_object_mut()
        .expect("strict DTO serializes as a JSON object")
        .insert("__unexpected_m3a_field".to_string(), json!(true));
    assert!(
        serde_json::from_value::<T>(with_extra).is_err(),
        "{} must reject unknown fields",
        std::any::type_name::<T>()
    );
}

#[test]
fn m3a_protocol_types_round_trip_and_reject_unknown_fields() {
    use std::collections::BTreeMap;

    // Session / plan / spec
    round_trip_strict(&SessionNewParams {
        workspace_id: WorkspaceId::from("ws-1"),
        model_ref: model("openrouter", "flint"),
        title: Some("Plan".to_string()),
        mode: Some(SessionMode::Plan),
        execution: Some(windagent_protocol::v3::SessionExecution::Vm),
        host_permission_mode: Some(HostPermissionMode::Auto),
        vm: None,
    });
    round_trip_strict(&SessionNewResult {
        session_id: SessionId::from("ses-1"),
        execution: Some(windagent_protocol::v3::SessionExecution::Host),
        fallback_reason: Some("Không có WHP, đã chuyển về host auto.".to_string()),
    });
    round_trip_strict(&SessionSetModeParams {
        session_id: SessionId::from("ses-1"),
        mode: SessionMode::Spec,
    });
    round_trip_strict(&SessionSetModeResult {
        mode: SessionMode::Spec,
    });
    round_trip_strict(&PlanExecuteParams {
        session_id: SessionId::from("ses-1"),
        target: PlanTarget {
            kind: PlanTargetKind::Spec,
            id: "spec-1".to_string(),
        },
        task_id: Some("T1".to_string()),
        place: PlanExecutePlace::NewSession,
    });
    round_trip_strict(&PlanExecuteResult {
        session_id: SessionId::from("ses-2"),
        turn_id: TurnId::from("turn-1"),
        mode: SessionMode::Normal,
    });
    let task = SpecTask {
        id: "T1".to_string(),
        title: "Wire protocol".to_string(),
        status: SpecTaskStatus::Pending,
        blocked: false,
        depends_on: vec!["T0".to_string()],
        parent_id: Some("P1".to_string()),
    };
    round_trip_strict(&task);
    round_trip_strict(&SpecGetParams {
        workspace_id: WorkspaceId::from("ws-1"),
        spec_id: "spec-1".to_string(),
    });
    round_trip_strict(&SpecGetResult {
        spec_id: "spec-1".to_string(),
        requirements_path: ".windagent/specs/spec-1/requirements.md".to_string(),
        design_path: ".windagent/specs/spec-1/design.md".to_string(),
        tasks_path: ".windagent/specs/spec-1/tasks.md".to_string(),
        tasks: vec![task.clone()],
    });
    round_trip_strict(&SpecUpdateTaskParams {
        workspace_id: WorkspaceId::from("ws-1"),
        spec_id: "spec-1".to_string(),
        task_id: "T1".to_string(),
        status: SpecTaskStatus::Done,
    });
    round_trip_strict(&SpecUpdateTaskResult { tasks: vec![task] });

    // Skills
    round_trip_strict(&SkillsListParams {
        workspace_id: WorkspaceId::from("ws-1"),
    });
    round_trip_strict(&SkillsListResult {
        skills: vec![SkillSummary {
            name: "refactor".to_string(),
            description: "Refactor Rust safely".to_string(),
            source: SkillSource::WorkspaceAgents,
            path: ".agents/skills/refactor/SKILL.md".to_string(),
            enabled: true,
            shadowed: false,
        }],
    });
    round_trip_strict(&SkillsInstallParams {
        source_url: "https://example.com/skill.git".to_string(),
    });
    round_trip_strict(&SkillInstallPreview {
        staging_id: "stg-1".to_string(),
        name: "refactor".to_string(),
        description: "Refactor Rust safely".to_string(),
        existing: false,
        files: vec![SkillPreviewFile {
            path: "SKILL.md".to_string(),
            size: SafeU64::new(128),
            binary: false,
            script: false,
            content: Some("# Skill".to_string()),
        }],
    });
    round_trip_strict(&SkillsConfirmInstallParams {
        staging_id: "stg-1".to_string(),
        replace: true,
    });
    round_trip_strict(&SkillsConfirmInstallResult {});
    round_trip_strict(&SkillsUpsertParams {
        name: "my-skill".to_string(),
        description: "Author skill".to_string(),
        body: "# Body".to_string(),
    });
    round_trip_strict(&SkillsUpsertResult {});
    round_trip_strict(&SkillsRemoveParams {
        name: "my-skill".to_string(),
    });
    round_trip_strict(&SkillsRemoveResult {});
    round_trip_strict(&SkillsSetEnabledParams {
        name: "my-skill".to_string(),
        source: SkillSource::Profile,
        workspace_id: Some(WorkspaceId::from("ws-1")),
        enabled: false,
    });
    round_trip_strict(&SkillsSetEnabledResult {
        name: "my-skill".to_string(),
        enabled: false,
    });
    round_trip_strict(&SkillsChangedNotification {
        workspace_id: WorkspaceId::from("ws-1"),
    });

    // MCP
    let stdio_server = McpServerConfig {
        id: "fs".to_string(),
        transport: McpTransport::Stdio {
            command: "npx".to_string(),
            args: vec!["-y".to_string(), "server".to_string()],
            env: vec![McpVarRef {
                name: "API_TOKEN".to_string(),
                credential: "mcp/fs/api_token".to_string(),
            }],
        },
        enabled: true,
        timeouts: Some(McpTimeouts {
            start_ms: Some(SafeU64::new(30_000)),
            catalog_ms: Some(SafeU64::new(30_000)),
            tool_ms: Some(SafeU64::new(300_000)),
        }),
    };
    let http_server = McpServerConfig {
        id: "github".to_string(),
        transport: McpTransport::Http {
            url: "https://api.githubcopilot.com/mcp/".to_string(),
            headers: vec![McpVarRef {
                name: "Authorization".to_string(),
                credential: "mcp/github/pat".to_string(),
            }],
        },
        enabled: false,
        timeouts: None,
    };
    round_trip_strict(&stdio_server);
    round_trip_strict(&http_server);
    round_trip_strict(&McpListParams {});
    round_trip_strict(&McpListResult {
        servers: vec![McpServerView {
            id: stdio_server.id.clone(),
            transport: stdio_server.transport.clone(),
            enabled: stdio_server.enabled,
            timeouts: stdio_server.timeouts.clone(),
            state: McpServerState::Ready,
            protocol_version: Some("2026-07-28".to_string()),
            tool_count: 5,
            read_only_tools: 3,
            ask_tools: 2,
            error: None,
        }],
    });
    let mut secrets = BTreeMap::new();
    secrets.insert("API_TOKEN".to_string(), "tok".to_string());
    round_trip_strict(&McpUpsertParams {
        server: stdio_server,
        secrets: Some(secrets),
    });
    round_trip_strict(&McpUpsertResult {
        server_id: "fs".to_string(),
    });
    round_trip_strict(&McpRemoveParams {
        server_id: "fs".to_string(),
    });
    round_trip_strict(&McpRemoveResult {});
    round_trip_strict(&McpImportParams {
        config_json: r#"{"mcpServers":{}}"#.to_string(),
    });
    round_trip_strict(&McpImportResult {
        server_ids: vec!["fs".to_string()],
    });
    round_trip_strict(&McpLoginParams {
        server_id: "github".to_string(),
    });
    round_trip_strict(&McpLoginResult { started: true });
    round_trip_strict(&McpLogoutParams {
        server_id: "github".to_string(),
    });
    round_trip_strict(&McpLogoutResult {});
    round_trip_strict(&McpRestartParams {
        server_id: "fs".to_string(),
    });
    round_trip_strict(&McpRestartResult {
        server_id: "fs".to_string(),
        state: McpServerState::Starting,
    });
    round_trip_strict(&McpStatusNotification {
        server_id: "fs".to_string(),
        state: McpServerState::NeedsAuth,
        protocol_version: Some("2025-11-25".to_string()),
        tool_count: Some(4),
        read_only_tools: 2,
        ask_tools: 2,
        error: Some("login required".to_string()),
    });

    // Hooks
    round_trip_strict(&HookDecl {
        event: "PreToolUse".to_string(),
        matcher: Some("Edit|Write".to_string()),
        kind: HookKind::Command,
        command: "scripts/check.sh".to_string(),
        command_windows: Some("pwsh -File scripts/check.ps1".to_string()),
        timeout_secs: Some(SafeU64::new(60)),
        on_failure: Some(HookOnFailure::Block),
    });
    round_trip_strict(&HooksListParams {
        workspace_id: WorkspaceId::from("ws-1"),
    });
    round_trip_strict(&HooksListResult {
        hooks: vec![HookView {
            hook_id: "h-1".to_string(),
            event: "PreToolUse".to_string(),
            matcher: Some("Edit".to_string()),
            command: "pwsh -File scripts/check.ps1".to_string(),
            source: HookSource::Workspace,
            approved: false,
            approved_hash: None,
            hash: "0123456789abcdef".to_string(),
            enabled: true,
            on_failure_block: true,
            scripts: vec![HookScriptContent {
                path: "scripts/check.ps1".to_string(),
                sha256: "abcdef0123456789".to_string(),
                content: "Write-Output '{}'".to_string(),
            }],
            warnings: vec!["unresolved script: ../outside.ps1".to_string()],
        }],
        warnings: vec![],
    });
    round_trip_strict(&HooksApproveParams {
        workspace_id: Some(WorkspaceId::from("ws-1")),
        hook_id: "h-1".to_string(),
        approved_hash: "0123456789abcdef".to_string(),
    });
    round_trip_strict(&HooksApproveResult {
        hook_id: "h-1".to_string(),
        hash: "0123456789abcdef".to_string(),
    });
    round_trip_strict(&HooksSetEnabledParams {
        workspace_id: Some(WorkspaceId::from("ws-1")),
        hook_id: "h-1".to_string(),
        enabled: false,
    });
    round_trip_strict(&HooksSetEnabledResult {
        hook_id: "h-1".to_string(),
        enabled: false,
    });

    // Memory
    let entry = MemoryEntry {
        id: "mem-1".to_string(),
        scope: MemoryScope::Workspace,
        text: "Always run bun run check".to_string(),
        evidence: Some("user asked to run bun run check".to_string()),
        source: MemorySource::Extraction,
        is_new: true,
        created_ms: SafeU64::new(1_700_000_000_000),
        updated_ms: SafeU64::new(1_700_000_001_000),
    };
    round_trip_strict(&MemoryListParams {
        workspace_id: WorkspaceId::from("ws-1"),
        mark_seen: Some(true),
    });
    round_trip_strict(&MemoryListResult {
        entries: vec![entry.clone()],
    });
    round_trip_strict(&MemoryUpdateParams {
        scope: MemoryScope::Workspace,
        workspace_id: Some(WorkspaceId::from("ws-1")),
        memory_id: Some("mem-1".to_string()),
        text: "Updated".to_string(),
    });
    round_trip_strict(&MemoryUpdateResult { entry });
    round_trip_strict(&MemoryDeleteParams {
        scope: MemoryScope::User,
        workspace_id: None,
        memory_id: "mem-1".to_string(),
    });
    round_trip_strict(&MemoryDeleteResult {});
    round_trip_strict(&MemoryUndoParams {
        scope: MemoryScope::Workspace,
        workspace_id: Some(WorkspaceId::from("ws-1")),
        batch_id: "batch-1".to_string(),
    });
    round_trip_strict(&MemoryUndoResult {
        undone: true,
        conflicts: vec!["mem-2".to_string()],
    });

    // Checkpoint
    round_trip_strict(&CheckpointListParams {
        workspace_id: WorkspaceId::from("ws-1"),
        limit: Some(SafeU64::new(25)),
    });
    round_trip_strict(&CheckpointListResult {
        checkpoints: vec![CheckpointSummary {
            checkpoint_id: "cp-1".to_string(),
            session_id: SessionId::from("ses-1"),
            turn_id: TurnId::from("turn-1"),
            kind: CheckpointKind::TurnEnd,
            created_ms: SafeU64::new(1_700_000_000_000),
            files_changed: SafeU64::new(2),
            ignored_skipped: SafeU64::new(1),
        }],
    });
    round_trip_strict(&CheckpointDiffParams {
        workspace_id: WorkspaceId::from("ws-1"),
        checkpoint_id: "cp-1".to_string(),
        against: Some("working_tree".to_string()),
    });
    round_trip_strict(&CheckpointDiffResult {
        files: vec![CheckpointDiffFile {
            path: "src/lib.rs".to_string(),
            status: CheckpointFileStatus::Modified,
            added: SafeU64::new(10),
            removed: SafeU64::new(4),
        }],
    });
    round_trip_strict(&CheckpointRestoreParams {
        workspace_id: WorkspaceId::from("ws-1"),
        checkpoint_id: "cp-1".to_string(),
        scope: RewindScope::Both,
        session_id: Some(SessionId::from("ses-1")),
        files: Some(vec!["src/lib.rs".to_string()]),
    });
    round_trip_strict(&CheckpointRestoreResult {
        rescue_checkpoint_id: "cp-rescue-1".to_string(),
        cutoff_seq: Some(SafeU64::new(12)),
    });

    // LSP and Workspace write grant
    round_trip_strict(&LspInstallParams {
        language: LspLanguage::Typescript,
    });
    round_trip_strict(&LspInstallResult {
        language: LspLanguage::Typescript,
        path: "C:/profile/lsp/ts/1.0.0".to_string(),
        version: "1.0.0".to_string(),
        downloaded: true,
        artifacts: vec![LspArtifact {
            name: "typescript".to_string(),
            version: "5.8.0".to_string(),
            sha256: "deadbeef".to_string(),
        }],
    });
    round_trip_strict(&LspCatalogEntry {
        language: LspLanguage::Typescript,
        server_id: "typescript-language-server".to_string(),
        artifacts: vec![LspCatalogArtifact {
            name: "typescript".to_string(),
            version: "5.8.0".to_string(),
            url: "https://registry.npmjs.org/typescript/-/typescript-5.8.0.tgz".to_string(),
            sha256: "deadbeef".to_string(),
            kind: LspArtifactKind::NpmTarball,
        }],
        requires_node: true,
    });
    round_trip_strict(&LspStatusNotification {
        workspace_id: WorkspaceId::from("ws-1"),
        language: LspLanguage::Rust,
        state: LspServerState::Ready,
        server_path: Some("rust-analyzer".to_string()),
        version: Some("1.86.0".to_string()),
        error: None,
    });
    round_trip_strict(&WorkspaceRevokeWriteParams {
        workspace_id: WorkspaceId::from("ws-1"),
    });
    round_trip_strict(&WorkspaceRevokeWriteResult {
        workspace_id: WorkspaceId::from("ws-1"),
        active_runs: SafeU64::new(1),
    });
    round_trip_strict(&WorkspaceGrantWriteParams {
        workspace_id: WorkspaceId::from("ws-1"),
    });
    round_trip_strict(&WorkspaceGrantWriteResult {});
    round_trip_strict(&WorkspaceSummary {
        workspace_id: WorkspaceId::from("ws-1"),
        root: "D:/repo".to_string(),
        name: "repo".to_string(),
        storage_mode: StorageMode::AppData,
        is_open: true,
        write_grant: WriteGrant::Granted,
    });

    // M3a ErrorCode variants: struct variants reject unknown fields in serde
    // directly, while internally-tagged unit variants are enforced by the
    // generated JSON Schema (`additionalProperties: false`).
    let error_validator = validator("ErrorCode");
    for error in [ErrorCode::HashMismatch, ErrorCode::DownloadFailed] {
        round_trip(&error);
        let mut with_extra = serde_json::to_value(&error).expect("serializes");
        with_extra
            .as_object_mut()
            .expect("object")
            .insert("__unexpected_m3a_field".to_string(), json!(true));
        assert!(
            !error_validator.is_valid(&with_extra),
            "{error:?} must reject unknown fields in JSON Schema"
        );
        round_trip_strict(&RpcError::from_code(error));
    }
    for error in [
        ErrorCode::DependencyUnmet {
            task_ids: vec!["T1".to_string(), "T2".to_string()],
        },
        ErrorCode::PlanNotExecutable {
            reason: PlanNotExecutableReason::NotFound,
        },
        ErrorCode::PlanNotExecutable {
            reason: PlanNotExecutableReason::AlreadyExecuted,
        },
        ErrorCode::PlanNotExecutable {
            reason: PlanNotExecutableReason::Superseded,
        },
        ErrorCode::SkillExists {
            name: "demo".to_string(),
        },
        ErrorCode::HookChanged {
            hook_id: "h-1".to_string(),
            current_hash: "abcdef".to_string(),
        },
    ] {
        round_trip_strict(&error);
        round_trip_strict(&RpcError::from_code(error));
    }
}

#[test]
fn m3a_host_settings_defaults_round_trip_and_backward_compat() {
    // Documented defaults for partial inner objects.
    let skills: SkillsSettings = serde_json::from_value(json!({})).expect("default skills");
    assert_eq!(skills, SkillsSettings::default());
    assert!(skills.states.is_empty());

    let hooks: HooksSettings = serde_json::from_value(json!({})).expect("default hooks");
    assert_eq!(hooks, HooksSettings::default());
    assert!(hooks.profile_hooks.is_empty());
    assert!(hooks.approved.is_empty());
    assert!(hooks.disabled.is_empty());

    let memory: MemorySettings = serde_json::from_value(json!({})).expect("default memory");
    assert_eq!(memory, MemorySettings::default());
    assert!(memory.enabled);
    assert_eq!(memory.idle_after_s, SafeU64::new(60));

    let lsp: LspSettings = serde_json::from_value(json!({})).expect("default lsp");
    assert_eq!(lsp, LspSettings::default());
    assert!(lsp.enabled);
    assert!(lsp.attach_diagnostics);
    assert_eq!(lsp.idle_stop_s, SafeU64::new(300));
    assert_eq!(lsp.max_servers, SafeU64::new(2));
    assert!(lsp.installed.is_empty());

    let checkpoints: CheckpointSettings =
        serde_json::from_value(json!({})).expect("default checkpoints");
    assert_eq!(checkpoints, CheckpointSettings::default());
    assert!(checkpoints.enabled);
    assert_eq!(checkpoints.keep_turns, SafeU64::new(50));
    assert_eq!(checkpoints.keep_rescues, SafeU64::new(20));
    assert_eq!(
        checkpoints.max_untracked_bytes,
        SafeU64::new(2 * 1024 * 1024)
    );

    // Full M3a HostSettings round-trip and unknown-field rejection.
    let full = HostSettings {
        default_execution: Some(windagent_protocol::v3::SessionExecution::Vm),
        host_permission_mode: None,
        safety_judge: None,
        disabled_models: Vec::new(),
        disabled_providers: vec![ProviderId::from("openrouter")],
        enabled_paid_models: Vec::new(),
        default_model: Some(ModelRef::auto()),
        summary_model: None,
        max_steps: SafeU64::new(200),
        command_timeout_s: SafeU64::new(120),
        deny_path_globs: Vec::new(),
        deny_command_prefixes: Vec::new(),
        worktree_check_command: None,
        external_agents: Vec::new(),
        acp_agents: Vec::new(),
        budgets: Vec::new(),
        rate_limits: Vec::new(),
        routing: None,
        auto_model: None,
        web_search: None,
        browser: None,
        sandbox: Some(SandboxSettings {
            mode: SandboxMode::Restricted,
        }),
        vm: None,
        agent_vm: None,
        ui_layout: None,
        skills: Some(SkillsSettings {
            states: vec![SkillStateEntry {
                name: "rust-refactor".to_string(),
                source: SkillSource::WorkspaceAgents,
                workspace_id: Some(WorkspaceId::from("ws-1")),
                enabled: false,
            }],
        }),
        mcp_servers: Some(vec![McpServerConfig {
            id: "local".to_string(),
            transport: McpTransport::Stdio {
                command: "node".to_string(),
                args: vec!["server.js".to_string()],
                env: Vec::new(),
            },
            enabled: false,
            timeouts: None,
        }]),
        hooks: Some(HooksSettings {
            profile_hooks: vec![HookDecl {
                event: "PreToolUse".to_string(),
                matcher: Some("Edit".to_string()),
                kind: HookKind::Command,
                command: "echo ok".to_string(),
                command_windows: Some("pwsh -c echo ok".to_string()),
                timeout_secs: Some(SafeU64::new(30)),
                on_failure: Some(HookOnFailure::Ignore),
            }],
            approved: vec![ApprovedHook {
                hook_id: "h-1".to_string(),
                hash: "abc".to_string(),
            }],
            disabled: vec!["h-2".to_string()],
        }),
        memory: Some(MemorySettings {
            enabled: true,
            model: Some(model("openrouter", "flint")),
            fallback_model: Some(model("ollama", "qwen3:4b")),
            idle_after_s: SafeU64::new(90),
            upkeep: MemoryUpkeepSettings {
                enabled: true,
                schedule: "0 3 * * *".to_string(),
                timezone: Some("Asia/Ho_Chi_Minh".to_string()),
                model: Some(model("openrouter", "flint")),
                only_when_changed: true,
                max_loss_percent: SafeU64::new(25),
            },
        }),
        lsp: Some(LspSettings {
            enabled: true,
            attach_diagnostics: false,
            idle_stop_s: SafeU64::new(600),
            max_servers: SafeU64::new(3),
            installed: vec![LspInstalledEntry {
                language: LspLanguage::Python,
                path: "C:/profile/lsp/pyright/1.1.0".to_string(),
                version: "1.1.0".to_string(),
                artifacts: vec![LspArtifact {
                    name: "pyright".to_string(),
                    version: "1.1.0".to_string(),
                    sha256: "feedface".to_string(),
                }],
            }],
        }),
        code_graph: Some(windagent_protocol::v3::CodeGraphSettings { agent_tool: true }),
        checkpoints: Some(CheckpointSettings {
            enabled: true,
            keep_turns: SafeU64::new(40),
            keep_rescues: SafeU64::new(10),
            max_untracked_bytes: SafeU64::new(1_048_576),
        }),
        background: Some(BackgroundSettings {
            enabled: false,
            max_parallel_runs: SafeU64::new(2),
            per_run_max_turns: SafeU64::new(10),
            per_run_max_tokens: SafeU64::new(1000),
            per_run_timeout_secs: SafeU64::new(60),
        }),
        tray: Some(TraySettings {
            close_to_tray: false,
            autostart: true,
            notify_needs_approval: false,
            notify_failed: true,
            notify_done: false,
        }),
        context: Some(ContextSettings {
            profile: ContextProfile::Autonomous,
            prepare: Some(SafeU64::new(90_000)),
            compact: Some(SafeU64::new(130_000)),
            hard: Some(SafeU64::new(150_000)),
            keep_recent_results: Some(SafeU64::new(8)),
            mask_tranche_bytes: Some(SafeU64::new(65_536)),
            repo_map_tokens: Some(SafeU64::new(2_000)),
            tail_verbatim_tokens: Some(SafeU64::new(24_000)),
            system_budget_bytes: Some(SafeU64::new(65_536)),
        }),
        company: Some(windagent_protocol::v3::CompanySettings {
            enabled: true,
            max_parallel_department_runs: Some(SafeU64::new(4)),
            review_required: true,
            review_rounds_before_escalation: SafeU64::new(2),
            require_independent_reviewer: true,
            allow_same_model_review: false,
            require_background_budget: true,
            default_task_budget_usd: Some("10.00".to_string()),
        }),
        orchestration: Some(OrchestrationSettings {
            enabled: true,
            circuit_breaker_failures: 2,
            max_depth: 2,
            max_parallel_workers: SafeU64::new(6),
            min_free_disk_gb: SafeU64::new(40),
            coordinator_can_approve: true,
            triggers: TriggerSettings::default(),
            external_workers_enabled: true,
            worker_desktop: false,
        }),
        git_ai: Some(GitAiSettings {
            enabled: true,
            model_ref: None,
            commit_message_template: "{basePrompt}".to_string(),
            pull_request_template: "{branch} -> {baseBranch}".to_string(),
        }),
        look_around: Some(LookAroundSettings {
            enabled: true,
            schedule: "0 8-20/4 * * 1-5".to_string(),
            timezone: None,
            model: Some(model("ollama", "qwen3:4b")),
            workspace_id: Some(WorkspaceId::from("ws-1")),
            max_items: SafeU64::new(10),
        }),
        voice: Some(VoiceSettings {
            voice: "Kore".to_string(),
            read_aloud: true,
        }),
    };
    assert!(full.effective_orchestration_enabled());
    assert!(full.effective_look_around().enabled);
    assert_eq!(full.effective_look_around().max_items, SafeU64::new(10));
    assert!(full.effective_memory_upkeep().enabled);
    assert_eq!(
        full.effective_memory_upkeep().max_loss_percent,
        SafeU64::new(25)
    );
    assert_eq!(full.effective_circuit_breaker_failures(), 2);
    round_trip_strict(&full);
    // Verify HookDecl wire field name `commandWindows` is preserved.
    let encoded_hooks = serde_json::to_value(full.hooks.as_ref().unwrap()).expect("encode hooks");
    assert_eq!(
        encoded_hooks["profile_hooks"][0]["commandWindows"],
        "pwsh -c echo ok"
    );

    // Old WorkspaceSummary without `write_grant` deserializes to `not_applicable`.
    let old_ws: WorkspaceSummary = serde_json::from_value(json!({
        "workspace_id": "ws-old",
        "root": "D:/old",
        "name": "old",
        "storage_mode": "app_data",
        "is_open": false
    }))
    .expect("old WorkspaceSummary deserializes");
    assert_eq!(old_ws.write_grant, WriteGrant::NotApplicable);

    // Old SessionNewParams without `mode` deserializes with `mode: None`.
    let old_session: SessionNewParams = serde_json::from_value(json!({
        "workspace_id": "ws-old",
        "model_ref": { "provider_id": "openai", "model_id": "gpt-5.2" }
    }))
    .expect("old SessionNewParams deserializes");
    assert_eq!(old_session.mode, None);

    // Old settings.update.params fixture still deserializes cleanly.
    let old_fixture: SettingsUpdateParams =
        serde_json::from_str(include_str!("fixtures/v3/good/settings.update.params.json"))
            .expect("existing settings fixture still deserializes");
    assert!(old_fixture.settings.skills.is_none());
    assert!(old_fixture.settings.checkpoints.is_none());
}

fn sample_schedule() -> Schedule {
    Schedule {
        id: Some(ScheduleId::from("sched-1")),
        name: "Nightly fix".to_string(),
        enabled: true,
        paused: false,
        trigger: ScheduleTrigger::Cron {
            expr: "0 2 * * *".to_string(),
            timezone: Some("Asia/Ho_Chi_Minh".to_string()),
        },
        workspace_id: WorkspaceId::from("ws-1"),
        prompt: "Fix the failing tests".to_string(),
        model_ref: Some(model("ollama", "qwen3:4b")),
        mode: SessionMode::Normal,
        isolation: RunIsolation::Worktree,
        delegate_agents: vec!["opencode".to_string()],
        mcp_servers: vec!["local".to_string()],
        per_run_max_turns: Some(SafeU64::new(30)),
        per_run_max_tokens: None,
        per_run_timeout_secs: None,
        next_run_at_ms: Some(SafeU64::new(1_800_000_000_000)),
        last_run_at_ms: Some(SafeU64::new(1_700_000_000_000)),
        last_outcome: Some(RunState::Done),
        run_count: SafeU64::new(3),
        skipped_count: SafeU64::new(1),
        created_at_ms: SafeU64::new(1_600_000_000_000),
        updated_at_ms: SafeU64::new(1_700_000_000_000),
        warnings: vec!["prompt looks like it contains a secret".to_string()],
        employee_id: Some(EmployeeId::from("eng-1")),
        task_kinds: vec![TaskKind::Work, TaskKind::Review],
        policy: SchedulePolicy {
            max_runs_per_day: Some(SafeU64::new(3)),
            cooldown_secs: Some(SafeU64::new(120)),
            expires_at_ms: Some(SafeU64::new(1_900_000_000_000)),
        },
        session_reuse: SessionReuse::Pinned,
    }
}

fn sample_run_summary() -> RunSummary {
    RunSummary {
        id: RunId::from("run-1"),
        schedule_id: ScheduleId::from("sched-1"),
        workspace_id: WorkspaceId::from("ws-1"),
        state: RunState::NeedsApproval,
        due_at_ms: SafeU64::new(1_800_000_000_000),
        catch_up: true,
        session_id: Some(SessionId::from("ses-1")),
        attempt: SafeU64::new(2),
        turns_used: SafeU64::new(4),
        tokens_used: SafeU64::new(12_345),
        spent_usd: "0.01".to_string(),
        merge_state: MergeState::PendingReview,
        stop_reason: None,
        error: None,
        started_at_ms: Some(SafeU64::new(1_800_000_001_000)),
        finished_at_ms: None,
    }
}

#[test]
fn schedule_old_json_without_phase4_fields_loads_with_defaults() {
    // A pre-Phase-4 payload (no employee/task_kinds/policy/session_reuse)
    // still loads: employee unset, kinds default [Work], policy unbounded,
    // reuse Fresh.
    let mut value = serde_json::to_value(sample_schedule()).expect("serializes");
    let object = value.as_object_mut().expect("schedule object");
    for key in ["employee_id", "task_kinds", "policy", "session_reuse"] {
        object.remove(key);
    }
    let decoded: Schedule = serde_json::from_value(value).expect("old schedule loads");
    assert_eq!(decoded.employee_id, None);
    assert_eq!(decoded.task_kinds, vec![TaskKind::Work]);
    assert_eq!(decoded.policy, SchedulePolicy::default());
    assert_eq!(decoded.session_reuse, SessionReuse::Fresh);
}

#[test]
fn m3b_protocol_types_round_trip_and_reject_unknown_fields() {
    use std::collections::BTreeMap;

    round_trip_strict(&sample_schedule());
    round_trip_strict(&ScheduleTrigger::At {
        at_ms: SafeU64::new(1_800_000_000_000),
    });
    round_trip_strict(&ScheduleTrigger::Every {
        every_seconds: SafeU64::new(3600),
    });
    round_trip_strict(&PendingApproval {
        category: PermissionCategory::Delete,
        reason: "Xoá tệp ngoài workspace".to_string(),
        details: "src/old.rs".to_string(),
        action_key: "abc123".to_string(),
    });
    round_trip_strict(&sample_run_summary());
    round_trip_strict(&RunDetail {
        id: RunId::from("run-1"),
        schedule_id: ScheduleId::from("sched-1"),
        workspace_id: WorkspaceId::from("ws-1"),
        state: RunState::Running,
        due_at_ms: SafeU64::new(1_800_000_000_000),
        catch_up: false,
        session_id: Some(SessionId::from("ses-1")),
        attempt: SafeU64::new(1),
        turns_used: SafeU64::new(1),
        tokens_used: SafeU64::new(100),
        spent_usd: "0".to_string(),
        merge_state: MergeState::None,
        stop_reason: None,
        error: None,
        started_at_ms: Some(SafeU64::new(1_800_000_001_000)),
        finished_at_ms: None,
        prompt: "Fix the failing tests".to_string(),
        model_ref: None,
        mode: SessionMode::Normal,
        isolation: RunIsolation::Shared,
        delegate_agents: Vec::new(),
        mcp_servers: Vec::new(),
        pending_approval: None,
        checkpoint_id: Some("cp-1".to_string()),
        summary_item_id: Some(ItemId::from("item-1")),
        worktree_id: Some("wt-1".to_string()),
        changeset_id: Some(ChangeSetId::from("cs-1")),
        activity: Some(AcpActivity {
            phase: ActivityPhase::Tool,
            current_tool: Some("edit_file".to_string()),
            diff_by_path: vec![AcpDiffEntry {
                path: "src/main.rs".to_string(),
                added_lines: SafeU64::new(2),
                removed_lines: SafeU64::new(1),
            }],
            usage: Some(TokenUsage {
                input_tokens: SafeU64::new(10),
                output_tokens: SafeU64::new(5),
                reasoning_tokens: SafeU64::new(0),
                cache_tokens: SafeU64::new(0),
            }),
        }),
        leftover_worktrees: vec![WorktreeRegistryEntry {
            worktree_id: "wt-0".to_string(),
            run_id: Some(RunId::from("run-0")),
            workspace_id: Some(WorkspaceId::from("ws-1")),
            path: "C:/profile/worktrees/wt-0".to_string(),
            base_head_sha: "deadbeef".to_string(),
            state: WorktreeState::Leftover,
            changeset_id: None,
            created_at_ms: SafeU64::new(1),
            finished_at_ms: None,
        }],
    });
    round_trip_strict(&ApprovalEntry {
        run_id: RunId::from("run-1"),
        session_id: Some(SessionId::from("ses-1")),
        schedule_id: Some(ScheduleId::from("sched-1")),
        category: PermissionCategory::OutsideWorkspace,
        reason: "Ghi ngoài workspace".to_string(),
        details: "C:/elsewhere/x.txt".to_string(),
        action_key: "def456".to_string(),
        since_at_ms: SafeU64::new(1_800_000_002_000),
        dispatch_id: Some(OrchDispatchId::from("disp-1")),
        task_id: Some(CompanyTaskId::from("task-1")),
        review_of: Some(CompanyTaskId::from("task-0")),
        requested_by: Some(EmployeeId::from("reviewer")),
    });
    // Old payloads without the company review fields still load.
    let old_approval: ApprovalEntry = serde_json::from_value(json!({
        "run_id": "run-1",
        "category": "outside_workspace",
        "reason": "old",
        "details": "old",
        "action_key": "old",
        "since_at_ms": 1
    }))
    .expect("old ApprovalEntry payload loads");
    assert_eq!(old_approval.task_id, None);
    assert_eq!(old_approval.review_of, None);
    assert_eq!(old_approval.requested_by, None);
    assert_eq!(old_approval.dispatch_id, None);

    // Params/results for every M3b RPC.
    round_trip_strict(&ScheduleListParams {
        workspace_id: Some(WorkspaceId::from("ws-1")),
    });
    round_trip_strict(&ScheduleListResult {
        schedules: vec![sample_schedule()],
    });
    round_trip_strict(&ScheduleUpsertParams {
        schedule: sample_schedule(),
    });
    round_trip_strict(&ScheduleUpsertResult {
        schedule: sample_schedule(),
    });
    round_trip_strict(&ScheduleRemoveParams {
        schedule_id: ScheduleId::from("sched-1"),
    });
    round_trip_strict(&ScheduleRemoveResult {
        schedule_id: ScheduleId::from("sched-1"),
    });
    round_trip_strict(&ScheduleRunNowParams {
        schedule_id: ScheduleId::from("sched-1"),
    });
    round_trip_strict(&ScheduleRunNowResult {
        run_id: RunId::from("run-1"),
        state: RunState::Queued,
    });
    round_trip_strict(&SchedulePauseParams {
        schedule_id: ScheduleId::from("sched-1"),
        paused: true,
    });
    round_trip_strict(&SchedulePauseResult {
        schedule_id: ScheduleId::from("sched-1"),
        paused: true,
    });
    round_trip_strict(&RunListParams {
        schedule_id: Some(ScheduleId::from("sched-1")),
        workspace_id: None,
        state: Some(RunState::Failed),
        limit: Some(SafeU64::new(10)),
    });
    round_trip_strict(&RunListResult {
        runs: vec![sample_run_summary()],
    });
    round_trip_strict(&RunGetParams {
        run_id: RunId::from("run-1"),
    });
    round_trip_strict(&RunCancelParams {
        run_id: RunId::from("run-1"),
    });
    round_trip_strict(&RunCancelResult {
        run_id: RunId::from("run-1"),
        state: RunState::Cancelled,
    });
    round_trip_strict(&RunRetryParams {
        run_id: RunId::from("run-1"),
    });
    round_trip_strict(&RunRetryResult {
        run_id: RunId::from("run-1"),
        state: RunState::Queued,
    });
    round_trip_strict(&ApprovalsListParams { workspace_id: None });
    round_trip_strict(&ApprovalsListResult {
        approvals: Vec::new(),
    });
    round_trip_strict(&ApprovalsDecideParams {
        run_id: RunId::from("run-1"),
        action_key: "abc123".to_string(),
        decision: RunApprovalDecision::Allow,
        dispatch_id: None,
        comment: None,
    });
    round_trip_strict(&ApprovalsDecideParams {
        run_id: RunId::from("run_1"),
        action_key: "abc123".to_string(),
        decision: RunApprovalDecision::Deny,
        dispatch_id: Some(OrchDispatchId::from("disp-1")),
        comment: Some("ghi chú".to_string()),
    });
    round_trip_strict(&ApprovalsDecideResult {
        run_id: RunId::from("run-1"),
        state: RunState::Queued,
    });
    round_trip_strict(&BackgroundSetEnabledParams { enabled: false });
    round_trip_strict(&BackgroundSetEnabledResult { enabled: false });
    round_trip_strict(&ManagerSummaryParams {});
    round_trip_strict(&ManagerSummaryResult {
        counts_by_state: BTreeMap::from([
            (RunState::Queued, SafeU64::new(1)),
            (RunState::NeedsApproval, SafeU64::new(2)),
        ]),
        background_budget: Some(BudgetStatus {
            id: "bg".to_string(),
            scope: BudgetScope::Background,
            provider_id: None,
            scope_id: None,
            period: BudgetPeriod::Month,
            limit_usd: "10".to_string(),
            spent_usd: "1.5".to_string(),
            reserved_usd: "0".to_string(),
            state: BudgetState::Ok,
        }),
        next_due_at_ms: Some(SafeU64::new(1_800_000_000_000)),
    });
    round_trip_strict(&RegistryAgent {
        id: "opencode".to_string(),
        name: "OpenCode".to_string(),
        install_method: AcpInstallMethod::Binary,
        command: "opencode".to_string(),
        args: vec!["acp".to_string()],
        description: Some("OpenCode ACP agent".to_string()),
    });
    round_trip_strict(&AcpAgentInfo {
        id: "opencode".to_string(),
        name: "OpenCode".to_string(),
        source: AcpAgentSource::Preset,
        command: "opencode".to_string(),
        resolved_command: Some("C:/tools/opencode.exe".to_string()),
        enabled: true,
        probed: false,
    });
    round_trip_strict(&AcpRegistryParams {
        force_refresh: Some(true),
    });
    round_trip_strict(&AcpRegistryResult {
        agents: Vec::new(),
        fetched_at_ms: Some(SafeU64::new(1_800_000_000_000)),
        stale: true,
    });
    round_trip_strict(&AcpAgentsListParams {});
    round_trip_strict(&AcpAgentsListResult { agents: Vec::new() });
    round_trip_strict(&AcpAgentsProbeParams {
        agent_id: "agy".to_string(),
    });
    round_trip_strict(&AcpAgentsProbeResult {
        agent_id: "agy".to_string(),
        reachable: false,
        protocol_version: None,
        capabilities: Vec::new(),
        error: Some("connect failed".to_string()),
    });
    round_trip_strict(&SchedulesChangedNotification {
        schedule_id: ScheduleId::from("sched-1"),
    });
    round_trip_strict(&RunsChangedNotification {
        run_id: RunId::from("run-1"),
        schedule_id: ScheduleId::from("sched-1"),
        state: RunState::Running,
    });
    round_trip_strict(&ApprovalsChangedNotification {
        pending_count: SafeU64::new(3),
    });
    round_trip_strict(&AcpAgentConfig {
        name: "opencode".to_string(),
        command: "opencode".to_string(),
        args: vec!["acp".to_string()],
        id: Some("opencode".to_string()),
        env: vec![AcpEnvVar {
            name: "FOO".to_string(),
            value: Some("bar".to_string()),
            credential: None,
        }],
        install_method: Some(AcpInstallMethod::Binary),
        resolved_command: Some("C:/tools/opencode.exe".to_string()),
        source: AcpAgentSource::Preset,
        declaration_pin: Some(AcpDeclarationPin {
            resolved_command: "C:/tools/opencode.exe".to_string(),
            args: vec!["acp".to_string()],
            package_version: None,
            hash: "feedface".to_string(),
        }),
    });

    // Schedule trigger wire tags follow the house `type` discriminator.
    let at: ScheduleTrigger =
        serde_json::from_value(json!({ "type": "at", "at_ms": 5 })).expect("at trigger");
    assert_eq!(
        at,
        ScheduleTrigger::At {
            at_ms: SafeU64::new(5)
        }
    );
    let every: ScheduleTrigger =
        serde_json::from_value(json!({ "type": "every", "every_seconds": 60 }))
            .expect("every trigger");
    assert_eq!(
        every,
        ScheduleTrigger::Every {
            every_seconds: SafeU64::new(60)
        }
    );

    // An upsert payload for a new schedule omits host-derived fields.
    let draft: Schedule = serde_json::from_value(json!({
        "name": "Daily",
        "enabled": true,
        "paused": false,
        "trigger": { "type": "every", "every_seconds": 3600 },
        "workspace_id": "ws-1",
        "prompt": "Do the thing"
    }))
    .expect("composer schedule deserializes");
    assert!(draft.id.is_none());
    assert_eq!(draft.mode, SessionMode::Normal);
    assert_eq!(draft.isolation, RunIsolation::Worktree);
    assert_eq!(draft.run_count, SafeU64::new(0));
    assert!(draft.warnings.is_empty());
    assert!(draft.delegate_agents.is_empty());
}

#[test]
fn m3b_host_settings_defaults_and_backward_compat() {
    // DES-G5-316 defaults.
    let background: BackgroundSettings =
        serde_json::from_value(json!({})).expect("default background");
    assert_eq!(background, BackgroundSettings::default());
    assert!(background.enabled);
    assert_eq!(background.max_parallel_runs, SafeU64::new(6));
    assert_eq!(background.per_run_max_turns, SafeU64::new(60));
    assert_eq!(background.per_run_max_tokens, SafeU64::new(2_000_000));
    assert_eq!(background.per_run_timeout_secs, SafeU64::new(1800));

    let tray: TraySettings = serde_json::from_value(json!({})).expect("default tray");
    assert_eq!(tray, TraySettings::default());
    assert!(tray.close_to_tray);
    assert!(!tray.autostart);
    assert!(tray.notify_needs_approval);
    assert!(tray.notify_failed);
    assert!(tray.notify_done);

    // Partial sections fill the remaining defaults (DES-G5-316).
    let partial: BackgroundSettings =
        serde_json::from_value(json!({ "enabled": false })).expect("partial background");
    assert!(!partial.enabled);
    assert_eq!(partial.max_parallel_runs, SafeU64::new(6));
    assert_eq!(partial.per_run_max_tokens, SafeU64::new(2_000_000));

    // Lease parameters are code constants for H1 (DES-G5-316).
    assert_eq!(BACKGROUND_LEASE_SECONDS, SafeU64::new(90));
    assert_eq!(BACKGROUND_HEARTBEAT_SECONDS, SafeU64::new(30));
    assert!(
        BACKGROUND_HEARTBEAT_SECONDS.get() < BACKGROUND_LEASE_SECONDS.get(),
        "heartbeat must stay shorter than the lease"
    );

    // Pre-M3b settings file (no background/tray, legacy acp_agents row)
    // still loads; absent sections mean the documented defaults.
    let old: HostSettings = serde_json::from_value(json!({
        "max_steps": 120,
        "command_timeout_s": 90,
        "external_agents": [{ "agent": "codex", "enabled": true }],
        "acp_agents": [{ "name": "mine", "command": "mine-acp", "args": ["--stdio"] }]
    }))
    .expect("old settings deserialize");
    assert!(old.background.is_none());
    assert!(old.tray.is_none());
    assert_eq!(
        old.background.unwrap_or_default(),
        BackgroundSettings::default()
    );
    assert_eq!(old.tray.unwrap_or_default(), TraySettings::default());
    let legacy = &old.acp_agents[0];
    assert!(legacy.id.is_none());
    assert!(legacy.env.is_empty());
    assert!(legacy.install_method.is_none());
    assert!(legacy.resolved_command.is_none());
    assert_eq!(legacy.source, AcpAgentSource::User);
    assert!(legacy.declaration_pin.is_none());

    // BudgetScope::Background is an additive wire value.
    let scope: BudgetScope = serde_json::from_value(json!("background")).expect("background scope");
    assert_eq!(scope, BudgetScope::Background);
    // Phase 6 hierarchical scopes and scope_id are additive wire values.
    for (wire, scope) in [
        ("department", BudgetScope::Department),
        ("project", BudgetScope::Project),
        ("employee", BudgetScope::Employee),
        ("task", BudgetScope::Task),
    ] {
        let parsed: BudgetScope = serde_json::from_value(json!(wire)).expect("scoped budget");
        assert_eq!(parsed, scope);
    }
    let scoped: Budget = serde_json::from_value(json!({
        "id": "eng",
        "scope": "department",
        "scope_id": "eng",
        "period": "day",
        "limit_usd": "5"
    }))
    .expect("scoped budget with scope_id");
    assert_eq!(scoped.scope_id.as_deref(), Some("eng"));
    let no_scope: Budget = serde_json::from_value(json!({
        "id": "daily",
        "scope": "total",
        "period": "day",
        "limit_usd": "5"
    }))
    .expect("budget without scope_id");
    assert!(no_scope.scope_id.is_none());
}

#[test]
fn g6_d2_display_methods_and_types_round_trip() {
    for (method, name) in [
        (ClientMethod::VmDisplayOpen, "vm/display_open"),
        (ClientMethod::VmDisplayClose, "vm/display_close"),
        (ClientMethod::VmDisplayStatus, "vm/display_status"),
        (ClientMethod::VmDisplayTicket, "vm/display_ticket"),
        (ClientMethod::VmDisplayLease, "vm/display_lease"),
    ] {
        assert_eq!(method.as_str(), name);
        assert_eq!(method.capability(), "vm");
        assert_eq!(
            serde_json::to_value(method).expect("serialize"),
            json!(name)
        );
    }

    let minimal: VmDisplayOpenParams =
        serde_json::from_value(json!({ "session_id": "s1" })).expect("params tối thiểu");
    assert!(minimal.width.is_none());
    assert!(minimal.height.is_none());
    let sized: VmDisplayOpenParams =
        serde_json::from_value(json!({ "session_id": "s1", "width": 1024, "height": 768 }))
            .expect("params có kích thước");
    assert_eq!(sized.width, Some(SafeU64::new(1024)));
    assert_eq!(sized.height, Some(SafeU64::new(768)));
    assert!(
        serde_json::from_value::<VmDisplayOpenParams>(json!({ "session_id": "s1", "bogus": 1 }))
            .is_err()
    );

    let opened = VmDisplayOpenResult {
        session_id: SessionId::from("s1"),
        ws_url: "ws://127.0.0.1:1234/?token=ab".to_string(),
        state: VmDisplayState::Starting,
        holder: VmDisplayLeaseHolder::Agent,
    };
    let value = serde_json::to_value(&opened).expect("serialize open");
    assert_eq!(value["state"], "starting");
    assert_eq!(value["holder"], "agent");
    let back: VmDisplayOpenResult = serde_json::from_value(value).expect("deserialize open");
    assert_eq!(back, opened);
    let connected: VmDisplayState =
        serde_json::from_value(json!("connected")).expect("state connected");
    assert_eq!(connected, VmDisplayState::Connected);

    let status = VmDisplayStatusResult {
        session_id: SessionId::from("s1"),
        guest_connected: true,
        viewer_connected: false,
        holder: VmDisplayLeaseHolder::Human,
    };
    let back: VmDisplayStatusResult =
        serde_json::from_value(serde_json::to_value(&status).expect("serialize status"))
            .expect("deserialize status");
    assert_eq!(back, status);

    let ticket: VmDisplayTicketResult =
        serde_json::from_value(json!({ "ws_url": "ws://127.0.0.1:1234/?token=cd" }))
            .expect("ticket result");
    assert!(ticket.ws_url.contains("token=cd"));
    let lease_params: VmDisplayLeaseParams =
        serde_json::from_value(json!({ "session_id": "s1", "holder": "human" }))
            .expect("lease params");
    assert_eq!(lease_params.holder, VmDisplayLeaseHolder::Human);
    let lease: VmDisplayLeaseResult = serde_json::from_value(
        serde_json::to_value(VmDisplayLeaseResult {
            session_id: SessionId::from("s1"),
            holder: VmDisplayLeaseHolder::Human,
        })
        .expect("serialize lease"),
    )
    .expect("lease result");
    assert_eq!(lease.holder, VmDisplayLeaseHolder::Human);

    let closed: VmDisplayCloseResult =
        serde_json::from_value(json!({ "session_id": "s1" })).expect("close result");
    assert_eq!(closed.session_id, SessionId::from("s1"));
}

#[test]
fn session_mode_round_trips_autonomous() {
    let encoded = serde_json::to_value(SessionMode::Autonomous).expect("serialize mode");
    assert_eq!(encoded, json!("autonomous"));
    let decoded: SessionMode =
        serde_json::from_value(json!("autonomous")).expect("deserialize mode");
    assert_eq!(decoded, SessionMode::Autonomous);

    round_trip_strict(&SessionNewParams {
        workspace_id: WorkspaceId::from("ws-1"),
        model_ref: model("openrouter", "flint"),
        title: None,
        mode: Some(SessionMode::Autonomous),
        execution: None,
        host_permission_mode: None,
        vm: None,
    });
}

#[test]
fn context_settings_round_trip() {
    let settings = ContextSettings {
        profile: ContextProfile::Autonomous,
        prepare: Some(SafeU64::new(90_000)),
        compact: Some(SafeU64::new(130_000)),
        hard: Some(SafeU64::new(150_000)),
        keep_recent_results: Some(SafeU64::new(8)),
        mask_tranche_bytes: Some(SafeU64::new(65_536)),
        repo_map_tokens: Some(SafeU64::new(2_000)),
        tail_verbatim_tokens: Some(SafeU64::new(24_000)),
        system_budget_bytes: Some(SafeU64::new(65_536)),
    };
    round_trip_strict(&settings);

    // Vắng toàn bộ mục `context` (settings cũ) vẫn đọc được.
    let empty: ContextSettings = serde_json::from_value(json!({})).expect("empty context settings");
    assert_eq!(empty, ContextSettings::default());
    assert_eq!(empty.profile, ContextProfile::Auto);

    // `Auto` chỉ resolve thành Autonomous trong phiên Autonomous (CT-1).
    assert_eq!(
        ContextProfile::Auto.resolve(SessionMode::Autonomous),
        ContextProfile::Autonomous
    );
    assert_eq!(
        ContextProfile::Auto.resolve(SessionMode::Normal),
        ContextProfile::Interactive
    );
    assert_eq!(
        ContextProfile::Interactive.resolve(SessionMode::Autonomous),
        ContextProfile::Interactive
    );
}

#[test]
fn routing_settings_policy_is_optional_and_backwards_compatible() {
    let legacy = json!({
        "free_first": true,
        "fallback_chain": [],
        "breaker": { "failures": 5, "window_s": 60, "cooldown_s": 60 }
    });
    let validator = validator("RoutingSettings");
    assert!(
        validator.is_valid(&legacy),
        "RoutingSettings cũ không có policy phải hợp lệ với schema"
    );
    let parsed: RoutingSettings = serde_json::from_value(legacy).expect("settings cũ đọc được");
    assert_eq!(parsed.policy, None);
    let encoded = serde_json::to_value(&parsed).expect("serializes");
    assert!(encoded.get("policy").is_none(), "{encoded}");

    let partial = json!({
        "free_first": false,
        "fallback_chain": [{ "provider_id": "openrouter", "model_id": "flint" }],
        "breaker": { "failures": 5, "window_s": 60, "cooldown_s": 60 },
        "policy": {
            "auth_quarantine_cooldown_s": 120,
            "adaptive_pacing": false,
            "max_inflight_per_provider": 2
        }
    });
    assert!(validator.is_valid(&partial), "{partial}");
    let parsed: RoutingSettings = serde_json::from_value(partial).expect("policy một phần");
    assert_eq!(
        parsed.policy,
        Some(GatewayPolicySettings {
            auth_quarantine_cooldown_s: Some(SafeU64::new(120)),
            adaptive_pacing: Some(false),
            max_inflight_per_provider: Some(SafeU64::new(2)),
            ..GatewayPolicySettings::default()
        })
    );
    round_trip(&parsed);

    let unknown = json!({
        "free_first": true,
        "fallback_chain": [],
        "breaker": { "failures": 5, "window_s": 60, "cooldown_s": 60 },
        "policy": { "unknown_option": 1 }
    });
    assert!(
        !validator.is_valid(&unknown),
        "unknown field phải bị từ chối"
    );
    assert!(serde_json::from_value::<RoutingSettings>(unknown).is_err());
}

fn orch_run() -> OrchRun {
    OrchRun {
        id: OrchRunId::from("run_1"),
        objective: "Ship orchestration".to_string(),
        coordinator_session_id: SessionId::from("sess-coord"),
        created_ms: SafeU64::new(1_700_000_000_000),
        updated_ms: SafeU64::new(1_700_000_001_000),
    }
}

fn orch_worker() -> OrchWorker {
    OrchWorker {
        agent: "codex".to_string(),
        model_ref: Some(model("openrouter", "flint")),
        effort: Some("high".to_string()),
        kind: None,
        isolation: OrchIsolation::Worktree,
        worktree_id: Some("wt-1".to_string()),
        session_id: Some(SessionId::from("sess-worker")),
        state: OrchWorkerState::Ready,
        last_error: None,
    }
}

fn orch_task() -> OrchTask {
    OrchTask {
        id: OrchTaskId::from("task_1"),
        run_id: OrchRunId::from("run_1"),
        kind: Default::default(),
        parent_id: Some(OrchTaskId::from("task_0")),
        title: "Add protocol types".to_string(),
        spec: "Define the orch v3 surface".to_string(),
        deps: vec![OrchTaskId::from("task_0")],
        state: OrchTaskState::Ready,
        result: Some("done".to_string()),
        note: Some("working".to_string()),
        attempt: SafeU64::new(1),
        created_ms: SafeU64::new(1_700_000_000_000),
        updated_ms: SafeU64::new(1_700_000_001_000),
    }
}

fn orch_dispatch() -> OrchDispatch {
    OrchDispatch {
        id: OrchDispatchId::from("disp_1"),
        run_id: OrchRunId::from("run_1"),
        task_id: OrchTaskId::from("task_1"),
        retry_of: Some(OrchDispatchId::from("disp_0")),
        state: OrchDispatchState::Dispatched,
        worker: orch_worker(),
        depth: SafeU64::new(1),
        outcome: Some(OrchOutcome::Succeeded),
        summary: Some("all tests pass".to_string()),
        files_modified: vec!["crates/protocol/src/v3/orch.rs".to_string()],
        changeset_id: Some(ChangeSetId::from("cs-1")),
        created_ms: SafeU64::new(1_700_000_000_000),
        updated_ms: SafeU64::new(1_700_000_001_000),
    }
}

fn orch_message() -> OrchMessage {
    OrchMessage {
        id: OrchMessageId::from("msg_1"),
        run_id: OrchRunId::from("run_1"),
        dispatch_id: Some(OrchDispatchId::from("disp_1")),
        kind: OrchMessageKind::WorkerDone,
        r#from: "worker".to_string(),
        to: "coordinator".to_string(),
        subject: "Task done".to_string(),
        body: "Finished task_1".to_string(),
        thread_id: Some("thread-1".to_string()),
        created_ms: SafeU64::new(1_700_000_000_000),
        delivered_ms: Some(SafeU64::new(1_700_000_000_500)),
        acknowledged_ms: Some(SafeU64::new(1_700_000_000_800)),
    }
}

fn orch_gate() -> OrchGate {
    OrchGate {
        id: OrchGateId::from("gate_1"),
        run_id: OrchRunId::from("run_1"),
        task_id: OrchTaskId::from("task_1"),
        question: "Which branch?".to_string(),
        options: vec!["main".to_string(), "feature".to_string()],
        state: OrchGateState::Pending,
        resolution: Some("main".to_string()),
        created_ms: SafeU64::new(1_700_000_000_000),
        resolved_ms: Some(SafeU64::new(1_700_000_001_000)),
    }
}

#[test]
fn orch_protocol_types_round_trip_and_reject_unknown_fields() {
    let run = orch_run();
    let worker = orch_worker();
    let task = orch_task();
    let dispatch = orch_dispatch();
    let message = orch_message();
    let gate = orch_gate();

    round_trip_strict(&run);
    round_trip_strict(&worker);
    round_trip_strict(&task);
    round_trip_strict(&dispatch);
    round_trip_strict(&message);
    round_trip_strict(&gate);

    // `from` stays a plain wire field name despite the Rust keyword.
    let encoded_message = serde_json::to_value(&message).expect("message serializes");
    assert_eq!(encoded_message["from"], json!("worker"));
    assert_eq!(encoded_message["kind"], json!("worker_done"));

    // RPC params and results.
    round_trip_strict(&OrchRunListParams {});
    round_trip_strict(&OrchRunListResult {
        runs: vec![run.clone()],
    });
    round_trip_strict(&OrchRunGetParams {
        run_id: OrchRunId::from("run_1"),
    });
    round_trip_strict(&OrchRunGetResult {
        run: run.clone(),
        tasks: vec![task.clone()],
        dispatches: vec![dispatch.clone()],
        gates: vec![gate.clone()],
    });
    round_trip_strict(&OrchTaskListParams {
        run_id: OrchRunId::from("run_1"),
        state: Some(OrchTaskState::Ready),
    });
    round_trip_strict(&OrchTaskListParams {
        run_id: OrchRunId::from("run_1"),
        state: None,
    });
    round_trip_strict(&OrchTaskListResult {
        tasks: vec![task.clone()],
    });
    round_trip_strict(&OrchWorkerStopParams {
        dispatch_id: OrchDispatchId::from("disp_1"),
        request_id: "req-1".to_string(),
    });
    round_trip_strict(&OrchWorkerStopResult {
        dispatch: dispatch.clone(),
    });
    round_trip_strict(&OrchWorkerRetryParams {
        dispatch_id: OrchDispatchId::from("disp_1"),
        request_id: "req-2".to_string(),
    });
    round_trip_strict(&OrchWorkerRetryResult {
        dispatch: dispatch.clone(),
    });
    round_trip_strict(&OrchWorkerAbandonParams {
        dispatch_id: OrchDispatchId::from("disp_1"),
        request_id: "req-5".to_string(),
    });
    round_trip_strict(&OrchWorkerAbandonResult {
        dispatch: dispatch.clone(),
    });
    round_trip_strict(&OrchGateResolveParams {
        gate_id: OrchGateId::from("gate_1"),
        resolution: "main".to_string(),
        request_id: "req-3".to_string(),
    });
    round_trip_strict(&OrchGateResolveResult { gate: gate.clone() });
    round_trip_strict(&OrchMessageReplyParams {
        message_id: OrchMessageId::from("msg_1"),
        body: "Use main".to_string(),
        request_id: "req-4".to_string(),
        decision: None,
    });
    round_trip_strict(&OrchMessageReplyParams {
        message_id: OrchMessageId::from("msg_1"),
        body: "approved".to_string(),
        request_id: "req-5".to_string(),
        decision: Some(OrchApprovalDecision::Allow),
    });
    round_trip_strict(&OrchMessageReplyResult {
        message: message.clone(),
    });
    round_trip_strict(&OrchMessageListParams {
        run_id: OrchRunId::from("run_1"),
        unread_only: Some(true),
    });
    round_trip_strict(&OrchMessageListParams {
        run_id: OrchRunId::from("run_1"),
        unread_only: None,
    });
    round_trip_strict(&OrchMessageListResult {
        messages: vec![message.clone()],
    });

    // Trigger DTOs (PH20).
    let trigger_id = TriggerId::from("gh-ci");
    let trigger_template = TriggerTemplate {
        objective_template: "Xử lý {event_type} {repo}".to_string(),
        task_title_template: "Trigger {event_id}".to_string(),
        task_spec_template: "Làm:\n{untrusted_content}".to_string(),
        ..TriggerTemplate::default()
    };
    let trigger = OrchTrigger {
        id: trigger_id.clone(),
        name: "GitHub CI".to_string(),
        enabled: true,
        kind: TriggerKind::GithubPoll,
        workspace_id: WorkspaceId::from("ws_1"),
        github_poll: Some(GithubPollConfig {
            repo: "owner/repo".to_string(),
            events: vec![GithubPollEvent::CheckFailed],
            branch: Some("main".to_string()),
            poll_interval_secs: SafeU64::new(60),
            mention_login: None,
        }),
        webhook: None,
        template: trigger_template.clone(),
        allowed_actors: vec!["alice".to_string()],
        has_secret: false,
        created_ms: SafeU64::new(1_000),
        updated_ms: SafeU64::new(1_000),
    };
    round_trip_strict(&OrchTriggerListParams {});
    round_trip_strict(&OrchTriggerListResult {
        triggers: vec![trigger.clone()],
        states: vec![OrchTriggerState {
            trigger_id: trigger_id.clone(),
            etag: Some("\"e1\"".to_string()),
            cursor: None,
            last_poll_at_ms: Some(SafeU64::new(1_000)),
            next_poll_at_ms: Some(SafeU64::new(2_000)),
            runs_created: Some(SafeU64::new(1)),
            backoff_until_ms: None,
            consecutive_failures: 0,
            last_error: None,
            auth_required: false,
        }],
    });
    round_trip_strict(&OrchTriggerUpsertParams {
        trigger: OrchTriggerInput {
            id: Some(trigger_id.clone()),
            name: "GitHub CI".to_string(),
            enabled: true,
            kind: TriggerKind::GithubPoll,
            workspace_id: WorkspaceId::from("ws_1"),
            github_poll: Some(GithubPollConfig {
                repo: "owner/repo".to_string(),
                events: vec![GithubPollEvent::CheckFailed],
                branch: None,
                poll_interval_secs: SafeU64::new(0),
                mention_login: None,
            }),
            webhook: None,
            template: trigger_template,
            allowed_actors: vec!["alice".to_string()],
        },
        webhook_secret: Some("0123456789abcdef".to_string()),
    });
    round_trip_strict(&OrchTriggerUpsertResult {
        trigger,
        state: None,
    });
    round_trip_strict(&OrchTriggerRemoveParams {
        trigger_id: trigger_id.clone(),
    });
    round_trip_strict(&OrchTriggerRemoveResult { removed: true });
    round_trip_strict(&OrchTriggerPollParams { trigger_id });
    round_trip_strict(&OrchTriggerPollResult {
        status: "polled".to_string(),
        events: 1,
        runs_created: 1,
        error: None,
    });

    // Optional params: absent is fine, null is not.
    assert!(serde_json::from_value::<OrchTaskListParams>(json!({ "run_id": "run_1" })).is_ok());
    assert!(
        serde_json::from_value::<OrchTaskListParams>(json!({
            "run_id": "run_1",
            "state": null
        }))
        .is_err()
    );
    assert!(serde_json::from_value::<OrchMessageListParams>(json!({ "run_id": "run_1" })).is_ok());
    assert!(
        serde_json::from_value::<OrchMessageListParams>(json!({
            "run_id": "run_1",
            "unread_only": null
        }))
        .is_err()
    );

    // Every OrchChange variant carries its snake_case `type` tag, round-trips
    // and stays strict inside the tag and the wrapping notification.
    let changes = [
        (OrchChange::RunUpserted { run: run.clone() }, "run_upserted"),
        (
            OrchChange::TaskUpserted { task: task.clone() },
            "task_upserted",
        ),
        (
            OrchChange::DispatchUpserted {
                dispatch: dispatch.clone(),
            },
            "dispatch_upserted",
        ),
        (
            OrchChange::MessageAdded {
                message: message.clone(),
            },
            "message_added",
        ),
        (
            OrchChange::GateUpserted { gate: gate.clone() },
            "gate_upserted",
        ),
    ];
    assert_eq!(changes.len(), 5);
    for (change, tag) in &changes {
        let encoded = serde_json::to_value(change).expect("change serializes");
        assert_eq!(encoded["type"], json!(tag));
        round_trip(change);

        let notification = OrchUpdateNotification {
            run_id: OrchRunId::from("run_1"),
            change: change.clone(),
        };
        let value = serde_json::to_value(&notification).expect("notification serializes");
        assert_eq!(value["change"]["type"], json!(tag));
        let decoded: OrchUpdateNotification =
            serde_json::from_value(value).expect("notification deserializes");
        assert_eq!(decoded, notification);
        round_trip_strict(&notification);
    }
    assert!(
        serde_json::from_value::<OrchChange>(json!({
            "type": "task_removed",
            "task_id": "task_1"
        }))
        .is_err()
    );

    // Schema agrees: strict structs, valid tags, optional fields not nullable.
    let run_schema = validator("OrchRun");
    let encoded_run = serde_json::to_value(&run).expect("run serializes");
    assert!(run_schema.is_valid(&encoded_run));
    let mut extra_run = encoded_run;
    extra_run
        .as_object_mut()
        .expect("run object")
        .insert("__unexpected_orch_field".to_string(), json!(true));
    assert!(!run_schema.is_valid(&extra_run));

    let task_schema = validator("OrchTask");
    let minimal_task = json!({
        "id": "task_1",
        "run_id": "run_1",
        "title": "Minimal",
        "spec": "No optional fields",
        "deps": [],
        "state": "pending",
        "attempt": 0,
        "created_ms": 1,
        "updated_ms": 2
    });
    assert!(task_schema.is_valid(&minimal_task));
    let mut null_parent = minimal_task;
    null_parent
        .as_object_mut()
        .expect("task object")
        .insert("parent_id".to_string(), Value::Null);
    assert!(!task_schema.is_valid(&null_parent));
    assert!(serde_json::from_value::<OrchTask>(null_parent).is_err());

    let change_schema = validator("OrchChange");
    let task_change = json!({ "type": "task_upserted", "task": serde_json::to_value(&task).expect("task serializes") });
    assert!(change_schema.is_valid(&task_change));
    assert!(!change_schema.is_valid(&json!({ "type": "task_upserted" })));
    assert!(!change_schema.is_valid(&json!({ "type": "task_removed", "task_id": "task_1" })));

    let update_schema = validator("OrchUpdateNotification");
    assert!(update_schema.is_valid(&json!({
        "run_id": "run_1",
        "change": task_change
    })));
    assert!(!update_schema.is_valid(&json!({
        "run_id": "run_1",
        "change": { "type": "task_removed" }
    })));
    assert!(!update_schema.is_valid(&json!({
        "run_id": "run_1",
        "change": { "type": "task_upserted", "task": serde_json::to_value(&task).expect("task serializes") },
        "extra": true
    })));
}

#[test]
fn orch_methods_and_schema_definitions_are_registered() {
    let schema: Value = serde_json::from_str(SCHEMA).expect("schema is JSON");
    for definition in [
        "OrchRun",
        "OrchTask",
        "OrchDispatch",
        "OrchWorker",
        "OrchMessage",
        "OrchGate",
        "OrchTaskState",
        "OrchDispatchState",
        "OrchWorkerState",
        "OrchGateState",
        "OrchMessageKind",
        "OrchOutcome",
        "OrchIsolation",
        "OrchRunListParams",
        "OrchRunListResult",
        "OrchRunGetParams",
        "OrchRunGetResult",
        "OrchTaskListParams",
        "OrchTaskListResult",
        "OrchWorkerStopParams",
        "OrchWorkerStopResult",
        "OrchWorkerRetryParams",
        "OrchWorkerRetryResult",
        "OrchWorkerAbandonParams",
        "OrchWorkerAbandonResult",
        "OrchGateResolveParams",
        "OrchGateResolveResult",
        "OrchMessageReplyParams",
        "OrchMessageReplyResult",
        "OrchMessageListParams",
        "OrchMessageListResult",
        "TriggerId",
        "TriggerKind",
        "GithubPollEvent",
        "GithubPollConfig",
        "WebhookConfig",
        "TriggerTemplate",
        "OrchTrigger",
        "OrchTriggerInput",
        "OrchTriggerState",
        "OrchTriggerListParams",
        "OrchTriggerListResult",
        "OrchTriggerUpsertParams",
        "OrchTriggerUpsertResult",
        "OrchTriggerRemoveParams",
        "OrchTriggerRemoveResult",
        "OrchTriggerPollParams",
        "OrchTriggerPollResult",
        "OrchAttentionKind",
        "OrchAttentionItem",
        "OrchAttentionListParams",
        "OrchAttentionListResult",
        "OrchAttentionDismissParams",
        "OrchAttentionDismissResult",
        "OrchChange",
        "OrchUpdateNotification",
    ] {
        assert!(
            schema["$defs"][definition].is_object(),
            "missing definition {definition}"
        );
    }

    assert!(CAPABILITIES.contains(&"orch"));
    let method_schema = validator("ClientMethod");
    for (method, name) in [
        (ClientMethod::OrchRunList, ORCH_RUN_LIST),
        (ClientMethod::OrchRunGet, ORCH_RUN_GET),
        (ClientMethod::OrchTaskList, ORCH_TASK_LIST),
        (ClientMethod::OrchWorkerStop, ORCH_WORKER_STOP),
        (ClientMethod::OrchWorkerAbandon, ORCH_WORKER_ABANDON),
        (ClientMethod::OrchWorkerRetry, ORCH_WORKER_RETRY),
        (ClientMethod::OrchGateResolve, ORCH_GATE_RESOLVE),
        (ClientMethod::OrchMessageReply, ORCH_MESSAGE_REPLY),
        (ClientMethod::OrchMessageList, ORCH_MESSAGE_LIST),
        (ClientMethod::OrchTriggerList, ORCH_TRIGGER_LIST),
        (ClientMethod::OrchTriggerUpsert, ORCH_TRIGGER_UPSERT),
        (ClientMethod::OrchTriggerRemove, ORCH_TRIGGER_REMOVE),
        (ClientMethod::OrchTriggerPoll, ORCH_TRIGGER_POLL),
        (ClientMethod::OrchAttentionList, ORCH_ATTENTION_LIST),
        (ClientMethod::OrchAttentionDismiss, ORCH_ATTENTION_DISMISS),
    ] {
        assert_eq!(method.as_str(), name);
        assert_eq!(method.capability(), "orch");
        assert_eq!(capability_for(method), "orch");
        assert_eq!(
            serde_json::to_value(method).expect("serializes"),
            json!(name)
        );
        assert_eq!(
            serde_json::from_value::<ClientMethod>(json!(name)).expect("deserializes"),
            method
        );
        assert!(
            method_schema.is_valid(&json!(name)),
            "{name} missing from ClientMethod schema"
        );
    }
    assert_eq!(ORCH_UPDATE, "orch/update");
}

#[test]
fn orch_error_codes_round_trip_with_documented_rpc_codes() {
    let validator = validator("ErrorCode");
    for (error, name, rpc_code) in [
        (ErrorCode::LifecycleConflict, "lifecycle_conflict", -32031),
        (ErrorCode::StaleDispatch, "stale_dispatch", -32032),
        (ErrorCode::RequestConflict, "request_conflict", -32033),
        (ErrorCode::AnswerConflict, "answer_conflict", -32034),
        (ErrorCode::ServiceUnavailable, "service_unavailable", -32035),
    ] {
        assert_eq!(error.as_str(), name);
        assert_eq!(error.rpc_code(), rpc_code);
        assert!(!error.default_message().is_empty());
        assert_eq!(
            serde_json::to_value(&error).expect("serializes"),
            json!({ "code": name })
        );
        assert_eq!(
            serde_json::from_value::<ErrorCode>(json!({ "code": name })).expect("deserializes"),
            error
        );
        assert!(validator.is_valid(&json!({ "code": name })));
        let rpc = RpcError::from_code(error);
        assert_eq!(rpc.code, rpc_code);
        round_trip_strict(&rpc);
    }
}

#[test]
fn session_mode_orchestrate_round_trips() {
    assert_eq!(
        serde_json::to_value(SessionMode::Orchestrate).expect("serializes"),
        json!("orchestrate")
    );
    assert_eq!(
        serde_json::from_value::<SessionMode>(json!("orchestrate")).expect("deserializes"),
        SessionMode::Orchestrate
    );
    assert!(validator("SessionMode").is_valid(&json!("orchestrate")));
    round_trip_strict(&SessionSetModeParams {
        session_id: SessionId::from("s1"),
        mode: SessionMode::Orchestrate,
    });
    round_trip_strict(&SessionSetModeResult {
        mode: SessionMode::Orchestrate,
    });
}

fn review_note() -> ReviewNote {
    ReviewNote {
        id: ReviewNoteId::from("note_1"),
        changeset_id: ChangeSetId::from("cs_1"),
        path: "src/app.ts".to_string(),
        start_line: SafeU64::new(2),
        end_line: SafeU64::new(3),
        side: ReviewNoteSide::New,
        body: "Đổi tên biến.".to_string(),
        resolved: false,
        created_ms: SafeU64::new(100),
        updated_ms: SafeU64::new(100),
        anchor: ReviewNoteAnchor {
            line_text: "const value = 1;".to_string(),
            context_before: vec!["const before = 0;".to_string()],
            context_after: vec!["const after = 2;".to_string()],
            outdated: false,
        },
    }
}

#[test]
fn review_note_rpcs_round_trip_and_are_registered() {
    let schema: Value = serde_json::from_str(SCHEMA).expect("schema is JSON");
    for definition in [
        "ReviewNote",
        "ReviewNoteAnchor",
        "ReviewNoteSide",
        "ReviewNoteAddParams",
        "ReviewNoteAddResult",
        "ReviewNoteUpdateParams",
        "ReviewNoteUpdateResult",
        "ReviewNoteResolveParams",
        "ReviewNoteResolveResult",
        "ReviewNoteDeleteParams",
        "ReviewNoteDeleteResult",
        "ReviewNoteListParams",
        "ReviewNoteListResult",
    ] {
        assert!(
            schema["$defs"][definition].is_object(),
            "missing definition {definition}"
        );
    }

    let note = review_note();
    round_trip_strict(&note);
    let note_schema = validator("ReviewNote");
    assert!(note_schema.is_valid(&serde_json::to_value(&note).expect("serializes")));
    let mut extra = serde_json::to_value(&note).expect("serializes");
    extra
        .as_object_mut()
        .expect("note object")
        .insert("__unexpected_review_field".to_string(), json!(true));
    assert!(!note_schema.is_valid(&extra));
    assert!(serde_json::from_value::<ReviewNote>(extra).is_err());

    let add = ReviewNoteAddParams {
        changeset_id: ChangeSetId::from("cs_1"),
        path: "src/app.ts".to_string(),
        start_line: SafeU64::new(2),
        end_line: SafeU64::new(2),
        side: ReviewNoteSide::New,
        body: "Sửa tên biến.".to_string(),
        request_id: "req-1".to_string(),
    };
    round_trip_strict(&add);
    round_trip_strict(&ReviewNoteAddResult { note: note.clone() });

    let update = ReviewNoteUpdateParams {
        note_id: ReviewNoteId::from("note_1"),
        body: Some("Mới".to_string()),
        start_line: None,
        end_line: None,
        side: None,
        request_id: "req-2".to_string(),
    };
    round_trip_strict(&update);
    let encoded_update = serde_json::to_value(&update).expect("serializes");
    assert!(encoded_update.get("body").is_some());
    assert!(encoded_update.get("start_line").is_none());
    round_trip_strict(&ReviewNoteUpdateResult { note: note.clone() });
    round_trip_strict(&ReviewNoteResolveParams {
        note_id: ReviewNoteId::from("note_1"),
        resolved: true,
        request_id: "req-3".to_string(),
    });
    round_trip_strict(&ReviewNoteResolveResult { note: note.clone() });
    round_trip_strict(&ReviewNoteDeleteParams {
        note_id: ReviewNoteId::from("note_1"),
        request_id: "req-4".to_string(),
    });
    round_trip_strict(&ReviewNoteDeleteResult {
        note_id: ReviewNoteId::from("note_1"),
    });
    round_trip_strict(&ReviewNoteListParams {
        changeset_id: ChangeSetId::from("cs_1"),
    });
    round_trip_strict(&ReviewNoteListResult {
        notes: vec![note.clone()],
    });

    let method_schema = validator("ClientMethod");
    for (method, name) in [
        (ClientMethod::ReviewNoteAdd, REVIEW_NOTE_ADD),
        (ClientMethod::ReviewNoteUpdate, REVIEW_NOTE_UPDATE),
        (ClientMethod::ReviewNoteResolve, REVIEW_NOTE_RESOLVE),
        (ClientMethod::ReviewNoteDelete, REVIEW_NOTE_DELETE),
        (ClientMethod::ReviewNoteList, REVIEW_NOTE_LIST),
    ] {
        assert_eq!(method.as_str(), name);
        assert_eq!(method.capability(), "changeset");
        assert_eq!(
            serde_json::from_value::<ClientMethod>(json!(name)).expect("deserializes"),
            method
        );
        assert!(
            method_schema.is_valid(&json!(name)),
            "{name} missing from ClientMethod schema"
        );
    }
    assert_eq!(REVIEW_NOTE_ADD, "review/note.add");
}

#[test]
fn worktree_cleanup_methods_and_schema_definitions_are_registered() {
    let schema: Value = serde_json::from_str(SCHEMA).expect("schema is JSON");
    for definition in [
        "WorktreeListParams",
        "WorktreeListResult",
        "WorktreeListEntry",
        "WorktreeGitState",
        "WorktreeCleanupPreviewParams",
        "WorktreeCleanupRules",
        "WorktreeCleanupEntry",
        "WorktreeCleanupPreviewResult",
        "WorktreeCleanupApplyParams",
        "WorktreeCleanupApplyResult",
        "WorktreeKeptEntry",
        "WorktreeFailedEntry",
    ] {
        assert!(
            schema["$defs"][definition].is_object(),
            "missing definition {definition}"
        );
    }
    let method_schema = validator("ClientMethod");
    for (method, name) in [
        (ClientMethod::WorktreeList, WORKTREE_LIST),
        (
            ClientMethod::WorktreeCleanupPreview,
            WORKTREE_CLEANUP_PREVIEW,
        ),
        (ClientMethod::WorktreeCleanupApply, WORKTREE_CLEANUP_APPLY),
    ] {
        assert_eq!(method.as_str(), name);
        assert_eq!(method.capability(), "runs");
        assert_eq!(capability_for(method), "runs");
        assert_eq!(
            serde_json::to_value(method).expect("serializes"),
            json!(name)
        );
        assert!(method_schema.is_valid(&json!(name)));
    }
    // Preview params accept the optional rule fields and reject unknown ones.
    let params: WorktreeCleanupPreviewParams = serde_json::from_value(json!({
        "older_than_days": 7,
        "states": ["leftover", "discarded"],
        "include_dirty": true
    }))
    .expect("preview params");
    assert_eq!(params.older_than_days, Some(7));
    assert_eq!(
        params.states,
        Some(vec![WorktreeState::Leftover, WorktreeState::Discarded])
    );
    assert_eq!(params.include_dirty, Some(true));
    assert!(serde_json::from_value::<WorktreeCleanupPreviewParams>(json!({ "bogus": 1 })).is_err());
    let empty: WorktreeCleanupPreviewParams =
        serde_json::from_value(json!({})).expect("empty preview params");
    assert_eq!(empty.older_than_days, None);
    assert_eq!(empty.states, None);
    assert_eq!(empty.include_dirty, None);
}
