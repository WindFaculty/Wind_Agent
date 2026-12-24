use windagent_agent_testkit as common;

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::{
    Router,
    extract::Query,
    response::Html,
    routing::{get, post},
};
use common::*;
use serde::Deserialize;
use serde_json::{Value, json};
use tempfile::tempdir;
use tokio::sync::Notify;
use windagent_browser::StoreFrameStore;
use windagent_browser::{BrowserManager, BrowserUpdateSink, LaunchOptions, SnapEntry};
use windagent_desktop_api::{BrowserRunState, BrowserSettings, BrowserUpdate};
use windagent_disk::Sha256Hex;
use windagent_gateway::decision::DecisionFuture;
use windagent_gateway::{
    DecisionAnswer, DecisionClient, DecisionError, DecisionQuestion, DecisionRequest,
    DecisionResult, Gateway, GatewayConfig, MemoryCredentials, NoopUsageSink,
};
use windagent_gateway_api::DecisionBackend;
use windagent_platform::edge::find_edge;
use windagent_policy_api::PermissionDecision;
use windagent_session_api::{ContentBlock, SessionUpdate, ToolKind, TurnState};
use windagent_tools_web::browser_agent::{
    DECISION_SNAPSHOT_CHARS, MAX_TARGET_CRITERIA, OLLAMA_MAX_TARGET_CRITERIA,
    filter_target_criteria,
};
use windagent_types::Profile;
use windagent_types::{RequestId, SafeU64};

type MockDecisionFn = Box<
    dyn FnOnce(
            &DecisionRequest,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<DecisionResult, DecisionError>> + Send>,
        > + Send,
>;

#[derive(Clone, Default)]
struct MockDecisionClient {
    backend: Option<DecisionBackend>,
    steps: Arc<Mutex<VecDeque<MockDecisionFn>>>,
    requests: Arc<Mutex<Vec<DecisionRequest>>>,
}

impl MockDecisionClient {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn push_sync<F>(&self, f: F)
    where
        F: FnOnce(&DecisionRequest) -> Result<DecisionResult, DecisionError> + Send + 'static,
    {
        self.steps
            .lock()
            .expect("steps")
            .push_back(Box::new(move |req| {
                let res = f(req);
                Box::pin(std::future::ready(res))
            }));
    }

    fn push_async<F, Fut>(&self, f: F)
    where
        F: FnOnce(DecisionRequest) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<DecisionResult, DecisionError>> + Send + 'static,
    {
        self.steps
            .lock()
            .expect("steps")
            .push_back(Box::new(move |req| {
                let owned = req.clone();
                Box::pin(f(owned))
            }));
    }

    fn requests(&self) -> Vec<DecisionRequest> {
        self.requests.lock().expect("requests").clone()
    }

    fn clear_requests(&self) {
        self.requests.lock().expect("requests").clear();
    }
}

impl DecisionClient for MockDecisionClient {
    fn backend(&self) -> DecisionBackend {
        self.backend.unwrap_or(DecisionBackend::Gemini)
    }

    fn model(&self) -> &str {
        "mock-decision-1"
    }

    fn decide<'a>(&'a self, request: &'a DecisionRequest) -> DecisionFuture<'a> {
        self.requests
            .lock()
            .expect("requests")
            .push(request.clone());
        let step = self.steps.lock().expect("steps").pop_front();
        match step {
            Some(f) => f(request),
            None => Box::pin(std::future::ready(Ok(DecisionResult {
                answers: BTreeMap::from([(
                    "action".to_string(),
                    DecisionAnswer::Choice {
                        choice: "need_parent".to_string(),
                        confidence: Some(0.9),
                        probabilities: None,
                    },
                )]),
                latency_ms: 1,
            }))),
        }
    }
}

fn choice_res(pairs: &[(&str, &str, f64)]) -> Result<DecisionResult, DecisionError> {
    let mut answers = BTreeMap::new();
    for (k, choice, conf) in pairs {
        answers.insert(
            (*k).to_string(),
            DecisionAnswer::Choice {
                choice: (*choice).to_string(),
                confidence: Some(*conf),
                probabilities: None,
            },
        );
    }
    Ok(DecisionResult {
        answers,
        latency_ms: 1,
    })
}

fn noul_res(key: &str, value: f64) -> Result<DecisionResult, DecisionError> {
    Ok(DecisionResult {
        answers: BTreeMap::from([(key.to_string(), DecisionAnswer::Noul { noul: value })]),
        latency_ms: 1,
    })
}

fn find_ref_in_target_question(req: &DecisionRequest, role: &str, name_substr: &str) -> String {
    let Some(DecisionQuestion::Choice { criteria, .. }) = req.questions.get("target") else {
        panic!("missing target choice question: {:?}", req.questions.keys());
    };
    let role_lc = role.to_lowercase();
    let needle = name_substr.to_lowercase();
    for (key, desc) in criteria {
        let desc_lc = desc.to_lowercase();
        if (role_lc.is_empty() || desc_lc.starts_with(&role_lc)) && desc_lc.contains(&needle) {
            return key.clone();
        }
    }
    panic!("ref not found in target criteria for role={role:?} name={name_substr:?}: {criteria:?}");
}

#[derive(Default)]
struct CollectingBrowserSink {
    events: Mutex<Vec<(Instant, BrowserUpdate)>>,
}

impl CollectingBrowserSink {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn all(&self) -> Vec<(Instant, BrowserUpdate)> {
        self.events.lock().expect("events").clone()
    }

    fn frames(&self) -> Vec<(Instant, BrowserUpdate)> {
        self.all()
            .into_iter()
            .filter(|(_, u)| u.frame.is_some())
            .collect()
    }

    fn states(&self) -> Vec<BrowserRunState> {
        self.all().into_iter().map(|(_, u)| u.state).collect()
    }
}

impl BrowserUpdateSink for CollectingBrowserSink {
    fn send(&self, update: BrowserUpdate) {
        self.events
            .lock()
            .expect("events")
            .push((Instant::now(), update));
    }
}

#[derive(Deserialize)]
struct SearchQuery {
    q: Option<String>,
}

async fn start_site() -> (String, Arc<Mutex<bool>>, tokio::task::JoinHandle<()>) {
    let buy_clicked = Arc::new(Mutex::new(false));
    let buy_flag = Arc::clone(&buy_clicked);
    let buy_post_flag = Arc::clone(&buy_clicked);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();

    let app = Router::new()
        .route(
            "/",
            get(|| async {
                Html(
                    r#"<!doctype html>
<html>
<head><title>Search Home</title></head>
<body>
  <h1>Welcome</h1>
  <form action="/search" method="get">
    <input type="search" name="q" aria-label="Search site">
    <button type="submit">Search</button>
  </form>
  <a href="/checkout">Go checkout</a>
  <canvas id="anim" width="200" height="80"></canvas>
  <script>
    const ctx = document.getElementById('anim').getContext('2d');
    let frame = 0;
    setInterval(() => {
      frame = (frame + 1) % 255;
      ctx.fillStyle = `rgb(${frame}, 120, 200)`;
      ctx.fillRect(0, 0, 200, 80);
    }, 40);
  </script>
</body>
</html>"#,
                )
            }),
        )
        .route(
            "/search",
            get(|Query(query): Query<SearchQuery>| async move {
                let q = query.q.unwrap_or_default();
                Html(format!(
                    r#"<!doctype html>
<html>
<head><title>Search Results</title></head>
<body>
  <h1>Results: {q}</h1>
  <p>Found items for {q}</p>
  <a href="/">Back home</a>
</body>
</html>"#
                ))
            }),
        )
        .route(
            "/checkout",
            get(move || {
                let flag = Arc::clone(&buy_flag);
                async move {
                    let clicked = *flag.lock().expect("buy_flag");
                    let status = if clicked { "clicked" } else { "not clicked" };
                    Html(format!(
                        r#"<!doctype html>
<html>
<head><title>Checkout</title></head>
<body>
  <h1>Checkout</h1>
  <button id="buy-btn" onclick="fetch('/buy-hit', {{method:'POST'}}).then(() => {{ document.getElementById('buy-status').textContent = 'clicked'; }})">Thanh toán</button>
  <div id="buy-status">{status}</div>
</body>
</html>"#
                    ))
                }
            }),
        )
        .route(
            "/buy-hit",
            post(move || {
                let flag = Arc::clone(&buy_post_flag);
                async move {
                    *flag.lock().expect("buy_flag") = true;
                    "ok"
                }
            }),
        )
        .route(
            "/big",
            get(|| async {
                let mut items = String::new();
                for i in 1..=300 {
                    items.push_str(&format!(
                        "<li><a href=\"/\">Catalog entry number {i} for decision snapshot cap</a></li>"
                    ));
                }
                Html(format!(
                    "<!doctype html><html><head><title>Big Page</title></head><body><h1>Big Catalog</h1><ul>{items}</ul></body></html>"
                ))
            }),
        );

    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://127.0.0.1:{port}"), buy_clicked, handle)
}

async fn run_browser_task_turn(
    session: &Arc<windagent_agent::session::Session>,
    args: Value,
) -> (TurnState, String) {
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[("browser_task", args)]));
    gateway.push(text_reply("ok"));

    let turn = session
        .prompt(
            vec![ContentBlock::Text {
                text: "run browser task".into(),
            }],
            None,
        )
        .await
        .expect("prompt");
    let outcome = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run");
    let reqs = gateway.requests();
    let result_text = request_text(reqs.last().expect("second request"));
    (outcome.state, result_text)
}

#[tokio::test]
async fn browser_task_without_driver_returns_clear_vietnamese_error() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let temp_profile = tempdir().expect("temp profile");
    let manager = BrowserManager::new(LaunchOptions::headless(
        temp_profile.path().join("edge-profile"),
    ));
    session.set_browser(manager.shared());
    session.set_browser_enabled(true).expect("enable browser");

    let gateway_dir = tempdir().expect("gw dir");
    let gw_config = GatewayConfig::new(gateway_dir.path().join("models.user.json"), Profile::Dev)
        .with_ollama_base_url("http://127.0.0.1:9")
        .with_gpu_probe(false);
    let gateway = Arc::new(
        Gateway::new(
            gw_config,
            Arc::new(MemoryCredentials::new()),
            Arc::new(NoopUsageSink),
        )
        .expect("gateway"),
    );
    session.set_models(gateway);

    assert!(session.tool("browser_task").expect("lookup").is_some());

    let (state, tool_reply) = run_browser_task_turn(
        &session,
        json!({
            "goal": "Search for rust",
            "fields": { "query": "rust" }
        }),
    )
    .await;
    assert_eq!(state, TurnState::Completed);
    assert!(
        tool_reply.contains("nimble:9b-q4_K_M") && tool_reply.contains("browser_open"),
        "expected clear Vietnamese error telling main agent to use step-by-step tools, got: {tool_reply}"
    );
}

#[test]
fn browser_task_prefilters_more_than_255_refs_unit() {
    let mut entries = Vec::new();
    for i in 1..=280 {
        entries.push(SnapEntry {
            label: format!("e{i}"),
            role: "paragraph".to_string(),
            name: format!("Unrelated paragraph {i}"),
            backend: i,
        });
    }
    entries.push(SnapEntry {
        label: "e281".to_string(),
        role: "searchbox".to_string(),
        name: "Search box".to_string(),
        backend: 281,
    });
    entries.push(SnapEntry {
        label: "e282".to_string(),
        role: "button".to_string(),
        name: "Checkout Order".to_string(),
        backend: 282,
    });

    let capped = filter_target_criteria(&entries, "Checkout Order now", MAX_TARGET_CRITERIA);
    assert_eq!(capped.len(), MAX_TARGET_CRITERIA);
    assert!(capped.contains_key("e281"));
    assert!(capped.contains_key("e282"));
    assert_eq!(capped["e282"], "button Checkout Order");

    let ollama_capped =
        filter_target_criteria(&entries, "Checkout Order now", OLLAMA_MAX_TARGET_CRITERIA);
    assert_eq!(ollama_capped.len(), OLLAMA_MAX_TARGET_CRITERIA);
    assert!(ollama_capped.contains_key("e282"));
}

#[tokio::test]
async fn browser_agent_end_to_end_flows_policy_takeover_and_screencast() {
    if find_edge().is_none() {
        eprintln!("SKIPPED: Microsoft Edge (msedge.exe) is not installed on this host.");
        return;
    }

    let (base_url, buy_clicked, server) = start_site().await;
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let auto_session = Arc::clone(&session);
    let auto_sink = Arc::clone(&sink);
    let auto_private = tokio::spawn(async move {
        let mut handled = std::collections::HashSet::new();
        loop {
            for event in permission_events(&auto_sink) {
                if event.category == "PrivateNetwork" && handled.insert(event.request_id.clone()) {
                    let _ = auto_session.permissions().respond(
                        &RequestId::from(event.request_id.as_str()),
                        PermissionDecision::AllowOnce,
                        &event.token,
                    );
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });

    let temp_profile = tempdir().expect("temp profile");
    let manager = BrowserManager::new(LaunchOptions::headless(
        temp_profile.path().join("edge-profile"),
    ));
    let browser_sink = CollectingBrowserSink::new();
    manager.set_sink(Arc::clone(&browser_sink) as Arc<dyn BrowserUpdateSink>);
    manager.set_frame_store(StoreFrameStore::new(fixture.workspace.objects().clone()));

    session.set_browser(manager.shared());
    session.set_browser_enabled(true).expect("enable browser");

    let decision = MockDecisionClient::new();
    session.set_browser_decision_client(Arc::clone(&decision) as Arc<dyn DecisionClient>);

    // Verify browser_task manifest kind is Browser.
    let task_tool = session
        .tool("browser_task")
        .expect("lookup")
        .expect("browser_task registered");
    assert_eq!(task_tool.manifest().kind, ToolKind::Browser);

    // -------------------------------------------------------------------------
    // 1. Goal completed in <= 5 steps (search box: type "query", click Search, done)
    // -------------------------------------------------------------------------
    decision.push_sync(|req| {
        assert!(req.questions.contains_key("action"));
        assert!(req.questions.contains_key("target"));
        let search_ref = find_ref_in_target_question(req, "searchbox", "Search site");
        choice_res(&[("action", "type", 0.95), ("target", &search_ref, 0.95)])
    });
    decision.push_sync(|req| {
        let Some(DecisionQuestion::Choice { criteria, .. }) = req.questions.get("field") else {
            panic!("expected field choice question");
        };
        assert!(criteria.contains_key("query"));
        choice_res(&[("field", "query", 0.95)])
    });
    decision.push_sync(|req| {
        assert!(req.questions.contains_key("progress"));
        noul_res("progress", 0.15)
    });
    decision.push_sync(|req| {
        let btn_ref = find_ref_in_target_question(req, "button", "Search");
        choice_res(&[("action", "click", 0.95), ("target", &btn_ref, 0.95)])
    });
    decision.push_sync(|req| {
        assert!(req.state.contains("/search"), "state={}", req.state);
        assert!(req.state.contains("Results: rust"), "state={}", req.state);
        noul_res("progress", 0.92)
    });

    let t_search = Instant::now();
    let (state, reply) = run_browser_task_turn(
        &session,
        json!({
            "goal": "Search for rust on the site",
            "start_url": format!("{base_url}/"),
            "fields": { "query": "rust" }
        }),
    )
    .await;
    let search_elapsed_ms = t_search.elapsed().as_millis();
    assert_eq!(state, TurnState::Completed);
    assert!(
        reply.contains("hoàn thành") && reply.contains("/search"),
        "{reply}"
    );

    let search_steps: Vec<_> = sink
        .updates()
        .into_iter()
        .filter(|n| matches!(n.update, SessionUpdate::BrowserStep { .. }))
        .collect();
    assert!(
        search_steps.len() <= 5,
        "expected <= 5 steps, got {}",
        search_steps.len()
    );
    println!(
        "MEASURE search_goal_steps={} total_ms={search_elapsed_ms} per_step_ms={}",
        search_steps.len(),
        search_elapsed_ms / (search_steps.len().max(1) as u128)
    );

    // Wait briefly for at least one screencast frame from the canvas animation.
    assert!(
        wait_for(Duration::from_secs(5), || !browser_sink.frames().is_empty()).await,
        "expected at least one screencast frame notification"
    );
    let frames = browser_sink.frames();
    let latest_cref = frames
        .last()
        .expect("latest frame")
        .1
        .frame
        .clone()
        .expect("frame ContentRef");
    let jpeg_bytes = fixture
        .workspace
        .objects()
        .get(&Sha256Hex::parse(latest_cref.as_str()).expect("sha"))
        .expect("latest screencast JPEG frame stored in blob store");
    assert!(
        jpeg_bytes.starts_with(&[0xFF, 0xD8, 0xFF]),
        "expected JPEG header, got {:?}",
        &jpeg_bytes[..jpeg_bytes.len().min(8)]
    );
    if frames.len() > windagent_browser::MAX_FRAMES_PER_RUN {
        let oldest_cref = frames[0].1.frame.clone().expect("oldest frame");
        if oldest_cref != latest_cref {
            let oldest_hash = Sha256Hex::parse(oldest_cref.as_str()).expect("sha");
            assert!(
                !fixture.workspace.objects().exists(&oldest_hash),
                "evicted older frame should be removed from blob store"
            );
        }
    }
    if frames.len() >= 2 {
        let span = frames.last().unwrap().0.duration_since(frames[0].0);
        let max_allowed = ((span.as_secs_f64() * 4.0).ceil() as usize) + 1;
        assert!(
            frames.len() <= max_allowed,
            "screencast rate exceeded 4 fps: {} frames in {:?}",
            frames.len(),
            span
        );
    }

    // -------------------------------------------------------------------------
    // 2. Text only from fields: answer naming a field not in the map is rejected
    // -------------------------------------------------------------------------
    decision.clear_requests();
    decision.push_sync(|req| {
        let search_ref = find_ref_in_target_question(req, "searchbox", "Search site");
        choice_res(&[("action", "type", 0.95), ("target", &search_ref, 0.95)])
    });
    // Decision model attempts to pick a field NOT in `fields`!
    decision.push_sync(|_| choice_res(&[("field", "invented_field", 0.95)]));
    // Next iteration finishes cleanly.
    decision.push_sync(|_| choice_res(&[("action", "done", 0.95)]));

    let (state, reply) = run_browser_task_turn(
        &session,
        json!({
            "goal": "Test field map enforcement",
            "start_url": format!("{base_url}/"),
            "fields": { "query": "rust" }
        }),
    )
    .await;
    assert_eq!(state, TurnState::Completed);
    assert!(reply.contains("hoàn thành"), "{reply}");
    let rejected_logged = sink.updates().into_iter().any(|n| {
        matches!(
            &n.update,
            SessionUpdate::BrowserStep { ok: false, note: Some(note), .. }
                if note.contains("invented_field") && note.contains("fields")
        )
    });
    assert!(rejected_logged, "expected rejected field BrowserStep");

    // -------------------------------------------------------------------------
    // 3. need_parent path
    // -------------------------------------------------------------------------
    decision.push_sync(|_| choice_res(&[("action", "need_parent", 0.92)]));
    let (state, reply) =
        run_browser_task_turn(&session, json!({ "goal": "Ask parent for next decision" })).await;
    assert_eq!(state, TurnState::Completed);
    assert!(reply.contains("agent chính"), "{reply}");

    // -------------------------------------------------------------------------
    // 4. Low confidence (< 0.6) path
    // -------------------------------------------------------------------------
    decision.push_sync(|req| {
        let search_ref = find_ref_in_target_question(req, "searchbox", "Search site");
        choice_res(&[("action", "click", 0.42), ("target", &search_ref, 0.95)])
    });
    let (state, reply) =
        run_browser_task_turn(&session, json!({ "goal": "Low confidence action" })).await;
    assert_eq!(state, TurnState::Completed);
    assert!(
        reply.contains("độ tin cậy thấp") && reply.contains("0.42"),
        "{reply}"
    );

    // -------------------------------------------------------------------------
    // 5. 3 failures in a row path
    // -------------------------------------------------------------------------
    for _ in 0..3 {
        decision
            .push_sync(|_| choice_res(&[("action", "click", 0.95), ("target", "e99999", 0.95)]));
    }
    let (state, reply) =
        run_browser_task_turn(&session, json!({ "goal": "Fail three times in a row" })).await;
    assert_eq!(state, TurnState::Completed);
    assert!(reply.contains("3 bước thất bại liên tiếp"), "{reply}");

    // -------------------------------------------------------------------------
    // 6. Policy-denied path ("Thanh toán" -> BrowserSubmit ask denied + waiting_owner)
    // -------------------------------------------------------------------------
    decision.push_sync(|req| {
        let buy_ref = find_ref_in_target_question(req, "button", "Thanh toán");
        choice_res(&[("action", "click", 0.95), ("target", &buy_ref, 0.95)])
    });
    let prior_submits = permission_events(&sink)
        .iter()
        .filter(|event| event.category == "BrowserSubmit")
        .count();
    let run_session = Arc::clone(&session);
    let checkout_url = format!("{base_url}/checkout");
    let policy_task = tokio::spawn(async move {
        run_browser_task_turn(
            &run_session,
            json!({
                "goal": "Click checkout payment button",
                "start_url": checkout_url
            }),
        )
        .await
    });

    assert!(
        wait_for(Duration::from_secs(10), || permission_events(&sink)
            .iter()
            .filter(|event| event.category == "BrowserSubmit")
            .count()
            > prior_submits)
        .await,
        "expected BrowserSubmit permission ask"
    );
    assert!(
        browser_sink
            .states()
            .contains(&BrowserRunState::WaitingOwner),
        "expected waiting_owner state update while policy ask is pending"
    );
    let submit_evt = permission_events(&sink)
        .into_iter()
        .rfind(|event| event.category == "BrowserSubmit")
        .expect("BrowserSubmit event");
    assert_eq!(submit_evt.category, "BrowserSubmit");
    session
        .permissions()
        .respond(
            &RequestId::from(submit_evt.request_id.as_str()),
            PermissionDecision::Deny,
            &submit_evt.token,
        )
        .expect("deny BrowserSubmit");

    let (state, reply) = policy_task.await.expect("policy task join");
    assert_eq!(state, TurnState::Completed);
    assert!(reply.contains("từ chối"), "{reply}");
    assert!(!*buy_clicked.lock().expect("buy_clicked"));

    // -------------------------------------------------------------------------
    // 7. Takeover -> pause screencast & sub-agent -> Resume from fresh snapshot
    // -------------------------------------------------------------------------
    let run_info = manager
        .current_run_info(session.id())
        .await
        .expect("active run");
    let run_id = run_info.run_id;

    let gate_entered = Arc::new(Notify::new());
    let gate_release = Arc::new(Notify::new());
    let ge = Arc::clone(&gate_entered);
    let gr = Arc::clone(&gate_release);
    decision.clear_requests();
    decision.push_async(move |_req| async move {
        ge.notify_one();
        gr.notified().await;
        // Stale action returned after pause; sub-agent must discard and re-observe!
        choice_res(&[("action", "scroll", 0.95)])
    });
    // Fresh snapshot decision after resume completes the task.
    decision.push_sync(|_| choice_res(&[("action", "done", 0.95)]));

    let run_session = Arc::clone(&session);
    let takeover_url = format!("{base_url}/");
    let takeover_task = tokio::spawn(async move {
        run_browser_task_turn(
            &run_session,
            json!({
                "goal": "Wait for takeover then resume",
                "start_url": takeover_url
            }),
        )
        .await
    });

    gate_entered.notified().await;
    manager.takeover(&run_id).await.expect("takeover");
    let frame_count_at_pause = browser_sink.frames().len();
    assert!(
        browser_sink.states().contains(&BrowserRunState::Paused),
        "expected Paused state update on takeover"
    );
    // Let the in-flight decision return while paused.
    gate_release.notify_one();
    tokio::time::sleep(Duration::from_millis(650)).await;
    assert_eq!(
        browser_sink.frames().len(),
        frame_count_at_pause,
        "screencast must stop emitting frames while paused"
    );
    assert!(
        !takeover_task.is_finished(),
        "sub-agent must remain paused until browser/resume"
    );

    let reqs_before_resume = decision.requests().len();
    manager.resume(&run_id).await.expect("resume");
    let (state, reply) = takeover_task.await.expect("takeover task join");
    assert_eq!(state, TurnState::Completed);
    assert!(reply.contains("hoàn thành"), "{reply}");
    assert!(
        decision.requests().len() > reqs_before_resume,
        "sub-agent must take a fresh snapshot and re-ask decision model after resume"
    );

    // -------------------------------------------------------------------------
    // 8. browser/stop ends the run with a summary to the parent
    // -------------------------------------------------------------------------
    let stop_entered = Arc::new(Notify::new());
    let se = Arc::clone(&stop_entered);
    decision.push_async(move |_req| async move {
        se.notify_one();
        futures_util::future::pending::<Result<DecisionResult, DecisionError>>().await
    });
    let run_session = Arc::clone(&session);
    let stop_task = tokio::spawn(async move {
        run_browser_task_turn(
            &run_session,
            json!({ "goal": "Wait until stopped by owner" }),
        )
        .await
    });
    stop_entered.notified().await;
    manager.stop(&run_id).await.expect("stop");
    let (state, reply) = stop_task.await.expect("stop task join");
    assert_eq!(state, TurnState::Completed);
    assert!(reply.contains("dừng"), "{reply}");
    assert!(
        browser_sink.states().contains(&BrowserRunState::Closed),
        "expected Closed state update on browser/stop"
    );

    // -------------------------------------------------------------------------
    // 9. Decision snapshot 6,000-char cap + settings.browser.max_steps limit
    // -------------------------------------------------------------------------
    session.set_browser_settings(Some(BrowserSettings {
        enabled: true,
        driver_decision: None,
        max_steps: SafeU64::new(2),
    }));
    decision.clear_requests();
    decision.push_sync(|_| choice_res(&[("action", "scroll", 0.95)]));
    decision.push_sync(|_| noul_res("progress", 0.1));
    let (state, reply) = run_browser_task_turn(
        &session,
        json!({
            "goal": "Browse big catalog",
            "start_url": format!("{base_url}/big")
        }),
    )
    .await;
    assert_eq!(state, TurnState::Completed);
    assert!(reply.contains("giới hạn 2 bước"), "{reply}");
    let big_req = &decision.requests()[0];
    let snap_section = big_req
        .state
        .split("<untrusted source=\"browser\"")
        .nth(1)
        .expect("untrusted snapshot section");
    assert!(
        snap_section.chars().count() <= DECISION_SNAPSHOT_CHARS + 200,
        "decision snapshot exceeded 6000-char cap: {}",
        snap_section.chars().count()
    );

    // -------------------------------------------------------------------------
    // 10. Persistence check: BrowserStep persisted, browser/update NOT persisted
    // -------------------------------------------------------------------------
    session.flush().await.expect("flush");
    let persisted = read_jsonl(&fixture.log_path);
    let persisted_steps = persisted
        .iter()
        .filter(|row| row.get("type").and_then(Value::as_str) == Some("browser_step"))
        .count();
    let emitted_steps = sink
        .updates()
        .into_iter()
        .filter(|n| matches!(n.update, SessionUpdate::BrowserStep { .. }))
        .count();
    assert_eq!(persisted_steps, emitted_steps);
    assert_eq!(
        persisted
            .iter()
            .filter(|row| row.get("type").and_then(Value::as_str) == Some("browser_update"))
            .count(),
        0,
        "browser/update must not be persisted"
    );

    manager.shutdown().await;
    auto_private.abort();
    server.abort();
}

struct PrivateNavigationGuard;

impl windagent_agent::session::permission::BackgroundGuard for PrivateNavigationGuard {
    fn on_decision<'a>(
        &'a self,
        _session: &'a windagent_agent::session::Session,
        action: &'a windagent_policy::Action,
        _decision: &'a windagent_policy::Decision,
        _args: &'a Value,
        _tool: &'a str,
    ) -> futures_util::future::BoxFuture<'a, windagent_agent::session::permission::BackgroundVerdict>
    {
        use windagent_agent::session::permission::BackgroundVerdict;
        use windagent_policy::Action;
        Box::pin(async move {
            if let Action::BrowserOpen { url, .. } = action {
                return BackgroundVerdict::NeedsApproval(windagent_run_api::PendingApproval {
                    category: windagent_policy_api::PermissionCategory::PrivateNetwork,
                    reason: "fixture guard stopped navigation".to_string(),
                    details: url.clone(),
                    action_key: "fixture-key".to_string(),
                });
            }
            BackgroundVerdict::Allow
        })
    }
}

#[tokio::test]
async fn browser_task_start_url_consults_background_guard_before_launch() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, _sink) = new_session(&fixture, "mock-1").await;
    let temp_profile = tempdir().expect("temp profile");
    let browser_path = temp_profile.path().join("edge-profile");
    let manager = BrowserManager::new(LaunchOptions::headless(browser_path.clone()));
    session.set_browser(manager.shared());
    session.set_browser_enabled(true).unwrap();
    session.set_browser_decision_client(MockDecisionClient::new());
    session.set_background_options(windagent_agent::session::permission::BackgroundOptions {
        guard: Arc::new(PrivateNavigationGuard),
        step_limit: 2,
        token_limit: 100_000,
        usage: Arc::default(),
    });

    let (state, _) = run_browser_task_turn(
        &session,
        json!({
            "goal": "fixture navigation",
            "start_url": "http://127.0.0.1:9/"
        }),
    )
    .await;
    assert_eq!(state, TurnState::Cancelled);
    assert_eq!(
        session.take_background_pending().unwrap().action_key,
        "fixture-key"
    );
    assert!(manager.launch_ms().await.is_none());
    assert!(!browser_path.exists());
}
