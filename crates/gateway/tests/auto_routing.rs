mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{TempDir, collect};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use windagent_gateway::{
    AutoCaller, AutoResolveInput, AutoRoutingCause, AutoRoutingCondition, AutoRoutingConfig,
    AutoRoutingMode, AutoRoutingModelRef as RoutingRef, AutoRoutingOtherwise, AutoRoutingRule,
    AutoRoutingStrength, AutoRoutingTaskKind, AutoRoutingTiers, Gateway, GatewayConfig,
    MemoryCredentials, Message, ModelRequest, NoopUsageSink, Part, Role, ToolChoice,
};
use windagent_gateway_api::{AutoModelSettings, ModelTier, RoutingSource};
use windagent_types::{CallId, ModelId, ModelRef, ProviderId};

fn model_ref(provider: &str, model: &str) -> ModelRef {
    ModelRef {
        provider_id: ProviderId::from(provider),
        model_id: ModelId::from(model),
    }
}

fn routing_ref(provider: &str, model: &str) -> RoutingRef {
    RoutingRef::new(provider, model)
}

fn catalog() -> Value {
    json!({
        "providers": [
            { "id": "p", "name": "P", "protocol": "openai_chat", "base_url": "http://127.0.0.1:9/v1", "auth": "bearer" },
            { "id": "q", "name": "Q", "protocol": "openai_chat", "base_url": "http://127.0.0.1:9/v1", "auth": "bearer" }
        ],
        "models": [
            { "provider_id": "p", "model_id": "p-light:free", "display_name": "P Light", "context_window": 100000, "supports_tools": true },
            { "provider_id": "p", "model_id": "p-std:free", "display_name": "P Std", "context_window": 100000, "supports_tools": true },
            { "provider_id": "p", "model_id": "p-strong:free", "display_name": "P Strong", "context_window": 200000, "supports_tools": true },
            { "provider_id": "q", "model_id": "q-std:free", "display_name": "Q Std", "context_window": 100000, "supports_tools": true },
            { "provider_id": "q", "model_id": "q-fallback:free", "display_name": "Q Fallback", "context_window": 100000, "supports_tools": true }
        ]
    })
}

fn setup(config: AutoRoutingConfig) -> (TempDir, Gateway) {
    let temp = TempDir::new();
    let path = temp.path.join("models.user.json");
    std::fs::write(&path, catalog().to_string()).unwrap();
    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::from("p"), "secret");
    keys.insert(&ProviderId::from("q"), "secret");
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_types::Profile::Dev).with_auto_routing(Some(config)),
        keys,
        Arc::new(NoopUsageSink),
    )
    .unwrap();
    (temp, gateway)
}

fn legacy_gateway() -> (TempDir, Gateway) {
    let temp = TempDir::new();
    let path = temp.path.join("models.user.json");
    std::fs::write(&path, catalog().to_string()).unwrap();
    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::from("p"), "secret");
    keys.insert(&ProviderId::from("q"), "secret");
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_types::Profile::Dev).with_auto_model(Some(
            AutoModelSettings {
                classifier: None,
                deadline_ms: windagent_types::SafeU64::new(400),
                tiers: windagent_gateway_api::ModelTiers {
                    light: vec![model_ref("p", "p-light:free")],
                    standard: vec![model_ref("p", "p-std:free")],
                    strong: vec![model_ref("p", "p-strong:free")],
                },
            },
        )),
        keys,
        Arc::new(NoopUsageSink),
    )
    .unwrap();
    (temp, gateway)
}

fn input(caller: AutoCaller, prompt: &str, tokens: u64) -> AutoResolveInput {
    AutoResolveInput {
        caller,
        user_prompt: prompt.to_string(),
        context_summary: String::new(),
        has_tools: true,
        estimated_tokens: tokens,
    }
}

fn tiers_config() -> AutoRoutingConfig {
    AutoRoutingConfig {
        enabled: true,
        mode: AutoRoutingMode::Tiers,
        tiers: AutoRoutingTiers {
            light: vec![routing_ref("p", "p-light:free")],
            standard: vec![routing_ref("p", "p-std:free")],
            strong: Vec::new(),
            fallback: vec![routing_ref("q", "q-fallback:free")],
        },
        ..Default::default()
    }
}

fn rule(when: AutoRoutingCondition, model: &str) -> AutoRoutingRule {
    AutoRoutingRule {
        enabled: true,
        when,
        model_ref: routing_ref("p", model),
    }
}

#[tokio::test]
async fn without_a_routing_config_the_legacy_choice_is_unchanged() {
    let (_temp, gateway) = legacy_gateway();
    let decision = gateway
        .resolve_auto(input(AutoCaller::Main, "Chào bạn", 100))
        .await
        .unwrap();
    assert_eq!(decision.chosen, model_ref("p", "p-light:free"));
    assert_eq!(decision.tier, ModelTier::Light);
    assert_eq!(decision.task_type, "chat");
    assert_eq!(decision.source, RoutingSource::Deterministic);
    assert!(
        decision.route.is_none(),
        "legacy path records no routing cause"
    );
}

#[tokio::test]
async fn tiers_mode_picks_by_strength_and_falls_back() {
    let (_temp, gateway) = setup(tiers_config());
    let light = gateway
        .resolve_auto(input(AutoCaller::Main, "Chào bạn", 100))
        .await
        .unwrap();
    assert_eq!(light.chosen, model_ref("p", "p-light:free"));
    assert_eq!(
        light.route,
        Some(AutoRoutingCause::Tier {
            wanted: AutoRoutingStrength::Light,
            used: AutoRoutingStrength::Light,
        })
    );
    assert_eq!(light.note.as_deref(), Some("Auto, mức nhẹ"));

    let strong = gateway
        .resolve_auto(input(
            AutoCaller::Main,
            "Design a zero-downtime migration plan and refactor the architecture across multiple files step by step",
            100,
        ))
        .await
        .unwrap();
    assert_eq!(strong.chosen, model_ref("q", "q-fallback:free"));
    assert_eq!(strong.route, Some(AutoRoutingCause::Fallback));
    assert_eq!(strong.note.as_deref(), Some("Auto, model dự phòng"));
}

#[tokio::test]
async fn rules_match_caller_task_kind_contains_and_tokens() {
    let config = AutoRoutingConfig {
        enabled: true,
        mode: AutoRoutingMode::Rules,
        tiers: AutoRoutingTiers {
            light: vec![routing_ref("p", "p-light:free")],
            ..Default::default()
        },
        rules: vec![
            rule(
                AutoRoutingCondition::Contains {
                    text: "bảo mật".to_string(),
                },
                "p-strong:free",
            ),
            AutoRoutingRule {
                enabled: true,
                when: AutoRoutingCondition::Caller {
                    caller: windagent_gateway::AutoCaller::Worker,
                },
                model_ref: routing_ref("q", "q-std:free"),
            },
            rule(
                AutoRoutingCondition::TaskKind {
                    task_kind: AutoRoutingTaskKind::Code,
                },
                "p-std:free",
            ),
            AutoRoutingRule {
                enabled: true,
                when: AutoRoutingCondition::TokensOver { tokens: 1_000 },
                model_ref: routing_ref("q", "q-std:free"),
            },
        ],
        ..Default::default()
    };
    let (_temp, gateway) = setup(config);

    // `contains` ignores case, including Vietnamese.
    let contains = gateway
        .resolve_auto(input(AutoCaller::Main, "Kiểm tra BẢO MẬT hệ thống", 100))
        .await
        .unwrap();
    assert_eq!(contains.chosen, model_ref("p", "p-strong:free"));
    assert_eq!(contains.route, Some(AutoRoutingCause::Rule { index: 0 }));
    assert_eq!(contains.note.as_deref(), Some("Auto, luật 1"));

    let worker = gateway
        .resolve_auto(input(AutoCaller::Worker, "hello", 100))
        .await
        .unwrap();
    assert_eq!(worker.chosen, model_ref("q", "q-std:free"));
    assert_eq!(worker.route, Some(AutoRoutingCause::Rule { index: 1 }));
    assert_eq!(worker.note.as_deref(), Some("Auto, luật 2"));

    let code = gateway
        .resolve_auto(input(
            AutoCaller::Main,
            "fix a rust compile error in Cargo.toml",
            100,
        ))
        .await
        .unwrap();
    assert_eq!(code.chosen, model_ref("p", "p-std:free"));
    assert_eq!(code.route, Some(AutoRoutingCause::Rule { index: 2 }));

    let long = gateway
        .resolve_auto(input(AutoCaller::Main, "hello", 2_000))
        .await
        .unwrap();
    assert_eq!(long.chosen, model_ref("q", "q-std:free"));
    assert_eq!(long.route, Some(AutoRoutingCause::Rule { index: 3 }));

    // No rule matches: `otherwise: tiers` uses the tiers.
    let none = gateway
        .resolve_auto(input(AutoCaller::Main, "hello", 100))
        .await
        .unwrap();
    assert_eq!(none.chosen, model_ref("p", "p-light:free"));
    assert!(matches!(none.route, Some(AutoRoutingCause::Tier { .. })));
}

#[tokio::test]
async fn rules_otherwise_model_applies_when_nothing_matches() {
    let config = AutoRoutingConfig {
        enabled: true,
        mode: AutoRoutingMode::Rules,
        rules: vec![],
        otherwise: AutoRoutingOtherwise::Model {
            model_ref: routing_ref("q", "q-fallback:free"),
        },
        ..Default::default()
    };
    let (_temp, gateway) = setup(config);
    let decision = gateway
        .resolve_auto(input(AutoCaller::Main, "hello", 100))
        .await
        .unwrap();
    assert_eq!(decision.chosen, model_ref("q", "q-fallback:free"));
    assert_eq!(decision.route, Some(AutoRoutingCause::OtherwiseModel));
}

#[tokio::test]
async fn a_rule_to_an_unusable_model_falls_through_and_records_the_cause() {
    let config = AutoRoutingConfig {
        enabled: true,
        mode: AutoRoutingMode::Rules,
        rules: vec![
            rule(
                AutoRoutingCondition::Contains {
                    text: "bảo mật".to_string(),
                },
                "p-std:free",
            ),
            AutoRoutingRule {
                enabled: true,
                when: AutoRoutingCondition::Contains {
                    text: "bảo mật".to_string(),
                },
                model_ref: routing_ref("q", "q-std:free"),
            },
        ],
        otherwise: AutoRoutingOtherwise::Model {
            model_ref: routing_ref("p", "p-light:free"),
        },
        ..Default::default()
    };
    let (_temp, gateway) = setup(config);
    // The first rule's model is switched off in settings, so the next rule wins.
    gateway.configure_model_selection(&[model_ref("p", "p-std:free")], &[]);
    let decision = gateway
        .resolve_auto(input(AutoCaller::Main, "Kiểm tra bảo mật", 100))
        .await
        .unwrap();
    assert_eq!(decision.chosen, model_ref("q", "q-std:free"));
    assert_eq!(decision.route, Some(AutoRoutingCause::Rule { index: 1 }));
    assert_eq!(decision.note.as_deref(), Some("Auto, luật 2"));
}

#[tokio::test]
async fn a_rule_to_a_disabled_provider_is_skipped() {
    let config = AutoRoutingConfig {
        enabled: true,
        mode: AutoRoutingMode::Rules,
        rules: vec![
            rule(
                AutoRoutingCondition::Contains {
                    text: "bảo mật".to_string(),
                },
                "p-strong:free",
            ),
            AutoRoutingRule {
                enabled: true,
                when: AutoRoutingCondition::Contains {
                    text: "bảo mật".to_string(),
                },
                model_ref: routing_ref("q", "q-std:free"),
            },
        ],
        ..Default::default()
    };
    let (_temp, gateway) = setup(config);
    gateway.configure_disabled_providers(&[ProviderId::from("p")]);
    let decision = gateway
        .resolve_auto(input(AutoCaller::Main, "Kiểm tra bảo mật", 100))
        .await
        .unwrap();
    assert_eq!(decision.chosen, model_ref("q", "q-std:free"));
    assert_eq!(decision.route, Some(AutoRoutingCause::Rule { index: 1 }));
}

#[tokio::test]
async fn disabled_provider_is_skipped_by_auto_and_direct_calls_fail_clearly() {
    let (_temp, gateway) = setup(tiers_config());
    gateway.configure_disabled_providers(&[ProviderId::from("p")]);
    let decision = gateway
        .resolve_auto(input(AutoCaller::Main, "Chào bạn", 100))
        .await
        .unwrap();
    assert_eq!(
        decision.chosen,
        model_ref("q", "q-fallback:free"),
        "models of the disabled provider are skipped"
    );

    let request = ModelRequest {
        call_id: CallId::from("call-1"),
        model: model_ref("p", "p-light:free"),
        system: String::new(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text("hi".to_string())],
        }],
        tools: Vec::new(),
        tool_choice: ToolChoice::Auto,
        max_output_tokens: None,
        temperature: None,
        reasoning_effort: None,
        stop: Vec::new(),
        background: false,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    };
    let stream = gateway.stream(request, CancellationToken::new());
    let (_events, error) = tokio::time::timeout(Duration::from_secs(5), collect(stream))
        .await
        .expect("direct call finishes at once");
    let error = error.expect("direct call to a disabled provider errors");
    let message = error.to_string();
    assert!(
        message.contains("Nhà cung cấp \"p\" đang tắt"),
        "clear Vietnamese error, got: {message}"
    );
    assert!(!gateway.provider_enabled(&ProviderId::from("p")));
    assert!(gateway.provider_enabled(&ProviderId::from("q")));
    assert!(!gateway.is_model_enabled(&ProviderId::from("p"), &ModelId::from("p-light:free")));
    assert!(gateway.is_model_enabled(&ProviderId::from("q"), &ModelId::from("q-std:free")));
}

#[tokio::test]
async fn auto_routing_can_be_reconfigured_at_runtime() {
    let (_temp, gateway) = legacy_gateway();
    let config = AutoRoutingConfig {
        enabled: true,
        mode: AutoRoutingMode::Rules,
        rules: vec![rule(
            AutoRoutingCondition::Caller {
                caller: AutoCaller::Worker,
            },
            "p-strong:free",
        )],
        ..Default::default()
    };
    gateway.configure_auto_routing(Some(config));
    let decision = gateway
        .resolve_auto(input(AutoCaller::Worker, "hello", 100))
        .await
        .unwrap();
    assert_eq!(decision.chosen, model_ref("p", "p-strong:free"));
    assert_eq!(decision.route, Some(AutoRoutingCause::Rule { index: 0 }));
    assert!(gateway.auto_routing().is_some());

    gateway.configure_auto_routing(None);
    let legacy = gateway
        .resolve_auto(input(AutoCaller::Worker, "Chào bạn", 100))
        .await
        .unwrap();
    assert!(legacy.route.is_none());
}
