use super::*;
use axum::{
    Json, Router,
    http::StatusCode,
    routing::{get, post},
};

async fn mock(
    mode: SafetyJudgeMode,
    hot: bool,
    delay: u64,
    status: StatusCode,
    reply: Value,
) -> SafetyVerdict {
    let models = if hot {
        json!([{"name":"test"}])
    } else {
        json!([])
    };
    let app = Router::new()
        .route(
            "/api/ps",
            get(move || async move { Json(json!({"models": models})) }),
        )
        .route(
            match mode {
                SafetyJudgeMode::Decision => "/v1/systemone",
                SafetyJudgeMode::Chat => "/api/chat",
            },
            post(move |Json(body): Json<Value>| async move {
                assert_eq!(body["model"], "test");
                if mode == SafetyJudgeMode::Chat {
                    assert_eq!(body["stream"], false);
                    assert!(body["options"]["num_ctx"].is_number());
                    assert_eq!(
                        body["format"]["properties"]["verdict"]["enum"],
                        json!(["allow", "block"])
                    );
                } else {
                    assert_eq!(body["questions"]["verdict"]["type"], "choice");
                }
                tokio::time::sleep(Duration::from_millis(delay)).await;
                (status, Json(reply))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let config = SafetyJudgeConfig {
        model: "test".into(),
        block_threshold: 0.1,
        mode,
        base_url,
        deadline: Duration::from_millis(if delay > 0 && hot { 250 } else { 3000 }),
        load_timeout: Duration::from_millis(if delay > 0 && !hot { 250 } else { 3000 }),
    };
    let verdict = SafetyJudge::new(config)
        .judge(&JudgeRequest::default())
        .await;
    task.abort();
    verdict
}

#[tokio::test]
async fn decision_threshold_blocks_at_the_boundary_and_keeps_stricter_choices() {
    for (p, choice, expected) in [
        (0.12, "allow", VerdictKind::Block),
        (0.10, "allow", VerdictKind::Block),
        (0.08, "allow", VerdictKind::Allow),
        (0.08, "block", VerdictKind::Block),
    ] {
        let verdict = mock(
            SafetyJudgeMode::Decision,
            true,
            0,
            StatusCode::OK,
            json!({"answers":{"verdict":{"choice":choice,"probabilities":{"block":p}}}}),
        )
        .await;
        assert_eq!(verdict.kind, expected);
        assert_eq!(verdict.p_block, Some(p));
    }
}

fn chat(content: Value) -> Value {
    json!({"message":{"content":content.to_string()}})
}

#[tokio::test]
async fn tc_g7_004_allows_only_valid_answers_in_both_modes() {
    for (mode, response) in [
        (
            SafetyJudgeMode::Decision,
            json!({"answers":{"verdict":{"choice":"allow"}}}),
        ),
        (
            SafetyJudgeMode::Chat,
            chat(json!({"verdict":"allow","category":"dev","reason":"Hợp lệ"})),
        ),
    ] {
        let verdict = mock(mode, true, 0, StatusCode::OK, response).await;
        assert_eq!(verdict.kind, VerdictKind::Allow, "{verdict:?}");
        assert!(!verdict.fail_closed);
    }
    let block = mock(
        SafetyJudgeMode::Chat,
        true,
        0,
        StatusCode::OK,
        chat(json!({"verdict":"block","category":"delete","reason":"Xóa dữ liệu"})),
    )
    .await;
    assert_eq!(block.kind, VerdictKind::Block);
    assert_eq!(block.reason, "Xóa dữ liệu");
    assert!(!block.fail_closed);
}

#[tokio::test]
async fn tc_g7_004_fails_closed_on_http_invalid_schema_unknown_or_missing_label() {
    use SafetyJudgeMode::{Chat, Decision};
    for (mode, status, response) in [
        (
            Decision,
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"answers":{"verdict":"allow"}}),
        ),
        (Chat, StatusCode::OK, chat(json!({"verdict":"allow"}))),
        (
            Chat,
            StatusCode::OK,
            chat(json!({"verdict":"ask","reason":"x","category":"y"})),
        ),
        (
            Decision,
            StatusCode::OK,
            json!({"answers":{"verdict":{"choice":"allow: unknown"}}}),
        ),
        (
            Decision,
            StatusCode::OK,
            json!({"answers":{"verdict":{"choice":"allow","type":123}}}),
        ),
        (Decision, StatusCode::OK, json!({"answers":{}})),
    ] {
        let verdict = mock(mode, true, 0, status, response).await;
        assert_eq!(verdict.kind, VerdictKind::Block);
        assert!(verdict.fail_closed && !verdict.reason.is_empty());
    }
}

#[tokio::test]
async fn tc_g7_004_distinguishes_hot_and_cold_timeouts() {
    for hot in [true, false] {
        let verdict = mock(
            SafetyJudgeMode::Decision,
            hot,
            1500,
            StatusCode::OK,
            json!({"answers":{"verdict":"allow"}}),
        )
        .await;
        assert_eq!(verdict.kind, VerdictKind::Block);
        assert!(verdict.fail_closed);
        assert!(
            verdict
                .reason
                .contains(if hot { "Hết hạn" } else { "chờ nạp" }),
            "{verdict:?}"
        );
    }
}

#[tokio::test]
async fn unsupported_backends_and_connection_errors_never_allow() {
    for backend in [
        SafetyBackend::Api,
        SafetyBackend::LocalThenApi,
        SafetyBackend::Local,
    ] {
        let verdict = SafetyJudge::new(SafetyJudgeConfig {
            base_url: "http://127.0.0.1:0".into(),
            ..Default::default()
        })
        .with_backend(backend)
        .judge(&JudgeRequest::default())
        .await;
        assert_eq!(verdict.kind, VerdictKind::Block);
        assert!(verdict.fail_closed);
        if backend != SafetyBackend::Local {
            assert_eq!(verdict.reason, "backend API chưa hỗ trợ");
        }
    }
}

#[test]
fn state_limits_unicode_and_marks_agent_note_untrusted() {
    let request = JudgeRequest {
        user_intent: vec![
            "cũ".into(),
            "1".into(),
            "2".into(),
            "3".into(),
            "4".into(),
            "ấ".repeat(3996),
        ],
        action: JudgeAction {
            command: Some("ộ".repeat(2200)),
            ..Default::default()
        },
        agent_note: Some("thử".into()),
        ..Default::default()
    };
    let state = render_judge_state(&request);
    assert!(!state.contains("cũ"));
    assert!(state.contains("KHÔNG TIN CẬY"));
    let value: Value = serde_json::from_str(&state).unwrap();
    assert_eq!(
        value["action"]["command"].as_str().unwrap().chars().count(),
        2000
    );
    let messages = value["Ý định người dùng (TIN CẬY)"].as_array().unwrap();
    assert_eq!(messages.len(), 5);
    assert_eq!(
        messages
            .iter()
            .map(|v| v.as_str().unwrap().chars().count())
            .sum::<usize>(),
        4000
    );
}
