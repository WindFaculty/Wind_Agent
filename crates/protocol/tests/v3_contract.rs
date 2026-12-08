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
    assert_eq!(good.len(), 30, "expected 30 good fixtures");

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
    assert_eq!(session_updates, 21, "one fixture per SessionUpdate variant");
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

    assert_eq!(variants.len(), 21);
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
    });

    round_trip(&BudgetsStatusResult {
        budgets: vec![BudgetStatus {
            id: "daily".to_string(),
            scope: BudgetScope::Total,
            provider_id: None,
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
    ] {
        assert!(encoded.get(key).is_none(), "{key} should be omitted");
    }
}

#[test]
fn m2_host_settings_round_trip_all_new_fields() {
    let settings = HostSettings {
        default_model: Some(ModelRef::auto()),
        summary_model: None,
        max_steps: SafeU64::new(200),
        command_timeout_s: SafeU64::new(120),
        worktree_check_command: None,
        external_agents: Vec::new(),
        acp_agents: Vec::new(),
        budgets: vec![Budget {
            id: "monthly".to_string(),
            scope: BudgetScope::Provider,
            provider_id: Some(ProviderId::from("openrouter")),
            period: BudgetPeriod::Month,
            limit_usd: "20.50".to_string(),
        }],
        routing: Some(RoutingSettings {
            free_first: true,
            fallback_chain: vec![model("openrouter", "flint")],
            breaker: BreakerSettings {
                failures: SafeU64::new(5),
                window_s: SafeU64::new(60),
                cooldown_s: SafeU64::new(60),
            },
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
        ui_layout: Some("{\"panels\":[1,2]}".to_string()),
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
