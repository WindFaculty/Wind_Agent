//! FW1: ngân sách ngữ cảnh khi phiên đặt [`ModelCallOptions`].

use windagent_agent_context::window::ResolvePolicy as _;
use windagent_agent_testkit as common;

use std::sync::Arc;

use common::*;
use serde_json::json;
use windagent_agent::session::{ModelCallOptions, Session};
use windagent_agent_api::context_policy::ContextPolicy;
use windagent_agent_api::item::Item;
use windagent_agent_api::{ContextProfile, ContextSettings};
use windagent_agent_context::window as context;
use windagent_agent_context::window::{
    CallBudget, OUTPUT_SAFETY_TOKENS, Thresholds, estimate_tokens_with, output_reserve,
};
use windagent_gateway::{ModelRequest, ReasoningEffort};
use windagent_session_api::{ContentBlock, SessionMode, TurnState};
use windagent_types::{ItemId, SafeU64, TurnId};

fn text(content: &str) -> Vec<ContentBlock> {
    vec![ContentBlock::Text {
        text: content.to_string(),
    }]
}

async fn run(session: &Arc<Session>, gateway: &ScriptedGateway, prompt: &str) {
    let turn = session.prompt(text(prompt), None).await.expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run");
    assert_eq!(outcome.state, TurnState::Completed);
}

fn no_env(_: &str) -> Option<String> {
    None
}

fn request_bytes(request: &ModelRequest) -> u64 {
    request.system.len() as u64 + context::projected_messages_bytes(&request.messages)
}

#[tokio::test]
async fn unset_options_keep_request_and_thresholds_unchanged() {
    let fixture = fixture(&[("note.txt", "hello\n")]);
    let (plain, _sink) = new_session(&fixture, "mock-1").await;
    let plain_gateway = ScriptedGateway::new();
    plain_gateway.push(text_reply("xong"));
    run(&plain, &plain_gateway, "chào").await;

    let other = common::fixture(&[("note.txt", "hello\n")]);
    let (session, _sink) = new_session(&other, "mock-1").await;
    session.set_model_call_options(ModelCallOptions::default());
    let gateway = ScriptedGateway::new();
    gateway.push(text_reply("xong"));
    run(&session, &gateway, "chào").await;

    let before = plain_gateway.requests().remove(0);
    let after = gateway.requests().remove(0);
    assert_eq!(after.max_output_tokens, None);
    assert_eq!(after.reasoning_effort, None);
    assert_eq!(after.messages, before.messages);
    assert_eq!(after.tools.len(), before.tools.len());
    assert_eq!(session.thresholds(), Thresholds::for_window(128_000));
    assert_eq!(session.thresholds(), plain.thresholds());
    assert_eq!(
        session.context_policy().expect("policy"),
        plain.context_policy().expect("policy")
    );
}

#[test]
fn thresholds_leave_room_for_output_across_windows() {
    for window in [32_768u64, 65_536, 131_072, 262_144] {
        for requested in [8_192u64, 32_768, 40_960] {
            for mode in [SessionMode::Normal, SessionMode::Autonomous] {
                let output = output_reserve(requested, None, window).expect("reserve");
                let budget = CallBudget {
                    output_reserve: Some(output),
                    budgeted: true,
                };
                let policy =
                    ContextPolicy::from_settings_with_budget(None, mode, window, budget, no_env);
                let thresholds = Thresholds::for_policy(window, Some(&policy));
                let label = format!("window={window} output={requested} {mode:?}");
                assert!(output <= requested, "{label}");
                assert!(
                    thresholds.hard + output + OUTPUT_SAFETY_TOKENS <= window,
                    "{label} {thresholds:?}"
                );
                assert!(thresholds.prepare < thresholds.compact, "{label}");
                assert!(thresholds.compact <= thresholds.hard, "{label}");
                assert!(thresholds.hard > 0, "{label}");
            }
        }
    }
}

#[test]
fn reference_numbers_and_clamps() {
    let thresholds = Thresholds::for_output(131_072, 32_768, None, None, None);
    assert_eq!(thresholds.hard, 94_208);
    assert_eq!(thresholds.compact, 94_208 * 85 / 100);
    assert_eq!(thresholds.prepare, 94_208 * 60 / 100);
    // Trần catalog thắng yêu cầu; đầu ra quá lớn bị hạ còn nửa phần còn lại.
    assert_eq!(output_reserve(40_000, Some(16_000), 131_072), Some(16_000));
    assert_eq!(
        output_reserve(40_000, None, 32_768),
        Some((32_768 - 4_096) / 2)
    );
    // Cửa sổ quá nhỏ: không giữ chỗ, không underflow.
    assert_eq!(output_reserve(40_000, None, 4_096), None);
    let tiny = Thresholds::for_output(1_000, 40_000, None, None, None);
    assert_eq!((tiny.prepare, tiny.compact, tiny.hard), (0, 0, 0));
}

#[test]
fn explicit_settings_and_env_still_win() {
    let settings = ContextSettings {
        compact: Some(SafeU64::saturating(200_000)),
        prepare: Some(SafeU64::saturating(10_000)),
        profile: ContextProfile::Autonomous,
        ..ContextSettings::default()
    };
    let budget = CallBudget {
        output_reserve: Some(32_768),
        budgeted: true,
    };
    let policy = ContextPolicy::from_settings_with_budget(
        Some(&settings),
        SessionMode::Autonomous,
        131_072,
        budget,
        no_env,
    );
    let thresholds = Thresholds::for_policy(131_072, Some(&policy));
    assert_eq!(thresholds.prepare, 10_000);
    // Ghi đè tường minh vẫn bị kẹp dưới ngưỡng cứng.
    assert_eq!(thresholds.compact, 94_208);
    assert!(policy.collapse_write_arguments);
    assert!(policy.dedupe_unchanged_reads);
    assert!(policy.summary_tail_only);
    assert!(policy.no_progress_detector);
    assert!(!policy.reasoning_from_l1);

    let policy = ContextPolicy::from_settings_with_budget(
        None,
        SessionMode::Autonomous,
        131_072,
        budget,
        |name| (name == context::CONTEXT_NO_PROGRESS_DETECTOR_ENV).then(|| "0".to_string()),
    );
    assert!(!policy.no_progress_detector);
    assert!(policy.summary_tail_only);
}

#[tokio::test]
async fn request_carries_effort_and_output_and_cap_lowers_the_window() {
    let fixture = fixture(&[("note.txt", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    session.set_context_window(262_144);
    session.set_model_call_options(ModelCallOptions {
        reasoning_effort: Some(ReasoningEffort::Medium),
        max_output_tokens: Some(32_768),
        context_window_cap: Some(131_072),
    });
    assert_eq!(session.effective_context_window(), 131_072);
    assert_eq!(session.thresholds().hard, 94_208);
    let gateway = ScriptedGateway::new();
    gateway.push(text_reply("xong"));
    run(&session, &gateway, "chào").await;
    let request = gateway.requests().remove(0);
    assert_eq!(request.max_output_tokens, Some(32_768));
    assert_eq!(request.reasoning_effort, Some(ReasoningEffort::Medium));
}

#[tokio::test]
async fn long_session_compacts_before_the_hard_limit() {
    let fixture = fixture(&[("note.txt", "hello\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    session.set_context_window(32_768);
    session.set_model_call_options(ModelCallOptions {
        max_output_tokens: Some(8_000),
        ..ModelCallOptions::default()
    });
    let thresholds = session.thresholds();
    assert_eq!(thresholds.hard, 32_768 - 8_000 - 4_096);

    let gateway = ScriptedGateway::new();
    // Lượt đầu: provider báo đầu vào đã vượt ngưỡng nén nhưng chưa vượt cứng.
    let mut first = vec![ok(usage(thresholds.compact + 200, 10))];
    first.extend(text_reply("một"));
    gateway.push(first);
    run(&session, &gateway, "việc thứ nhất").await;
    assert!(session.compaction().expect("compaction").is_none());

    gateway.push(text_reply("TÓM TẮT: hai lượt"));
    gateway.push(text_reply("hai"));
    run(&session, &gateway, "việc thứ hai").await;
    assert!(session.compaction().expect("compaction").is_some());
    let requests = gateway.requests();
    assert_eq!(requests.len(), 3);
    assert!(requests[1].tools.is_empty(), "request thứ hai là tóm tắt");
    assert!(
        requests
            .iter()
            .all(|request| request.max_output_tokens == Some(8_000))
    );
}

#[tokio::test]
async fn summary_request_fits_the_effective_window() {
    let big = "dòng dữ liệu rất dài\n".repeat(600);
    let fixture = fixture(&[("big.txt", big.as_str())]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    for index in 0..8 {
        gateway.push(tool_calls(&[("read_file", json!({"path": "big.txt"}))]));
        gateway.push(text_reply("đã đọc"));
        run(&session, &gateway, &format!("đọc lần {index}")).await;
    }
    session.set_context_window(16_384);
    session.set_model_call_options(ModelCallOptions {
        max_output_tokens: Some(4_000),
        context_window_cap: Some(16_384),
        ..ModelCallOptions::default()
    });
    let hard = session.thresholds().hard;
    let calls = gateway.call_count();
    gateway.push(text_reply("tóm tắt"));
    session
        .prepare_summary_now(
            Arc::new(gateway.clone()),
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .expect("prepare")
        .expect("prepared");
    let summary = gateway.requests().remove(calls);
    assert_eq!(summary.max_output_tokens, Some(4_000));
    let tokens = estimate_tokens_with(request_bytes(&summary), true);
    assert!(tokens <= hard, "tokens={tokens} hard={hard}");
}

#[tokio::test]
async fn both_reference_configurations_use_output_budget_and_dense_estimate() {
    // Flint dùng đủ 262.144 (không cap); model nhỏ hơn giữ 131.072 (có cap).
    for (window, cap, hard) in [
        (262_144u64, None, 225_280u64),
        (262_144, Some(131_072), 94_208),
    ] {
        for mode in [SessionMode::Normal, SessionMode::Autonomous] {
            let fixture = fixture(&[("note.txt", "hello\n")]);
            let (session, _sink) = new_session(&fixture, "mock-1").await;
            session
                .set_mode(mode, windagent_session_api::ModeSource::User)
                .await
                .expect("mode");
            session.set_context_window(window);
            session.set_model_call_options(ModelCallOptions {
                max_output_tokens: Some(32_768),
                context_window_cap: cap,
                ..ModelCallOptions::default()
            });
            let thresholds = session.thresholds();
            assert_eq!(thresholds.hard, hard, "{cap:?} {mode:?}");
            assert_eq!(thresholds.compact, hard * 85 / 100);
            assert_eq!(thresholds.prepare, hard * 60 / 100);
            let policy = session.context_policy().expect("policy");
            assert!(policy.dense_estimate);
            assert!(policy.collapse_write_arguments);
            assert!(policy.dedupe_unchanged_reads);
            assert!(policy.summary_tail_only);
            assert!(policy.no_progress_detector);
        }
    }
}

/// Phiên có lịch sử nhưng provider chưa báo usage: ước lượng thuần item còn
/// dưới ngưỡng nén, cộng system + tool specs thì vượt.
#[tokio::test]
async fn overhead_triggers_compaction_before_the_call_only_when_budgeted() {
    for budgeted in [true, false] {
        let fixture = fixture(&[("note.txt", "hello\n")]);
        let (session, _sink) = new_session(&fixture, "mock-1").await;
        session.set_context_window(32_768);
        let gateway = ScriptedGateway::new();
        gateway.push(text_reply(&"a".repeat(18_000)));
        run(&session, &gateway, "một").await;
        gateway.push(text_reply(&"b".repeat(9_000)));
        run(&session, &gateway, "tiếp").await;
        assert!(session.compaction().expect("compaction").is_none());

        if budgeted {
            session.set_model_call_options(ModelCallOptions {
                max_output_tokens: Some(8_000),
                ..ModelCallOptions::default()
            });
        }
        let thresholds = session.thresholds();
        assert!(session.estimated_tokens().expect("tokens") < thresholds.compact);
        if budgeted {
            gateway.push(text_reply("tóm tắt"));
        }
        gateway.push(text_reply("ba"));
        run(&session, &gateway, "tiếp nữa").await;
        assert_eq!(
            session.compaction().expect("compaction").is_some(),
            budgeted,
            "budgeted={budgeted}"
        );
        if budgeted {
            let requests = gateway.requests();
            assert_eq!(requests.len(), 4);
            assert!(
                requests[2].tools.is_empty(),
                "nén trước lần gọi của lượt ba"
            );
            let last = &requests[3];
            let tools = context::tool_specs_bytes(&last.tools);
            let tokens = estimate_tokens_with(request_bytes(last) + tools, true);
            assert!(tokens <= thresholds.hard, "tokens={tokens} {thresholds:?}");
        }
    }
}

#[test]
fn compaction_tail_uses_the_dense_ratio() {
    let items: Vec<(u64, Item)> = (1..=20u64)
        .map(|seq| {
            (
                seq,
                Item::UserMessage {
                    item_id: ItemId::from(format!("item-{seq}")),
                    turn_id: TurnId::from(format!("turn-{seq}")),
                    content: text(&"a".repeat(3_500)),
                    system: false,
                },
            )
        })
        .collect();
    // Trần đuôi 5.000 token: 5 mục ở 3,5 byte/token, 4 mục ở 2,89.
    let sparse = context::plan_compaction(&items, 0, None, 5_000).expect("plan");
    let dense = context::plan_compaction_with(&items, 0, None, 5_000, true).expect("plan");
    assert!(dense.covers_until_seq > sparse.covers_until_seq);
}

#[tokio::test]
async fn internal_child_inherits_limits_and_effort_only_for_the_same_model() {
    let fixture = fixture(&[("note.txt", "hello\n")]);
    let (parent, _sink) = new_session(&fixture, "mock-1").await;
    parent.set_model_call_options(ModelCallOptions {
        reasoning_effort: Some(ReasoningEffort::High),
        max_output_tokens: Some(32_768),
        context_window_cap: Some(131_072),
    });
    for (model, effort) in [("mock-1", Some(ReasoningEffort::High)), ("mock-2", None)] {
        let other = common::fixture(&[("note.txt", "hello\n")]);
        let (child, _sink) = new_session(&other, model).await;
        parent.inherit_call_options_to(&child).expect("inherit");
        let options = child.model_call_options();
        assert_eq!(options.reasoning_effort, effort, "{model}");
        assert_eq!(options.max_output_tokens, Some(32_768));
        assert_eq!(options.context_window_cap, Some(131_072));
    }

    let plain = common::fixture(&[("note.txt", "hello\n")]);
    let (plain, _sink) = new_session(&plain, "mock-1").await;
    let other = common::fixture(&[("note.txt", "hello\n")]);
    let (child, _sink) = new_session(&other, "mock-1").await;
    plain.inherit_call_options_to(&child).expect("inherit");
    assert_eq!(child.model_call_options(), ModelCallOptions::default());
}
