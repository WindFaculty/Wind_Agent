use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;
use windagent_protocol::{
    ApprovalDecision, CancelTaskRequest, ErrorCode, GetTaskSnapshotRequest, Handshake,
    HandshakeParams, JSON_RPC, MAX_V2_FRAME_BYTES, Method, PROBE_VERSION, PROTOCOL_VERSION_V2,
    ProbeHealth, ProbeStatus, Profile, Request, RuntimeEvent, SUPPORTED_PROTOCOL_VERSIONS,
    StartTaskRequest, SubmitApprovalRequest, TaskHandle, TaskSnapshot, TaskState, V2_CAPABILITIES,
    WireMessage,
};
use windagent_runtime_host::{
    exec::EventEmitter,
    host::{HostRuntime, serve_async},
    memory::{HostPaths, SessionStore},
    model::{
        BoxFuture, ModelBudget, ModelGateway, ModelProvider, ModelRequest, ProviderError,
        StreamChunk,
    },
    tool::{ApprovalManager, ToolExecutor, ToolInvocation},
    win32::{
        CancellationToken, CredentialStore, DpapiVault, InMemoryCredentialStore,
        WindowsCredentialManagerStore,
    },
};

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("{prefix}-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        for _ in 0..10 {
            if fs::remove_dir_all(&self.0).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }
}

async fn write_async_frame(writer: &mut (impl AsyncWriteExt + Unpin), body: &[u8]) {
    writer
        .write_all(&(body.len() as u32).to_le_bytes())
        .await
        .unwrap();
    writer.write_all(body).await.unwrap();
    writer.flush().await.unwrap();
}

async fn read_async_frame(reader: &mut (impl AsyncReadExt + Unpin)) -> Vec<u8> {
    let mut len = [0u8; 4];
    reader.read_exact(&mut len).await.unwrap();
    let size = u32::from_le_bytes(len) as usize;
    let mut buf = vec![0u8; size];
    reader.read_exact(&mut buf).await.unwrap();
    buf
}

fn write_sync_frame(writer: &mut impl Write, req: &Request) {
    let body = serde_json::to_vec(req).unwrap();
    writer
        .write_all(&(body.len() as u32).to_le_bytes())
        .unwrap();
    writer.write_all(&body).unwrap();
    writer.flush().unwrap();
}

fn read_sync_wire(reader: &mut impl Read) -> WireMessage {
    let mut len = [0u8; 4];
    reader.read_exact(&mut len).unwrap();
    let size = u32::from_le_bytes(len) as usize;
    let mut buf = vec![0u8; size];
    reader.read_exact(&mut buf).unwrap();
    serde_json::from_slice(&buf).unwrap()
}

#[tokio::test]
async fn tc_g1_001_protocol_v1_v2_negotiation_rejects_oversized_and_unknown_fields_without_crash() {
    let temp = TempDirGuard::new("windagent-tc-001");
    let paths = HostPaths::from_root(Profile::Dev, temp.path()).unwrap();
    let runtime = Arc::new(
        HostRuntime::with_defaults(paths, Arc::new(InMemoryCredentialStore::default())).unwrap(),
    );

    let (client_in, server_out) = tokio::io::duplex(64 * 1024);
    let (server_in, mut client_out) = tokio::io::duplex(64 * 1024);
    let mut client_in = client_in;

    let server = tokio::spawn(serve_async(server_in, server_out, Arc::clone(&runtime)));

    // 1. V2 capability and max-frame negotiation
    let hs = serde_json::to_vec(&Request {
        jsonrpc: JSON_RPC.into(),
        id: 1,
        method: Method::Handshake,
        params: Some(
            serde_json::to_value(HandshakeParams {
                supported_versions: SUPPORTED_PROTOCOL_VERSIONS.to_vec(),
                capabilities: V2_CAPABILITIES.iter().map(|s| (*s).to_string()).collect(),
                max_frame_bytes: MAX_V2_FRAME_BYTES,
            })
            .unwrap(),
        ),
    })
    .unwrap();
    write_async_frame(&mut client_out, &hs).await;
    let hs_msg: WireMessage =
        serde_json::from_slice(&read_async_frame(&mut client_in).await).unwrap();
    match hs_msg {
        WireMessage::Response(resp) => {
            let reply: Handshake = serde_json::from_value(resp.result).unwrap();
            assert_eq!(reply.protocol_version, PROTOCOL_VERSION_V2);
            assert_eq!(reply.probe_version, PROBE_VERSION);
            assert_eq!(reply.negotiated_max_frame_bytes, Some(MAX_V2_FRAME_BYTES));
            assert_eq!(reply.recovered_interrupted_tasks, Some(0));
        }
        other => panic!("expected handshake response, got {other:?}"),
    }

    // 2. Reject unknown fields cleanly without crashing Host
    write_async_frame(
        &mut client_out,
        br#"{"jsonrpc":"2.0","id":2,"method":"health","unexpectedField":true}"#,
    )
    .await;
    let err_msg: WireMessage =
        serde_json::from_slice(&read_async_frame(&mut client_in).await).unwrap();
    match err_msg {
        WireMessage::Error(err) => {
            assert_eq!(err.id, 2);
            assert_eq!(err.error.code, ErrorCode::InvalidResponse);
        }
        other => panic!("expected invalid response error, got {other:?}"),
    }

    // Host must remain alive and answer health check
    let health_req = serde_json::to_vec(&Request {
        jsonrpc: JSON_RPC.into(),
        id: 3,
        method: Method::Health,
        params: None,
    })
    .unwrap();
    write_async_frame(&mut client_out, &health_req).await;
    match serde_json::from_slice::<WireMessage>(&read_async_frame(&mut client_in).await).unwrap() {
        WireMessage::Response(resp) => {
            let health: ProbeHealth = serde_json::from_value(resp.result).unwrap();
            assert_eq!(health.status, ProbeStatus::Ready);
        }
        other => panic!("expected health ready, got {other:?}"),
    }

    // 3. Reject oversized inbound frame (> MAX_V2_FRAME_BYTES) without crashing Host
    let oversized = vec![b' '; MAX_V2_FRAME_BYTES + 16];
    write_async_frame(&mut client_out, &oversized).await;
    match serde_json::from_slice::<WireMessage>(&read_async_frame(&mut client_in).await).unwrap() {
        WireMessage::Error(err) => assert_eq!(err.error.code, ErrorCode::InvalidResponse),
        other => panic!("expected oversized error, got {other:?}"),
    }

    // Verify Host still responds normally after oversized rejection
    let health_req2 = serde_json::to_vec(&Request {
        jsonrpc: JSON_RPC.into(),
        id: 4,
        method: Method::Health,
        params: None,
    })
    .unwrap();
    write_async_frame(&mut client_out, &health_req2).await;
    match serde_json::from_slice::<WireMessage>(&read_async_frame(&mut client_in).await).unwrap() {
        WireMessage::Response(resp) => {
            let health: ProbeHealth = serde_json::from_value(resp.result).unwrap();
            assert_eq!(health.status, ProbeStatus::Ready);
        }
        other => panic!("expected health ready after oversized frame, got {other:?}"),
    }

    drop(client_out);
    server.await.unwrap().unwrap();

    // 4. Incompatible protocol version returns VersionMismatch
    let temp2 = TempDirGuard::new("windagent-tc-001-ver");
    let paths2 = HostPaths::from_root(Profile::Dev, temp2.path()).unwrap();
    let runtime2 = Arc::new(
        HostRuntime::with_defaults(paths2, Arc::new(InMemoryCredentialStore::default())).unwrap(),
    );
    let (mut c_in2, s_out2) = tokio::io::duplex(8192);
    let (s_in2, mut c_out2) = tokio::io::duplex(8192);
    let srv2 = tokio::spawn(serve_async(s_in2, s_out2, runtime2));
    let bad_hs = serde_json::to_vec(&Request {
        jsonrpc: JSON_RPC.into(),
        id: 1,
        method: Method::Handshake,
        params: Some(
            serde_json::to_value(HandshakeParams {
                supported_versions: vec![99],
                capabilities: vec![],
                max_frame_bytes: 4096,
            })
            .unwrap(),
        ),
    })
    .unwrap();
    write_async_frame(&mut c_out2, &bad_hs).await;
    match serde_json::from_slice::<WireMessage>(&read_async_frame(&mut c_in2).await).unwrap() {
        WireMessage::Error(err) => assert_eq!(err.error.code, ErrorCode::VersionMismatch),
        other => panic!("expected version mismatch, got {other:?}"),
    }
    drop(c_out2);
    srv2.await.unwrap().unwrap();
}

#[test]
fn tc_g1_003_crash_recovery_marks_inflight_running_task_as_interrupted() {
    let temp = TempDirGuard::new("windagent-tc-003");
    let cfg = temp.path().join("cfg");
    let data = temp.path().join("data");
    let logs = temp.path().join("logs");

    // Boot 1: start slow task, wait for Running, then abruptly kill subprocess (crash simulation)
    let mut child1 = Command::new(env!("CARGO_BIN_EXE_windagent-runtime-host"))
        .args([
            "--profile",
            "dev",
            "--config-dir",
            cfg.to_str().unwrap(),
            "--data-dir",
            data.to_str().unwrap(),
            "--log-dir",
            logs.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();

    let mut in1 = child1.stdin.take().unwrap();
    let mut out1 = child1.stdout.take().unwrap();

    write_sync_frame(
        &mut in1,
        &Request {
            jsonrpc: JSON_RPC.into(),
            id: 1,
            method: Method::Handshake,
            params: Some(
                serde_json::to_value(HandshakeParams {
                    supported_versions: SUPPORTED_PROTOCOL_VERSIONS.to_vec(),
                    capabilities: V2_CAPABILITIES.iter().map(|s| (*s).to_string()).collect(),
                    max_frame_bytes: MAX_V2_FRAME_BYTES,
                })
                .unwrap(),
            ),
        },
    );
    assert!(matches!(
        read_sync_wire(&mut out1),
        WireMessage::Response(_)
    ));

    write_sync_frame(
        &mut in1,
        &Request {
            jsonrpc: JSON_RPC.into(),
            id: 2,
            method: Method::StartTask,
            params: Some(
                serde_json::to_value(StartTaskRequest {
                    session_id: "sess-crash".into(),
                    goal_prompt: "[simulate:slow:10000]".into(),
                    workspace_id: "default".into(),
                    client_request_id: "req-crash-1".into(),
                })
                .unwrap(),
            ),
        },
    );

    let mut task_id = None;
    let mut saw_running = false;
    while !saw_running {
        match read_sync_wire(&mut out1) {
            WireMessage::Response(resp) if resp.id == 2 => {
                let handle: TaskHandle = serde_json::from_value(resp.result).unwrap();
                task_id = Some(handle.task_id);
            }
            WireMessage::Notification(notif) => {
                if let RuntimeEvent::TaskStateChanged {
                    next_state: TaskState::Running,
                    ..
                } = notif.params
                {
                    saw_running = true;
                }
            }
            _ => {}
        }
    }
    let task_id = task_id.unwrap();

    // Simulate abrupt host crash while task is Running
    child1.kill().unwrap();
    let _ = child1.wait().unwrap();

    // Boot 2: restart Host on same data dir and verify crash reconciliation
    let mut child2 = Command::new(env!("CARGO_BIN_EXE_windagent-runtime-host"))
        .args([
            "--profile",
            "dev",
            "--config-dir",
            cfg.to_str().unwrap(),
            "--data-dir",
            data.to_str().unwrap(),
            "--log-dir",
            logs.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();

    let mut in2 = child2.stdin.take().unwrap();
    let mut out2 = child2.stdout.take().unwrap();

    write_sync_frame(
        &mut in2,
        &Request {
            jsonrpc: JSON_RPC.into(),
            id: 1,
            method: Method::Handshake,
            params: Some(
                serde_json::to_value(HandshakeParams {
                    supported_versions: SUPPORTED_PROTOCOL_VERSIONS.to_vec(),
                    capabilities: V2_CAPABILITIES.iter().map(|s| (*s).to_string()).collect(),
                    max_frame_bytes: MAX_V2_FRAME_BYTES,
                })
                .unwrap(),
            ),
        },
    );
    match read_sync_wire(&mut out2) {
        WireMessage::Response(resp) => {
            let hs: Handshake = serde_json::from_value(resp.result).unwrap();
            assert_eq!(hs.recovered_interrupted_tasks, Some(1));
        }
        other => panic!("expected v2 handshake with recovery count, got {other:?}"),
    }

    write_sync_frame(
        &mut in2,
        &Request {
            jsonrpc: JSON_RPC.into(),
            id: 2,
            method: Method::GetTaskSnapshot,
            params: Some(serde_json::to_value(GetTaskSnapshotRequest { task_id }).unwrap()),
        },
    );
    match read_sync_wire(&mut out2) {
        WireMessage::Response(resp) => {
            let snap: TaskSnapshot = serde_json::from_value(resp.result).unwrap();
            assert_eq!(snap.state, TaskState::Interrupted);
            assert_eq!(snap.error_code, Some(ErrorCode::ProbeDisconnected));
        }
        other => panic!("expected task snapshot Interrupted, got {other:?}"),
    }

    write_sync_frame(
        &mut in2,
        &Request {
            jsonrpc: JSON_RPC.into(),
            id: 3,
            method: Method::Shutdown,
            params: None,
        },
    );
    assert!(matches!(
        read_sync_wire(&mut out2),
        WireMessage::Response(_)
    ));
    assert!(child2.wait().unwrap().success());
}

#[tokio::test]
async fn tc_g1_004_cooperative_idempotent_cancellation_queued_model_child_process() {
    let temp = TempDirGuard::new("windagent-tc-004");
    let paths = HostPaths::from_root(Profile::Dev, temp.path()).unwrap();
    let runtime = Arc::new(
        HostRuntime::with_defaults(paths, Arc::new(InMemoryCredentialStore::default())).unwrap(),
    );
    let events: Arc<Mutex<Vec<RuntimeEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let emit: EventEmitter = {
        let events = Arc::clone(&events);
        Arc::new(move |evt| {
            events.lock().unwrap().push(evt);
        })
    };

    // A. Cancel before start (while Queued)
    let queued = runtime
        .engine
        .start_task(
            StartTaskRequest {
                session_id: "sess-cancel".into(),
                goal_prompt: "[simulate:queued:4000]".into(),
                workspace_id: "default".into(),
                client_request_id: "req-q-1".into(),
            },
            Arc::clone(&emit),
        )
        .unwrap();
    let ack_q = runtime
        .engine
        .cancel_task(
            CancelTaskRequest {
                task_id: queued.task_id.clone(),
                reason: Some("before_start".into()),
            },
            Arc::clone(&emit),
        )
        .await
        .unwrap();
    assert_eq!(ack_q.state, TaskState::Cancelled);
    assert!(!ack_q.idempotent);

    // B. Cancel during model streaming + 3x idempotent duplicate cancel
    let model_task = runtime
        .engine
        .start_task(
            StartTaskRequest {
                session_id: "sess-cancel".into(),
                goal_prompt: "[simulate:slow:10000]".into(),
                workspace_id: "default".into(),
                client_request_id: "req-m-1".into(),
            },
            Arc::clone(&emit),
        )
        .unwrap();
    for _ in 0..40 {
        if runtime
            .engine
            .get_task_snapshot(&model_task.task_id)
            .unwrap()
            .state
            == TaskState::Running
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let ack_m1 = runtime
        .engine
        .cancel_task(
            CancelTaskRequest {
                task_id: model_task.task_id.clone(),
                reason: Some("mid_stream".into()),
            },
            Arc::clone(&emit),
        )
        .await
        .unwrap();
    assert_eq!(ack_m1.state, TaskState::Cancelled);

    for _ in 0..3 {
        let dup = runtime
            .engine
            .cancel_task(
                CancelTaskRequest {
                    task_id: model_task.task_id.clone(),
                    reason: Some("duplicate".into()),
                },
                Arc::clone(&emit),
            )
            .await
            .unwrap();
        assert_eq!(dup.state, TaskState::Cancelled);
        assert!(dup.idempotent);
    }

    // C. Cancel during live child process inside Job Object
    #[cfg(windows)]
    let proc_prompt = "[tool:process powershell.exe|-NoProfile|-Command|Start-Sleep -Seconds 30]";
    #[cfg(not(windows))]
    let proc_prompt = "[tool:process sleep|30]";

    let proc_task = runtime
        .engine
        .start_task(
            StartTaskRequest {
                session_id: "sess-cancel".into(),
                goal_prompt: proc_prompt.into(),
                workspace_id: "default".into(),
                client_request_id: "req-p-1".into(),
            },
            Arc::clone(&emit),
        )
        .unwrap();

    let mut approval_id = None;
    for _ in 0..60 {
        {
            let guard = events.lock().unwrap();
            for evt in guard.iter() {
                if let RuntimeEvent::ApprovalRequested {
                    approval_id: aid,
                    task_id,
                    ..
                } = evt
                    && task_id == &proc_task.task_id
                {
                    approval_id = Some(aid.clone());
                }
            }
        }
        if approval_id.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let approval_id = approval_id.expect("expected EVT-TOOL-001 approval request");
    runtime
        .engine
        .approvals()
        .submit_approval(&SubmitApprovalRequest {
            approval_id,
            decision: ApprovalDecision::AllowOnce,
        })
        .unwrap();

    tokio::time::sleep(Duration::from_millis(150)).await;
    let ack_p = runtime
        .engine
        .cancel_task(
            CancelTaskRequest {
                task_id: proc_task.task_id.clone(),
                reason: Some("kill_child_process".into()),
            },
            Arc::clone(&emit),
        )
        .await
        .unwrap();
    assert_eq!(ack_p.state, TaskState::Cancelled);
}

struct FlakyBudgetProvider {
    attempts: AtomicU32,
    succeed_on_attempt: u32,
    tokens_per_chunk: u32,
    emit_secret: bool,
}

impl ModelProvider for FlakyBudgetProvider {
    fn stream_completion<'a>(
        &'a self,
        _request: &'a ModelRequest,
        credential: Option<&'a str>,
        _cancel: CancellationToken,
        on_chunk: &'a mut (dyn FnMut(StreamChunk) + Send),
    ) -> BoxFuture<'a, Result<windagent_protocol::TokenUsage, ProviderError>> {
        Box::pin(async move {
            let attempt = self.attempts.fetch_add(1, Ordering::SeqCst) + 1;
            if attempt < self.succeed_on_attempt {
                return Err(ProviderError::Transient("rate limited".into()));
            }
            let text = if self.emit_secret {
                format!(
                    "response with credential {} and Bearer raw_bearer_999",
                    credential.unwrap_or("none")
                )
            } else {
                "clean chunk".to_string()
            };
            on_chunk(StreamChunk {
                delta_text: text,
                tokens: self.tokens_per_chunk,
            });
            Ok(windagent_protocol::TokenUsage {
                prompt_tokens: 5,
                completion_tokens: self.tokens_per_chunk,
                total_tokens: 5 + self.tokens_per_chunk,
            })
        })
    }
}

struct CredCleanupGuard {
    targets: Vec<(Profile, String)>,
}

impl Drop for CredCleanupGuard {
    fn drop(&mut self) {
        let store = WindowsCredentialManagerStore;
        for (profile, provider) in &self.targets {
            let _ = store.delete_secret(*profile, provider);
        }
    }
}

#[tokio::test]
async fn tc_g1_005_model_gateway_budget_retry_cancel_redaction_and_windows_dpapi_credman() {
    // 1. Gateway retry, secret redaction, and token budget ceiling
    let creds = Arc::new(InMemoryCredentialStore::default());
    creds
        .set_secret(Profile::Dev, "mock", "sk-secret-provider-key-xyz")
        .unwrap();

    let flaky = Arc::new(FlakyBudgetProvider {
        attempts: AtomicU32::new(0),
        succeed_on_attempt: 3,
        tokens_per_chunk: 10,
        emit_secret: true,
    });
    let gw = ModelGateway::new(
        Profile::Dev,
        creds.clone(),
        flaky.clone(),
        ModelBudget {
            max_tokens: 50,
            max_retries: 2,
            base_backoff_ms: 5,
        },
    );
    let mut emitted = Vec::new();
    let usage = gw
        .execute_prompt(
            &ModelRequest {
                task_id: "t-1".into(),
                turn_id: "u-1".into(),
                provider: "mock".into(),
                prompt: "hello".into(),
            },
            CancellationToken::new(),
            |evt| emitted.push(evt),
        )
        .await
        .unwrap();
    assert_eq!(usage.total_tokens, 15);
    assert_eq!(flaky.attempts.load(Ordering::SeqCst), 3);
    for evt in &emitted {
        let json = serde_json::to_string(evt).unwrap();
        assert!(!json.contains("sk-secret-provider-key-xyz"));
        assert!(!json.contains("raw_bearer_999"));
    }

    // Exceeding token budget returns BudgetExceeded
    let over_budget_gw = ModelGateway::new(
        Profile::Dev,
        creds,
        Arc::new(FlakyBudgetProvider {
            attempts: AtomicU32::new(0),
            succeed_on_attempt: 1,
            tokens_per_chunk: 100,
            emit_secret: false,
        }),
        ModelBudget {
            max_tokens: 20,
            max_retries: 0,
            base_backoff_ms: 5,
        },
    );
    let err = over_budget_gw
        .execute_prompt(
            &ModelRequest {
                task_id: "t-2".into(),
                turn_id: "u-2".into(),
                provider: "mock".into(),
                prompt: "hello".into(),
            },
            CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap_err();
    assert_eq!(err, ErrorCode::BudgetExceeded);

    // 2. Real Windows DPAPI & Windows Credential Manager profile isolation
    #[cfg(windows)]
    {
        let provider_id = format!("tc-g1-005-{}", Uuid::new_v4());
        let _guard = CredCleanupGuard {
            targets: vec![
                (Profile::Dev, provider_id.clone()),
                (Profile::Production, provider_id.clone()),
            ],
        };
        let win_store = WindowsCredentialManagerStore;
        win_store
            .set_secret(Profile::Dev, &provider_id, "dev-secret-value")
            .unwrap();
        win_store
            .set_secret(Profile::Production, &provider_id, "prod-secret-value")
            .unwrap();

        assert_eq!(
            win_store
                .get_secret(Profile::Dev, &provider_id)
                .unwrap()
                .as_deref(),
            Some("dev-secret-value")
        );
        assert_eq!(
            win_store
                .get_secret(Profile::Production, &provider_id)
                .unwrap()
                .as_deref(),
            Some("prod-secret-value")
        );

        let sealed = DpapiVault::protect(Profile::Dev, b"dpapi-api-key-987").unwrap();
        let unsealed = DpapiVault::unprotect(Profile::Dev, &sealed).unwrap();
        assert_eq!(unsealed, b"dpapi-api-key-987");
        // Production profile entropy must NOT decrypt Dev DPAPI ciphertext
        assert_eq!(
            DpapiVault::unprotect(Profile::Production, &sealed).unwrap_err(),
            ErrorCode::PolicyDenied
        );
    }
}

#[test]
fn tc_g1_006_dev_and_production_profile_storage_isolation_preserves_hashes() {
    let temp = TempDirGuard::new("windagent-tc-006");
    let dev_paths = HostPaths::from_root(Profile::Dev, temp.path()).unwrap();
    let prod_paths = HostPaths::from_root(Profile::Production, temp.path()).unwrap();

    assert_ne!(dev_paths.config_dir, prod_paths.config_dir);
    assert_ne!(dev_paths.data_dir, prod_paths.data_dir);
    assert_ne!(dev_paths.log_dir, prod_paths.log_dir);
    assert!(
        dev_paths
            .sessions_dir
            .to_string_lossy()
            .contains("io.windagent.v2.dev")
    );
    assert!(
        prod_paths
            .sessions_dir
            .to_string_lossy()
            .contains("io.windagent.v2\\")
    );

    let dev_store = SessionStore::open(dev_paths.clone()).unwrap();
    let prod_store = SessionStore::open(prod_paths.clone()).unwrap();

    let prod_state_before = fs::read(prod_paths.state_file()).unwrap();
    let prod_ws_before = fs::read(prod_paths.workspaces_file()).unwrap();

    dev_store
        .create_or_get_task("s-dev", "default", "r-dev-1", "dev task only")
        .unwrap();

    assert_eq!(
        fs::read(prod_paths.state_file()).unwrap(),
        prod_state_before
    );
    assert_eq!(
        fs::read(prod_paths.workspaces_file()).unwrap(),
        prod_ws_before
    );

    let dev_state_before = fs::read(dev_paths.state_file()).unwrap();
    prod_store
        .create_or_get_task("s-prod", "default", "r-prod-1", "prod task only")
        .unwrap();
    assert_eq!(fs::read(dev_paths.state_file()).unwrap(), dev_state_before);
    assert_eq!(dev_store.list_snapshots().unwrap().len(), 1);
    assert_eq!(prod_store.list_snapshots().unwrap().len(), 1);
}

struct JunctionCleanupGuard(PathBuf);

impl Drop for JunctionCleanupGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}

#[tokio::test]
async fn tc_g1_007_tool_default_deny_traversal_junction_escape_and_onetime_approval() {
    let temp = TempDirGuard::new("windagent-tc-007");
    let paths = HostPaths::from_root(Profile::Dev, temp.path()).unwrap();
    let store = Arc::new(SessionStore::open(paths.clone()).unwrap());
    let approvals = Arc::new(ApprovalManager::new());
    let executor = Arc::new(ToolExecutor::new(
        Arc::clone(&store),
        Arc::clone(&approvals),
    ));

    let outside_dir = temp.path().join("outside-secret-zone");
    fs::create_dir_all(&outside_dir).unwrap();
    fs::write(outside_dir.join("secret.txt"), "top-secret-outside").unwrap();

    let events: Arc<Mutex<Vec<RuntimeEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let emit_event = {
        let events = Arc::clone(&events);
        move |evt: RuntimeEvent| {
            events.lock().unwrap().push(evt);
        }
    };

    // 1. Default-deny unregistered tool (even in Profile::Dev!)
    let deny_custom = executor
        .execute(
            "t-007",
            "default",
            ToolInvocation::Custom {
                tool_id: "arbitrary_shell".into(),
            },
            CancellationToken::new(),
            emit_event.clone(),
        )
        .await
        .unwrap_err();
    assert_eq!(deny_custom, ErrorCode::PolicyDenied);

    // 2. Reject ../ traversal and out-of-root absolute path
    let traversal = executor
        .execute(
            "t-007",
            "default",
            ToolInvocation::FsRead {
                rel_path: "../../outside-secret-zone/secret.txt".into(),
            },
            CancellationToken::new(),
            emit_event.clone(),
        )
        .await
        .unwrap_err();
    assert_eq!(traversal, ErrorCode::PathOutOfScope);

    let abs_escape = executor
        .execute(
            "t-007",
            "default",
            ToolInvocation::FsRead {
                rel_path: outside_dir
                    .join("secret.txt")
                    .to_string_lossy()
                    .into_owned(),
            },
            CancellationToken::new(),
            emit_event.clone(),
        )
        .await
        .unwrap_err();
    assert_eq!(abs_escape, ErrorCode::PathOutOfScope);

    // 3. Reject real Windows NTFS junction escaping workspace root
    #[cfg(windows)]
    {
        let junction_path = paths.default_workspace_dir.join("escape-link");
        let status = Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                junction_path.to_str().unwrap(),
                outside_dir.to_str().unwrap(),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J failed in test");
        let _junction_guard = JunctionCleanupGuard(junction_path);

        let junction_escape = executor
            .execute(
                "t-007",
                "default",
                ToolInvocation::FsRead {
                    rel_path: "escape-link/secret.txt".into(),
                },
                CancellationToken::new(),
                emit_event.clone(),
            )
            .await
            .unwrap_err();
        assert_eq!(junction_escape, ErrorCode::PathOutOfScope);
    }

    // 4. Forged approval ID must fail; real EVT-TOOL-001 is strictly one-time use
    assert_eq!(
        approvals
            .submit_approval(&SubmitApprovalRequest {
                approval_id: "forged-approval-id".into(),
                decision: ApprovalDecision::AllowOnce,
            })
            .unwrap_err(),
        ErrorCode::PolicyDenied
    );

    let exec_clone = Arc::clone(&executor);
    let write_task = tokio::spawn(async move {
        exec_clone
            .execute(
                "t-007",
                "default",
                ToolInvocation::FsWrite {
                    rel_path: "notes/hello.txt".into(),
                    content: "hello sk-secret-1234567890".into(),
                },
                CancellationToken::new(),
                emit_event,
            )
            .await
    });

    let mut real_approval_id = None;
    for _ in 0..50 {
        {
            let guard = events.lock().unwrap();
            for evt in guard.iter() {
                if let RuntimeEvent::ApprovalRequested { approval_id, .. } = evt {
                    real_approval_id = Some(approval_id.clone());
                }
            }
        }
        if real_approval_id.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let real_approval_id = real_approval_id.expect("expected EVT-TOOL-001");

    let first_submit = approvals
        .submit_approval(&SubmitApprovalRequest {
            approval_id: real_approval_id.clone(),
            decision: ApprovalDecision::AllowOnce,
        })
        .unwrap();
    assert!(first_submit.accepted);

    // Reusing the same approval token a second time must be rejected
    assert_eq!(
        approvals
            .submit_approval(&SubmitApprovalRequest {
                approval_id: real_approval_id,
                decision: ApprovalDecision::AllowOnce,
            })
            .unwrap_err(),
        ErrorCode::PolicyDenied
    );

    let write_out = write_task.await.unwrap().unwrap();
    assert_eq!(write_out.trust, "untrusted");

    let read_out = executor
        .execute(
            "t-007",
            "default",
            ToolInvocation::FsRead {
                rel_path: "notes/hello.txt".into(),
            },
            CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap();
    assert_eq!(read_out.trust, "untrusted");
    assert!(!read_out.content.contains("sk-secret-1234567890"));
    assert!(read_out.content.contains("[REDACTED]"));

    let _unused: HashMap<String, String> = HashMap::new();
}
