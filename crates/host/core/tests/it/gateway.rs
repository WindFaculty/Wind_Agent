//! The installed Gateway binary, exercised through the real host port.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;
use windagent_gateway_api::{
    AuthKind, CatalogModel, GatewayError, Message, ModelEvent, ModelRequest, ModelService,
    ModelStream, Part, Protocol, Provider, Role, ToolChoice,
};
use windagent_host_base::base::paths::HostPaths;
use windagent_host_base::models::gateway::LoopbackRun;
use windagent_host_core::state::HostState;
use windagent_platform::supervisor::ProcessKey;
use windagent_service_process::{Service, ServiceState};
use windagent_testkit::TempDir;
use windagent_testkit::mock::{MockProvider, MockStep};
use windagent_types::{CallId, ModelRef, Profile, SessionId, TurnId};

const WAIT: Duration = Duration::from_secs(20);

struct Host {
    state: Arc<HostState>,
    _root: TempDir,
}

fn programs() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let folder = exe.parent().unwrap().parent().unwrap();
    assert!(
        folder.join("windagent-gateway-service.exe").is_file(),
        "build windagent-gateway-service in the same Cargo profile"
    );
    folder.to_path_buf()
}

fn model() -> ModelRef {
    ModelRef {
        provider_id: "be7-mock".into(),
        model_id: "mock".into(),
    }
}

async fn open(process: bool, upstream: &MockProvider) -> Host {
    let root = TempDir::new();
    let paths = HostPaths::from_root(Profile::Dev, root.path())
        .unwrap()
        .with_programs(process.then(programs));
    let state = HostState::new(paths).unwrap();
    tokio::time::timeout(WAIT, state.gateway.ready())
        .await
        .unwrap()
        .unwrap();
    let model = model();
    state
        .gateway
        .upsert_provider(Provider {
            id: model.provider_id.clone(),
            name: "BE7 loopback fixture".into(),
            protocol: Protocol::OpenaiChat,
            protocols: vec![Protocol::OpenaiChat],
            base_url: format!("http://127.0.0.1:{}/v1", upstream.port),
            auth: AuthKind::None,
            include_usage: true,
            reasoning_replay: None,
        })
        .await
        .unwrap();
    state
        .gateway
        .upsert_model(CatalogModel {
            provider_id: model.provider_id.clone(),
            model_id: model.model_id.clone(),
            display_name: "Mock free".into(),
            context_window: Some(8192),
            max_output_tokens: Some(128),
            supports_tools: false,
            supports_reasoning: false,
            protocol: None,
            price: None,
            kind: None,
        })
        .await
        .unwrap();
    state
        .models()
        .update_model_settings(|settings| {
            settings.enabled_paid_models.push(model);
        })
        .await
        .unwrap();
    Host { state, _root: root }
}

fn service(state: &HostState) -> &Service {
    state
        .services
        .iter()
        .find(|service| service.status().borrow().name == "gateway")
        .unwrap()
}

fn kill(state: &HostState) -> u32 {
    let before = service(state).status().borrow().clone();
    assert_eq!(before.state, ServiceState::Running);
    state.supervisor.close(&ProcessKey::Service {
        name: "gateway".into(),
    });
    before.pid.unwrap()
}

async fn restarted(state: &HostState, previous: u32) {
    let mut status = service(state).status();
    tokio::time::timeout(
        WAIT,
        status.wait_for(|status| {
            status.state == ServiceState::Running && status.pid.is_some_and(|pid| pid != previous)
        }),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        state
            .gateway
            .is_model_enabled(&model().provider_id, &model().model_id)
    );
    assert_eq!(state.gateway.max_output_tokens(&model()), Some(128));
}

fn request(call: &str) -> ModelRequest {
    ModelRequest {
        call_id: CallId::from(call),
        model: model(),
        system: "Trả lời ngắn.".into(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text("Fixture BE7".into())],
        }],
        tools: Vec::new(),
        tool_choice: ToolChoice::Auto,
        max_output_tokens: Some(32),
        temperature: None,
        reasoning_effort: None,
        stop: Vec::new(),
        background: false,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    }
}

async fn text(stream: &mut ModelStream) -> String {
    while let Some(event) = stream.next().await {
        if let ModelEvent::TextDelta(text) = event.unwrap() {
            return text;
        }
    }
    panic!("the provider did not stream text")
}

#[test]
#[ignore = "build windagent-gateway-service first"]
fn gateway_dies_mid_stream_without_replaying_the_turn() {
    let upstream = MockProvider::start(vec![MockStep::Stall]);
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let host = open(true, &upstream).await;
        let state = &host.state;
        let mut stream = state
            .gateway
            .call(request("interrupted"), CancellationToken::new());
        assert_eq!(
            tokio::time::timeout(WAIT, text(&mut stream)).await.unwrap(),
            "dang chay"
        );
        let pid = kill(state);
        let error = tokio::time::timeout(WAIT, async {
            while let Some(event) = stream.next().await {
                match event {
                    Ok(ModelEvent::TextDelta(_)) => panic!("the interrupted stream resumed"),
                    Ok(_) => {}
                    Err(error) => return error,
                }
            }
            panic!("the interrupted stream ended without an error")
        })
        .await
        .unwrap();
        assert!(matches!(error, GatewayError::Service(_)));
        assert!(!error.is_retryable_before_first_byte());
        assert!(stream.next().await.is_none());
        restarted(state, pid).await;
        assert_eq!(upstream.requests().len(), 1);
        upstream.set_steps(vec![MockStep::Text("lượt mới".into())]);
        measured_call(state, "explicit-retry", "lượt mới").await;
        assert_eq!(upstream.requests().len(), 2);
        state.shutdown().await;
    });
}

fn run(turn: &str) -> LoopbackRun {
    LoopbackRun {
        session_id: SessionId::from("session"),
        turn_id: TurnId::from(turn),
        model: model(),
        cancel: CancellationToken::new(),
    }
}

async fn models(port: u16, token: &str) -> u16 {
    let mut socket = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    socket.write_all(format!(
        "GET /v1/models HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
    ).as_bytes()).await.unwrap();
    let mut first = String::new();
    BufReader::new(socket).read_line(&mut first).await.unwrap();
    first.split_whitespace().nth(1).unwrap().parse().unwrap()
}

#[test]
#[ignore = "build windagent-gateway-service first"]
fn gateway_restores_live_loopback_leases_at_the_same_address() {
    let upstream = MockProvider::start(Vec::new());
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let host = open(true, &upstream).await;
        let state = &host.state;
        let live = state.loopback.acquire(run("live")).await.unwrap();
        let released = state.loopback.acquire(run("released")).await.unwrap();
        let port = live.port();
        let token = live.token().to_owned();
        let revoked = released.token().to_owned();
        assert_eq!(models(port, &token).await, 200);
        assert_eq!(models(port, &revoked).await, 200);

        let pid = kill(state);
        drop(released);
        restarted(state, pid).await;
        assert_eq!(models(port, &token).await, 200);
        assert_eq!(models(port, &revoked).await, 401);

        let another = state.loopback.acquire(run("another")).await.unwrap();
        assert_eq!(another.port(), port);
        assert!(another.token() != token);
        drop(live);
        tokio::time::timeout(WAIT, async {
            while models(port, &token).await != 401 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(models(port, another.token()).await, 200);
        another.release().await;
        state.shutdown().await;
    });
}

#[test]
#[ignore = "build windagent-gateway-service first"]
fn leases_taken_while_the_gateway_dies_work_on_the_new_one() {
    let upstream = MockProvider::start(Vec::new());
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let host = open(true, &upstream).await;
        let state = &host.state;
        for round in 0..3 {
            let asking: Vec<_> = (0..16)
                .map(|n| {
                    let state = Arc::clone(state);
                    tokio::spawn(async move {
                        state.loopback.acquire(run(&format!("{round}-{n}"))).await
                    })
                })
                .collect();
            tokio::time::sleep(Duration::from_millis(round)).await;
            let pid = kill(state);
            let mut leases = Vec::new();
            for asked in asking {
                leases.extend(asked.await.unwrap());
            }
            restarted(state, pid).await;
            for lease in &leases {
                assert_eq!(models(lease.port(), lease.token()).await, 200);
            }
        }
        state.shutdown().await;
    });
}

#[test]
#[ignore = "build windagent-gateway-service first"]
fn settings_saved_while_the_gateway_is_down_reach_the_next_one() {
    let upstream = MockProvider::start(Vec::new());
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let host = open(true, &upstream).await;
        let state = &host.state;
        let pid = kill(state);
        let mut settings = state.settings_snapshot();
        settings.max_steps = 77.into();
        settings.disabled_providers = vec![model().provider_id];
        windagent_host_core::setting::ops::update(state, settings)
            .await
            .unwrap();
        assert_eq!(state.settings_snapshot().max_steps.get(), 77);
        let mut status = service(state).status();
        tokio::time::timeout(
            WAIT,
            status.wait_for(|status| {
                status.state == ServiceState::Running && status.pid.is_some_and(|new| new != pid)
            }),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(!state.gateway.provider_enabled(&model().provider_id));
        state.shutdown().await;
    });
}

#[test]
fn a_host_that_stopped_hands_out_no_lease() {
    let upstream = MockProvider::start(Vec::new());
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let host = open(false, &upstream).await;
        let state = &host.state;
        state.loopback.shutdown_all().await;
        assert!(state.loopback.acquire(run("late")).await.is_err());
        state.shutdown().await;
    });
}

async fn measured_call(state: &HostState, call: &str, expected: &str) -> f64 {
    let request = request(call);
    let started = Instant::now();
    let mut stream = state.gateway.call(request, CancellationToken::new());
    assert_eq!(text(&mut stream).await, expected);
    let first_ms = started.elapsed().as_secs_f64() * 1000.0;
    let mut finished = false;
    while let Some(event) = stream.next().await {
        finished |= matches!(event.unwrap(), ModelEvent::Finish { .. });
    }
    assert!(finished);
    first_ms
}

fn percentile(values: &mut [f64], percent: usize) -> f64 {
    values.sort_unstable_by(f64::total_cmp);
    values[(values.len() * percent).div_ceil(100) - 1]
}

#[test]
#[ignore = "measurement: build the Gateway binary and run on an idle machine"]
fn gateway_first_token_latency() {
    const WARMUP: usize = 20;
    const SAMPLES: usize = 320;
    let upstream = MockProvider::start(vec![MockStep::Text("token".into())]);
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let local = open(false, &upstream).await;
        let remote = open(true, &upstream).await;
        let mut inside = Vec::with_capacity(SAMPLES);
        let mut through = Vec::with_capacity(SAMPLES);
        let mut paired = Vec::with_capacity(SAMPLES);
        for round in 0..WARMUP + SAMPLES {
            let a = format!("local-{round}");
            let b = format!("ipc-{round}");
            let (local_ms, ipc_ms) = if round % 2 == 0 {
                (measured_call(&local.state, &a, "token").await,
                 measured_call(&remote.state, &b, "token").await)
            } else {
                let ipc = measured_call(&remote.state, &b, "token").await;
                (measured_call(&local.state, &a, "token").await, ipc)
            };
            if round >= WARMUP {
                inside.push(local_ms);
                through.push(ipc_ms);
                paired.push(ipc_ms - local_ms);
            }
        }
        let local_ms = (percentile(&mut inside, 50), percentile(&mut inside, 95));
        let remote_ms = (percentile(&mut through, 50), percentile(&mut through, 95));
        let delta = (remote_ms.0 - local_ms.0, remote_ms.1 - local_ms.1);
        let paired = (percentile(&mut paired, 50), percentile(&mut paired, 95));
        println!("first token ({SAMPLES} each, {WARMUP} warm-up each, ms): local p50={:.3} p95={:.3}, IPC p50={:.3} p95={:.3}, delta p50={:.3} p95={:.3}, paired delta p50={:.3} p95={:.3}",
            local_ms.0, local_ms.1, remote_ms.0, remote_ms.1, delta.0, delta.1, paired.0, paired.1);
        remote.state.shutdown().await;
        local.state.shutdown().await;
        assert!(delta.1 <= 5.0, "IPC first-token p95 added {:.3} ms", delta.1);
    });
}
