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

#[test]
fn gateway_policy_validated_clamps_zero_cooldowns_and_preserves_zero_opt_outs() {
    let raw = GatewayPolicy {
        auth_quarantine_cooldown: Duration::ZERO,
        quota_quarantine_cooldown: Duration::ZERO,
        max_derived_candidates: 0,
        all_blocked_wait: Duration::ZERO,
        adaptive_pacing: false,
        pacing_interval: Duration::ZERO,
        max_inflight_per_provider: 0,
        quality_guard: false,
    };
    let clamped = raw.validated();
    assert_eq!(clamped.auth_quarantine_cooldown, Duration::from_millis(1));
    assert_eq!(clamped.quota_quarantine_cooldown, Duration::from_millis(1));
    assert_eq!(clamped.max_derived_candidates, 1);
    assert_eq!(clamped.all_blocked_wait, Duration::ZERO);
    assert!(!clamped.adaptive_pacing);
    assert_eq!(clamped.pacing_interval, Duration::ZERO);
    assert_eq!(clamped.max_inflight_per_provider, 0);
    assert!(!clamped.quality_guard);
}

#[test]
fn routing_config_from_settings_clamps_zero_breaker_fields() {
    let default_cfg = RoutingConfig::from_settings(None);
    assert!(default_cfg.free_first);
    assert_eq!(default_cfg.failures, DEFAULT_BREAKER_FAILURES);
    assert_eq!(default_cfg.window, DEFAULT_BREAKER_WINDOW);
    assert_eq!(default_cfg.cooldown, DEFAULT_BREAKER_COOLDOWN);

    let custom = RoutingConfig::from_settings(Some(RoutingSettings {
        free_first: false,
        fallback_chain: vec![test_model_ref("p1", "m1")],
        breaker: windagent_protocol::v3::BreakerSettings {
            failures: SafeU64::new(0),
            window_s: SafeU64::new(0),
            cooldown_s: SafeU64::new(0),
        },
        policy: None,
    }));
    assert!(!custom.free_first);
    assert_eq!(custom.failures, 1);
    assert_eq!(custom.window, Duration::from_secs(1));
    assert_eq!(custom.cooldown, Duration::from_secs(1));
    assert_eq!(custom.fallback_chain.len(), 1);
}

#[test]
fn breaker_window_expiry_prevents_opening_on_sparse_failures() {
    let routing = RoutingConfig {
        failures: 3,
        window: Duration::from_secs(10),
        cooldown: Duration::from_secs(30),
        ..RoutingConfig::default()
    };
    let t0 = monotonic_now();
    let mut breaker = Breaker::default();
    assert!(!breaker.failure(false, false, t0, &routing));
    assert!(!breaker.failure(false, false, t0 + Duration::from_secs(2), &routing));
    // Past the 10s window: previous two failures expire.
    assert!(!breaker.failure(false, false, t0 + Duration::from_secs(15), &routing));
    assert!(matches!(
        breaker.acquire(t0 + Duration::from_secs(15), &routing),
        Permit::Call
    ));
}

#[test]
fn breaker_success_resets_open_degraded_and_timeout_streak() {
    let routing = RoutingConfig::default();
    let t0 = monotonic_now();
    let mut breaker = Breaker::default();
    failure_until_open(&mut breaker, &routing, t0);
    let after_cooldown = t0 + routing.cooldown + Duration::from_secs(1);
    assert!(matches!(
        breaker.acquire(after_cooldown, &routing),
        Permit::Probe
    ));
    breaker.success(true, after_cooldown, &routing);
    assert_eq!(
        breaker
            .health(after_cooldown, 2_000, &routing)
            .map(|h| h.state),
        Some(HealthState::Healthy)
    );
    assert!(breaker.open_remaining(after_cooldown).is_none());
    assert!(matches!(
        breaker.acquire(after_cooldown, &routing),
        Permit::Call
    ));
}

#[test]
fn breaker_neutral_releases_probe_without_opening() {
    let routing = RoutingConfig::default();
    let t0 = monotonic_now();
    let mut breaker = Breaker::default();
    failure_until_open(&mut breaker, &routing, t0);
    let later = t0 + routing.cooldown + Duration::from_secs(1);
    assert!(matches!(breaker.acquire(later, &routing), Permit::Probe));
    // Second concurrent caller blocked while probe is in flight.
    assert!(matches!(breaker.acquire(later, &routing), Permit::Open(_)));
    breaker.neutral(true);
    // After neutral release, another probe may proceed.
    assert!(matches!(breaker.acquire(later, &routing), Permit::Probe));
}

#[test]
fn breaker_probe_failure_reopens_immediately() {
    let routing = RoutingConfig::default();
    let t0 = monotonic_now();
    let mut breaker = Breaker::default();
    failure_until_open(&mut breaker, &routing, t0);
    let later = t0 + routing.cooldown + Duration::from_secs(1);
    assert!(matches!(breaker.acquire(later, &routing), Permit::Probe));
    assert!(breaker.failure(false, true, later, &routing));
    assert!(breaker.open_remaining(later).is_some());
    assert!(matches!(breaker.acquire(later, &routing), Permit::Open(_)));
}

#[test]
fn breaker_force_open_and_open_remaining_transitions() {
    let t0 = monotonic_now();
    let mut breaker = Breaker::default();
    breaker.force_open(t0, Duration::from_secs(45));
    assert_eq!(breaker.open_remaining(t0), Some(Duration::from_secs(45)));
    assert_eq!(
        breaker.open_remaining(t0 + Duration::from_secs(20)),
        Some(Duration::from_secs(25))
    );
    assert_eq!(breaker.open_remaining(t0 + Duration::from_secs(45)), None);
    assert_eq!(breaker.open_remaining(t0 + Duration::from_secs(60)), None);
}

#[test]
fn breaker_diagnostic_reports_healthy_degraded_open_and_half_open() {
    let routing = RoutingConfig::default();
    let t0 = monotonic_now();
    let mut breaker = Breaker::default();
    let (state, failures, retry) = breaker.diagnostic(t0, &routing);
    assert_eq!(state, "healthy");
    assert_eq!(failures, 0);
    assert_eq!(retry, None);

    breaker.failure(false, false, t0, &routing);
    let (state, failures, retry) = breaker.diagnostic(t0, &routing);
    assert_eq!(state, "degraded");
    assert_eq!(failures, 1);
    assert_eq!(retry, None);

    failure_until_open(&mut breaker, &routing, t0);
    let (state, _, retry) = breaker.diagnostic(t0, &routing);
    assert_eq!(state, "open");
    assert!(retry.is_some_and(|ms| ms > 0));

    let later = t0 + routing.cooldown + Duration::from_secs(1);
    let (state, _, retry) = breaker.diagnostic(later, &routing);
    assert_eq!(state, "healthy");
    assert_eq!(retry, None);
}

#[test]
fn breaker_prune_keeps_all_entries_when_every_entry_is_open() {
    let routing = RoutingConfig::default();
    let now = monotonic_now();
    let mut breakers = HashMap::new();
    for i in 0..(MAX_BREAKERS + 5) {
        let mut b = Breaker::default();
        b.force_open(now, Duration::from_secs(60));
        breakers.insert((ProviderId::from("p"), ModelId::from(format!("m{i}"))), b);
    }
    prune_breakers(&mut breakers, now, &routing);
    assert_eq!(breakers.len(), MAX_BREAKERS + 5);
}

#[test]
fn pacing_next_under_cap_keeps_even_old_entries() {
    let now = monotonic_now();
    let mut pacing = HashMap::new();
    pacing.insert(ProviderId::from("p1"), now - Duration::from_secs(10_000));
    prune_pacing_next(&mut pacing, now);
    assert_eq!(pacing.len(), 1);
}

#[test]
fn interleave_by_provider_handles_empty_and_single_provider() {
    assert!(interleave_by_provider(&[]).is_empty());

    let single = vec![
        test_model_ref("p1", "a"),
        test_model_ref("p1", "b"),
        test_model_ref("p1", "c"),
    ];
    let groups = vec![(ProviderId::from("p1"), single.clone())];
    let out = interleave_by_provider(&groups);
    assert_eq!(out, single);
}

#[test]
fn interleave_by_provider_handles_uneven_provider_buckets() {
    let groups = vec![
        (
            ProviderId::from("a"),
            vec![
                test_model_ref("a", "a1"),
                test_model_ref("a", "a2"),
                test_model_ref("a", "a3"),
            ],
        ),
        (ProviderId::from("b"), vec![test_model_ref("b", "b1")]),
        (
            ProviderId::from("c"),
            vec![test_model_ref("c", "c1"), test_model_ref("c", "c2")],
        ),
    ];
    let out = interleave_by_provider(&groups);
    let labels: Vec<String> = out
        .iter()
        .map(|m| format!("{}/{}", m.provider_id.as_str(), m.model_id.as_str()))
        .collect();
    assert_eq!(labels, vec!["a/a1", "b/b1", "c/c1", "a/a2", "c/c2", "a/a3"]);
}

#[test]
fn auto_fallback_models_respects_free_first_false_and_strong_tier() {
    let eligible = |model: &str, free: bool| EligibleModel {
        reference: test_model_ref("p", model),
        protocol: Protocol::OpenaiChat,
        free,
        local: false,
    };
    let pools = TierPools {
        light: vec![eligible("l1", true)],
        standard: vec![
            eligible("paid-1", false),
            eligible("free-1", true),
            eligible("chosen", false),
        ],
        strong: vec![eligible("st-chosen", false), eligible("st-2", false)],
    };
    let std_no_free_first = auto_fallback_models(
        &pools,
        &test_model_ref("p", "chosen"),
        ModelTier::Standard,
        false,
    );
    assert_eq!(
        std_no_free_first
            .iter()
            .map(|m| m.model_id.as_str())
            .collect::<Vec<_>>(),
        vec!["paid-1", "free-1"]
    );
    let strong_fallbacks = auto_fallback_models(
        &pools,
        &test_model_ref("p", "st-chosen"),
        ModelTier::Strong,
        true,
    );
    assert_eq!(
        strong_fallbacks
            .iter()
            .map(|m| m.model_id.as_str())
            .collect::<Vec<_>>(),
        vec!["st-2"]
    );
}

#[test]
fn auto_fallback_models_returns_empty_for_empty_pools() {
    let pools = TierPools::default();
    let out = auto_fallback_models(&pools, &test_model_ref("p", "x"), ModelTier::Light, true);
    assert!(out.is_empty());
}

#[test]
fn quality_downgrade_reroute_event_does_not_block_failover() {
    let reference = test_model_ref("p", "m");
    let event = ModelEvent::Rerouted {
        from: reference.clone(),
        to: reference,
        cause: RerouteCause::QualityDowngrade,
    };
    assert!(!event_blocks_failover(&event));
}

#[test]
fn retry_delay_respects_retry_after_and_schedule() {
    assert_eq!(
        retry_delay(
            &GatewayError::RateLimited {
                retry_after: Duration::from_secs(17),
            },
            1
        ),
        Duration::from_secs(17)
    );
    assert_eq!(
        retry_delay(
            &GatewayError::Overloaded {
                retry_after: Some(Duration::from_secs(9)),
            },
            1
        ),
        Duration::from_secs(9)
    );
    assert_eq!(
        retry_delay(&GatewayError::Timeout, 1),
        Duration::from_secs(5)
    );
    assert_eq!(
        retry_delay(&GatewayError::Timeout, 2),
        Duration::from_secs(15)
    );
    assert_eq!(
        retry_delay(&GatewayError::Timeout, 99),
        Duration::from_secs(45)
    );
}

#[test]
fn retry_delay_with_budget_clamps_to_cap_and_handles_large_attempt() {
    let cap = Duration::from_secs(30);
    let base = Duration::from_secs(2);
    for attempt in [1, 2, 5, 20, 100] {
        let delay = retry_delay_with_budget(&GatewayError::Timeout, attempt, base, cap);
        assert!(delay <= cap, "attempt {attempt}: {delay:?} > {cap:?}");
    }
    let rl = retry_delay_with_budget(
        &GatewayError::RateLimited {
            retry_after: Duration::from_secs(120),
        },
        1,
        base,
        cap,
    );
    assert_eq!(rl, Duration::from_secs(120));
}

#[test]
fn exponential_full_jitter_zero_base_or_cap_returns_zero() {
    assert_eq!(
        exponential_full_jitter(Duration::ZERO, Duration::from_secs(10), 1),
        Duration::ZERO
    );
    assert_eq!(
        exponential_full_jitter(Duration::from_secs(5), Duration::ZERO, 1),
        Duration::ZERO
    );
}

#[test]
fn usage_accumulator_tracks_usage_and_ignores_empty_text() {
    let mut acc = UsageAccumulator::default();
    assert!(!acc.seen);
    acc.observe(&ModelEvent::TextDelta(String::new()));
    assert!(!acc.seen);
    acc.observe(&ModelEvent::Usage(Usage {
        input: 120,
        output: 45,
        reasoning: None,
        cache_read: Some(10),
        cache_write: Some(5),
    }));
    assert!(acc.seen);
    assert_eq!(acc.usage.input, 120);
    assert_eq!(acc.usage.output, 45);
    assert_eq!(acc.usage.cache_read, Some(10));
    assert_eq!(acc.usage.cache_write, Some(5));
}

#[test]
fn estimate_input_tokens_is_nonzero_and_scales_with_content() {
    let short_req = ModelRequest {
        call_id: CallId::new("c1"),
        model: test_model_ref("p", "m"),
        system: "sys".to_string(),
        messages: vec![crate::types::Message {
            role: Role::User,
            parts: vec![Part::Text("hi".to_string())],
        }],
        tools: Vec::new(),
        tool_choice: crate::types::ToolChoice::Auto,
        max_output_tokens: Some(16),
        temperature: None,
        reasoning_effort: None,
        stop: Vec::new(),
        background: false,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    };
    let mut long_req = short_req.clone();
    long_req.messages[0].parts = vec![Part::Text("hello world ".repeat(400))];
    let short_est = estimate_input_tokens(&short_req);
    let long_est = estimate_input_tokens(&long_req);
    assert!(short_est > 0);
    assert!(long_est > short_est * 10);
}

#[test]
fn fnv1a_128_is_deterministic_and_distinct() {
    assert_eq!(fnv1a_128(b"session-a"), fnv1a_128(b"session-a"));
    assert_ne!(fnv1a_128(b"session-a"), fnv1a_128(b"session-b"));
    assert_ne!(fnv1a_128(b""), fnv1a_128(b"a"));
}

#[test]
fn is_protocol_unsupported_error_detects_endpoint_mismatches_only() {
    for status in [404, 405, 501] {
        assert!(is_protocol_unsupported_error(&GatewayError::Client {
            status,
            body: String::new(),
        }));
    }
    assert!(is_protocol_unsupported_error(&GatewayError::Client {
        status: 400,
        body: "Please use /v1/responses instead".to_string(),
    }));
    assert!(!is_protocol_unsupported_error(&GatewayError::Client {
        status: 400,
        body: "invalid temperature parameter".to_string(),
    }));
    assert!(!is_protocol_unsupported_error(&GatewayError::Server {
        status: 500,
    }));
}

#[test]
fn normalize_ollama_error_maps_500_to_overloaded_only_for_ollama() {
    let ollama_500 =
        normalize_ollama_error_for_protocol(Protocol::Ollama, GatewayError::Server { status: 500 });
    assert!(matches!(
        ollama_500,
        GatewayError::Overloaded { retry_after: None }
    ));
    let chat_500 = normalize_ollama_error_for_protocol(
        Protocol::OpenaiChat,
        GatewayError::Server { status: 500 },
    );
    assert!(matches!(chat_500, GatewayError::Server { status: 500 }));
}

#[test]
fn derived_catalog_index_excludes_codex_and_keyless_and_indexes_same_model_id() {
    let entry = |provider: &str, model: &str, free: bool, has_key: bool| ModelCatalogEntry {
        provider_id: ProviderId::from(provider),
        model_id: ModelId::from(model),
        display_name: model.to_string(),
        protocol: Protocol::OpenaiChat,
        context_window: Some(128_000),
        max_output_tokens: Some(4096),
        supports_tools: true,
        supports_reasoning: false,
        free,
        local: false,
        has_key,
        price: None,
        health: None,
        vram_mib: None,
        rate_limit: None,
    };
    let index = DerivedCatalogIndex::build(
        7,
        3,
        vec![
            entry(CODEX_PROVIDER_ID, "codex-model", true, true),
            entry("nokey", "m-shared", true, false),
            entry("prov-a", "m-shared", true, true),
            entry("prov-b", "m-shared", true, true),
            entry("prov-b", "m-paid", false, true),
        ],
    );
    assert_eq!(index.version, 7);
    assert_eq!(index.epoch, 3);
    let shared = index
        .same_model_by_id
        .get(&ModelId::from("m-shared"))
        .expect("shared model indexed");
    assert_eq!(shared.len(), 2);
    assert_eq!(index.free_by_provider.len(), 2);
    assert_eq!(index.paid_with_key.len(), 1);
    assert_eq!(index.paid_with_key[0].model_id.as_str(), "m-paid");
    assert!(
        !index
            .same_model_by_id
            .contains_key(&ModelId::from("codex-model"))
    );
}

#[test]
fn elapsed_ms_converts_duration_safely() {
    assert_eq!(elapsed_ms(Duration::ZERO), 0);
    assert_eq!(elapsed_ms(Duration::from_millis(1_234)), 1_234);
    assert_eq!(elapsed_ms(Duration::from_secs(5)), 5_000);
}

#[test]
fn call_context_can_failover_after_error_blocks_once_content_emitted() {
    let (tx, _rx) = mpsc::unbounded_channel();
    let cancel = CancellationToken::new();
    let mut ctx = CallContext {
        sender: &tx,
        cancel: &cancel,
        meta: CallMeta::default(),
        attempt_seq: 0,
        usage: UsageAccumulator::default(),
        first_byte_ms: None,
        rate_limit_sample: None,
        emitted_text_tool_or_finish: false,
        started: Instant::now(),
        budget_started: monotonic_now(),
    };
    assert!(ctx.can_failover_after_error(&GatewayError::Overloaded { retry_after: None }));
    assert!(ctx.can_failover_after_error(&GatewayError::Auth));
    assert!(ctx.can_failover_after_error(&GatewayError::AccountQuota { status: 403 }));
    assert!(!ctx.can_failover_after_error(&GatewayError::Cancelled));
    assert!(!ctx.can_failover_after_error(&GatewayError::Client {
        status: 400,
        body: "context length exceeded".to_string(),
    }));
    ctx.emitted_text_tool_or_finish = true;
    assert!(!ctx.can_failover_after_error(&GatewayError::Overloaded { retry_after: None }));
}

#[test]
fn derived_candidate_limit_scales_between_eight_and_policy_max() {
    let one = vec![test_model_ref("a", "1"), test_model_ref("a", "2")];
    assert_eq!(derived_candidate_limit(&one, 20), 8);
    let four = vec![
        test_model_ref("a", "1"),
        test_model_ref("b", "1"),
        test_model_ref("c", "1"),
        test_model_ref("d", "1"),
    ];
    assert_eq!(derived_candidate_limit(&four, 20), 20);
    assert_eq!(derived_candidate_limit(&four, 4), 4);
}

#[test]
fn opencode_session_id_format_is_stable_and_prefixed() {
    let req = ModelRequest {
        call_id: CallId::new("c1"),
        model: test_model_ref("p", "m"),
        system: String::new(),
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
    let meta_a = CallMeta {
        session_id: Some(SessionId::new("sess-123")),
        ..CallMeta::default()
    };
    let meta_b = CallMeta {
        session_id: Some(SessionId::new("sess-456")),
        ..CallMeta::default()
    };
    let id1 = opencode_session_id(&meta_a, &req);
    let id2 = opencode_session_id(&meta_a, &req);
    let id3 = opencode_session_id(&meta_b, &req);
    assert_eq!(id1, id2);
    assert_ne!(id1, id3);
    assert!(!id1.is_empty());
}

fn gateway_with_user_models(
    tag: &str,
    models: serde_json::Value,
) -> (crate::Gateway, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("windagent-gateway-{tag}-{}", std::process::id()));
    let catalog_dir = dir.join("catalog");
    std::fs::create_dir_all(&catalog_dir).expect("catalog dir");
    let path = catalog_dir.join("models.user.json");
    std::fs::write(
        &path,
        serde_json::json!({ "providers": [], "models": models }).to_string(),
    )
    .expect("write catalog");
    let gateway = crate::Gateway::new(
        GatewayConfig::new(&path, windagent_protocol::Profile::Dev),
        Arc::new(crate::MemoryCredentials::new()),
        Arc::new(crate::NoopUsageSink),
    )
    .expect("gateway");
    (gateway, dir)
}

#[tokio::test]
async fn list_now_keeps_codex_rows_while_a_sign_in_check_is_running() {
    let (gateway, dir) = gateway_with_user_models(
        "codex-cache",
        serde_json::json!([{
            "provider_id": "openai-codex",
            "model_id": "codex-test",
            "display_name": "Codex Test",
        }]),
    );
    *gateway.inner.codex_connected.write().expect("codex cache") = Some(true);
    // A fresh check holds the status lock for as long as the CLI answers.
    let guard = gateway.inner.codex_status.lock().await;
    assert_eq!(gateway.codex_status_cached(), Some(true));
    assert!(
        gateway
            .list_now()
            .iter()
            .any(|entry| entry.provider_id.as_str() == "openai-codex"
                && entry.model_id.as_str() == "codex-test"),
        "cached Codex rows stay while the check is in flight"
    );
    drop(guard);
    *gateway.inner.codex_connected.write().expect("codex cache") = Some(false);
    assert!(
        !gateway
            .list_now()
            .iter()
            .any(|entry| entry.provider_id.as_str() == "openai-codex"),
        "a signed-out answer hides Codex rows at once"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn an_openrouter_decision_model_is_not_off_for_not_chatting() {
    let (gateway, dir) = gateway_with_user_models(
        "decision-kind",
        serde_json::json!([
            {
                "provider_id": "openrouter",
                "model_id": "llama-guard:free",
                "display_name": "Llama Guard",
                "supports_tools": false,
            },
            {
                "provider_id": "openrouter",
                "model_id": "paid-judge",
                "display_name": "Paid Judge",
                "price": { "input_usd_per_mtok": "1", "output_usd_per_mtok": "2" },
            },
        ]),
    );
    gateway.configure_model_selection(&[], &[]);
    let free = windagent_protocol::v3::DecisionBackendRef {
        backend: windagent_protocol::v3::DecisionBackend::Openrouter,
        model: "llama-guard:free".to_string(),
    };
    let paid = windagent_protocol::v3::DecisionBackendRef {
        backend: windagent_protocol::v3::DecisionBackend::Openrouter,
        model: "paid-judge".to_string(),
    };
    assert!(
        !gateway.inner.decision_disabled(&free),
        "a free non-chat decision model chosen by the owner stays on"
    );
    assert!(
        gateway.inner.decision_disabled(&paid),
        "a paid decision model is off until opted in"
    );
    let paid_ref = windagent_protocol::v3::ModelRef {
        provider_id: windagent_protocol::v3::ProviderId::from("openrouter"),
        model_id: windagent_protocol::v3::ModelId::from("paid-judge"),
    };
    gateway.configure_model_selection(&[], std::slice::from_ref(&paid_ref));
    assert!(!gateway.inner.decision_disabled(&paid));
    gateway.configure_model_selection(std::slice::from_ref(&paid_ref), &[]);
    assert!(
        gateway.inner.decision_disabled(&paid),
        "switched off by hand"
    );
    let _ = std::fs::remove_dir_all(dir);
}
