//! Unit test cho scheduler (giữ nguyên từ scheduler.rs cũ).

use super::attempt::*;
use super::call::*;
use super::candidates::*;
use super::health::*;
use super::usage::*;
use super::*;

use std::sync::{Arc, Barrier, Mutex};

fn failure_until_open(breaker: &mut Breaker, routing: &RoutingConfig, now: tokio::time::Instant) {
    for _ in 0..routing.failures {
        breaker.failure(false, false, now, routing);
    }
}

#[test]
fn gateway_policy_defaults_match_p1_values() {
    let policy = GatewayPolicy::default();
    assert_eq!(policy.auth_quarantine_cooldown, Duration::from_secs(300));
    assert_eq!(policy.quota_quarantine_cooldown, Duration::from_secs(60));
    assert_eq!(policy.max_derived_candidates, 12);
    assert_eq!(policy.all_blocked_wait, Duration::from_secs(2));
    assert!(policy.adaptive_pacing);
    assert_eq!(policy.pacing_interval, Duration::from_millis(50));
    assert_eq!(policy.max_inflight_per_provider, 4);
    assert!(policy.quality_guard);
}

#[test]
fn gateway_config_records_custom_policy_and_clamps_invalid_values() {
    let config = GatewayConfig::new("catalog.json", Profile::Dev);
    assert_eq!(config.policy, GatewayPolicy::default());
    let custom = GatewayPolicy {
        auth_quarantine_cooldown: Duration::from_secs(5),
        max_derived_candidates: 0,
        ..GatewayPolicy::default()
    };
    let config = config.with_policy(custom);
    assert_eq!(
        config.policy.auth_quarantine_cooldown,
        Duration::from_secs(5)
    );
    assert_eq!(config.policy.max_derived_candidates, 1);
}

#[test]
fn breaker_opens_after_five_failures_in_the_window() {
    let routing = RoutingConfig::default();
    let now = monotonic_now();
    let mut breaker = Breaker::default();
    failure_until_open(&mut breaker, &routing, now);
    assert!(matches!(breaker.acquire(now, &routing), Permit::Open(_)));
}

#[test]
fn three_consecutive_timeouts_open_and_a_server_error_resets_the_streak() {
    let routing = RoutingConfig {
        failures: 100,
        ..RoutingConfig::default()
    };
    let now = monotonic_now();
    let mut breaker = Breaker::default();
    breaker.failure(true, false, now, &routing);
    breaker.failure(true, false, now, &routing);
    breaker.failure(false, false, now, &routing);
    assert!(!breaker.failure(true, false, now, &routing));
    assert!(!breaker.failure(true, false, now, &routing));
    assert!(
        breaker.failure(true, false, now, &routing),
        "the third timeout opens"
    );
    let later = now + routing.cooldown + Duration::from_secs(1);
    assert!(matches!(breaker.acquire(later, &routing), Permit::Probe));
}

#[test]
fn half_open_allows_exactly_one_concurrent_probe() {
    let routing = RoutingConfig::default();
    let now = monotonic_now();
    let mut breaker = Breaker::default();
    failure_until_open(&mut breaker, &routing, now);
    let breaker = Arc::new(Mutex::new(breaker));
    let later = now + routing.cooldown + Duration::from_secs(1);
    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for _ in 0..2 {
        let breaker = Arc::clone(&breaker);
        let barrier = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            let mut breaker = breaker.lock().unwrap();
            matches!(
                breaker.acquire(later, &RoutingConfig::default()),
                Permit::Probe
            )
        }));
    }
    let probes = handles
        .into_iter()
        .filter_map(|handle| handle.join().ok())
        .filter(|probe| *probe)
        .count();
    assert_eq!(probes, 1);
}

#[test]
fn health_reports_degraded_then_open_with_retry_time() {
    let routing = RoutingConfig::default();
    let now = monotonic_now();
    let mut breaker = Breaker::default();
    breaker.failure(false, false, now, &routing);
    let degraded = breaker.health(now, 1_000, &routing).unwrap();
    assert_eq!(degraded.state, HealthState::Degraded);
    failure_until_open(&mut breaker, &routing, now);
    let open = breaker.health(now, 1_000, &routing).unwrap();
    assert_eq!(open.state, HealthState::Open);
    assert!(open.retry_at_ms.unwrap().get() > 1_000);
}

#[test]
fn ollama_loading_errors_do_not_count_as_provider_failures() {
    let provider = Provider::builtins()
        .into_iter()
        .find(|provider| provider.id.as_str() == "ollama")
        .expect("ollama");
    assert!(is_ollama_loading(
        &provider,
        &GatewayError::Server { status: 500 }
    ));
    assert!(is_ollama_loading(
        &provider,
        &GatewayError::Overloaded { retry_after: None }
    ));
    assert!(!is_ollama_loading(&provider, &GatewayError::Timeout));
}

#[test]
fn only_text_tool_call_and_finish_block_mid_stream_failover() {
    let reference = ModelRef {
        provider_id: ProviderId::from("p"),
        model_id: ModelId::from("m"),
    };
    for allowed in [
        ModelEvent::Rerouted {
            from: reference.clone(),
            to: reference.clone(),
            cause: RerouteCause::Failover,
        },
        ModelEvent::Started {
            provider_request_id: Some("r".to_string()),
            model_actual: Some("m".to_string()),
        },
        ModelEvent::ReasoningDelta {
            text: "think".to_string(),
            signature: None,
        },
        ModelEvent::Usage(Usage::default()),
        ModelEvent::TextDelta(String::new()),
    ] {
        assert!(!event_blocks_failover(&allowed), "{allowed:?}");
    }
    for blocked in [
        ModelEvent::TextDelta("hi".to_string()),
        ModelEvent::ToolCallStart {
            index: 0,
            id: "c".to_string(),
            name: "read_file".to_string(),
        },
        ModelEvent::ToolCallArgsDelta {
            index: 0,
            delta: "{}".to_string(),
        },
        ModelEvent::Finish {
            reason: crate::types::FinishReason::Stop,
        },
    ] {
        assert!(event_blocks_failover(&blocked), "{blocked:?}");
    }
}

#[test]
fn request_tokens_are_estimated_from_content() {
    let request = crate::types::ModelRequest {
        call_id: CallId::new("c"),
        model: ModelRef {
            provider_id: ProviderId::from("p"),
            model_id: ModelId::from("m"),
        },
        system: "x".repeat(40),
        messages: Vec::new(),
        tools: Vec::new(),
        tool_choice: crate::types::ToolChoice::Auto,
        max_output_tokens: None,
        temperature: None,
        reasoning_effort: None,
        stop: Vec::new(),
        background: false,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    };
    assert_eq!(estimate_input_tokens(&request), 10);
}

#[test]
fn retry_delay_with_budget_honours_quota_exceeded_retry_after() {
    let error = GatewayError::QuotaExceeded {
        retry_after: Duration::from_secs(42),
        detail: Box::new(crate::ratelimit::RateLimitNotice::default()),
    };
    assert_eq!(
        retry_delay_with_budget(
            &error,
            1,
            Duration::from_millis(10),
            Duration::from_millis(20)
        ),
        Duration::from_secs(42)
    );
}

#[test]
fn stale_completion_does_not_clear_half_open_probe_flag() {
    let routing = RoutingConfig::default();
    let now = monotonic_now();
    let mut breaker = Breaker::default();
    failure_until_open(&mut breaker, &routing, now);
    let later = now + routing.cooldown + Duration::from_secs(1);
    assert!(matches!(breaker.acquire(later, &routing), Permit::Probe));
    // A stale completion that does not hold the probe must not admit a
    // second concurrent probe.
    breaker.success(false, later, &routing);
    assert!(matches!(breaker.acquire(later, &routing), Permit::Open(_)));
    breaker.failure(false, false, later, &routing);
    assert!(matches!(breaker.acquire(later, &routing), Permit::Open(_)));
    breaker.success(true, later, &routing);
    assert!(matches!(breaker.acquire(later, &routing), Permit::Call));
}

fn test_model_ref(provider: &str, model: &str) -> ModelRef {
    ModelRef {
        provider_id: ProviderId::from(provider),
        model_id: ModelId::from(model),
    }
}

#[test]
fn interleave_by_provider_round_robins_across_providers() {
    let group = |provider: &str, models: &[&str]| {
        (
            ProviderId::from(provider),
            models
                .iter()
                .map(|model| test_model_ref(provider, model))
                .collect::<Vec<_>>(),
        )
    };
    let three = interleave_by_provider(&[
        group("p1", &["a1", "a2", "a3"]),
        group("p2", &["b1", "b2"]),
        group("p3", &["c1", "c2"]),
    ]);
    let names: Vec<(&str, &str)> = three
        .iter()
        .map(|model| (model.provider_id.as_str(), model.model_id.as_str()))
        .collect();
    assert_eq!(
        names,
        vec![
            ("p1", "a1"),
            ("p2", "b1"),
            ("p3", "c1"),
            ("p1", "a2"),
            ("p2", "b2"),
            ("p3", "c2"),
            ("p1", "a3"),
        ]
    );
    let one = interleave_by_provider(&[group("p1", &["a1", "a2"])]);
    assert_eq!(
        one.iter()
            .map(|model| model.model_id.as_str())
            .collect::<Vec<_>>(),
        vec!["a1", "a2"]
    );
    let two = interleave_by_provider(&[group("p1", &["a1", "a2"]), group("p2", &["b1"])]);
    assert_eq!(
        two.iter()
            .map(|model| model.model_id.as_str())
            .collect::<Vec<_>>(),
        vec!["a1", "b1", "a2"]
    );
}

#[test]
fn derived_candidate_limit_extends_only_with_three_or_more_providers() {
    let two_providers: Vec<ModelRef> = (0..10)
        .map(|index| {
            test_model_ref(
                if index % 2 == 0 { "p1" } else { "p2" },
                &format!("m{index}"),
            )
        })
        .collect();
    let three_providers: Vec<ModelRef> = (0..10)
        .map(|index| {
            let provider = match index % 3 {
                0 => "p1",
                1 => "p2",
                _ => "p3",
            };
            test_model_ref(provider, &format!("m{index}"))
        })
        .collect();
    assert_eq!(derived_candidate_limit(&two_providers, 12), 8);
    assert_eq!(derived_candidate_limit(&three_providers, 12), 12);
    assert_eq!(derived_candidate_limit(&two_providers, 6), 6);
    assert_eq!(derived_candidate_limit(&three_providers, 6), 6);
    assert_eq!(derived_candidate_limit(&[], 12), 8);
}

#[test]
fn auto_fallback_models_keep_same_tier_then_next_tier_capped_at_four() {
    let eligible = |model: &str, free: bool| EligibleModel {
        reference: test_model_ref("p", model),
        protocol: Protocol::OpenaiChat,
        free,
        local: false,
    };
    let pools = TierPools {
        light: vec![
            eligible("chosen", true),
            eligible("l2", true),
            eligible("l3", false),
            eligible("l4", false),
            eligible("l5", false),
        ],
        standard: vec![eligible("s1", true)],
        strong: vec![eligible("st1", true)],
    };
    let fallbacks = auto_fallback_models(
        &pools,
        &test_model_ref("p", "chosen"),
        ModelTier::Light,
        true,
    );
    assert_eq!(
        fallbacks
            .iter()
            .map(|model| model.model_id.as_str())
            .collect::<Vec<_>>(),
        vec!["l2", "l3", "l4", "l5"]
    );

    let sparse = TierPools {
        light: vec![eligible("chosen", true)],
        standard: vec![eligible("s1", true)],
        strong: vec![eligible("st1", true)],
    };
    let fallbacks = auto_fallback_models(
        &sparse,
        &test_model_ref("p", "chosen"),
        ModelTier::Light,
        true,
    );
    assert_eq!(
        fallbacks
            .iter()
            .map(|model| model.model_id.as_str())
            .collect::<Vec<_>>(),
        vec!["s1", "st1"]
    );
}

#[test]
fn breaker_map_prunes_healthy_entries_above_cap() {
    let routing = RoutingConfig {
        failures: 10,
        ..RoutingConfig::default()
    };
    let now = monotonic_now();
    let mut breakers: HashMap<(ProviderId, ModelId), Breaker> = HashMap::new();
    for index in 0..(MAX_BREAKERS + 88) {
        breakers.insert(
            (
                ProviderId::from("p"),
                ModelId::from(format!("healthy-{index}")),
            ),
            Breaker::default(),
        );
    }
    let open_key = (ProviderId::from("p"), ModelId::from("open"));
    let mut open = Breaker::default();
    failure_until_open(&mut open, &routing, now);
    breakers.insert(open_key.clone(), open);
    let degraded_key = (ProviderId::from("p"), ModelId::from("degraded"));
    let mut degraded = Breaker::default();
    degraded.failure(false, false, now, &routing);
    breakers.insert(degraded_key.clone(), degraded);
    assert!(breakers.len() > MAX_BREAKERS);

    prune_breakers(&mut breakers, now, &routing);
    assert!(breakers.len() <= MAX_BREAKERS);
    assert!(breakers.contains_key(&open_key), "breaker mở phải được giữ");
    assert!(
        breakers.contains_key(&degraded_key),
        "breaker degraded phải được giữ"
    );
    assert!(
        breakers
            .keys()
            .all(|(_, model_id)| !model_id.as_str().starts_with("healthy-")),
        "entry healthy phải bị loại khi vượt trần"
    );
}

#[test]
fn pacing_next_prunes_stale_entries_above_cap() {
    let now = monotonic_now();
    let stale = now - Duration::from_secs(7_200);
    let mut pacing: HashMap<ProviderId, tokio::time::Instant> = HashMap::new();
    for index in 0..(PACING_NEXT_CAP + 10) {
        pacing.insert(ProviderId::from(format!("p{index}")), stale);
    }
    let fresh_provider = ProviderId::from("fresh");
    pacing.insert(fresh_provider.clone(), now + Duration::from_secs(60));
    prune_pacing_next(&mut pacing, now);
    assert_eq!(pacing.len(), 1);
    assert!(pacing.contains_key(&fresh_provider));
}
