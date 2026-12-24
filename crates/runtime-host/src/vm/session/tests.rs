use super::metadata::resolve_shared_vm;
use super::*;
use crate::state::HostState;
use std::process::Stdio;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use windagent_agent::session::{SessionLoadParams, SessionParams};
use windagent_agent_api::guest_worker::GuestWorkerBindParams;
use windagent_agent_api::orchestration::{
    OrchAskOutcome, OrchAskParams, OrchDoneParams, OrchNoteParams, OrchWorkerCaller,
    OrchWorkerDoneOutcome, OrchestrationWorkerService,
};
use windagent_agent_api::sink::{NoopWorkspaceSink, UpdateSink};
use windagent_disk::ProfileRoot;
use windagent_orchestration_api::{OrchDispatchState, OrchTask};
use windagent_session_api::SessionUpdateNotification;
use windagent_session_api::log::SessionKind;
use windagent_session_store::read_log;
use windagent_types::{ModelId, ProviderId};
use windagent_workspace::WorkspaceRegistry;

struct RecordingSink {
    updates: StdMutex<Vec<SessionUpdateNotification>>,
}

impl RecordingSink {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            updates: StdMutex::new(Vec::new()),
        })
    }

    fn snapshot(&self) -> Vec<SessionUpdateNotification> {
        self.updates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl UpdateSink for RecordingSink {
    fn send<'a>(&'a self, notification: SessionUpdateNotification) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.updates
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(notification);
        })
    }
}

fn sse_tool_call(call_id: &str, tool_name: &str, args_json: &str) -> String {
    let c1 = json!({
        "id": "cmpl-tool",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {
                "role": "assistant",
                "tool_calls": [{
                    "index": 0,
                    "id": call_id,
                    "type": "function",
                    "function": {
                        "name": tool_name,
                        "arguments": args_json
                    }
                }]
            },
            "finish_reason": null
        }]
    });
    let c2 = json!({
        "id": "cmpl-tool",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "tool_calls"
        }]
    });
    format!("data: {c1}\n\ndata: {c2}\n\ndata: [DONE]\n\n")
}

fn sse_text_reply(text: &str) -> String {
    let c1 = json!({
        "id": "cmpl-text",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {
                "role": "assistant",
                "content": text
            },
            "finish_reason": null
        }]
    });
    let c2 = json!({
        "id": "cmpl-text",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "stop"
        }]
    });
    format!("data: {c1}\n\ndata: {c2}\n\ndata: [DONE]\n\n")
}

/// Tìm binary `windagent-guest-runtime` biên dịch cục bộ trên Windows để test
/// (nếu chưa build sẽ gọi `cargo build`? Không — tự tìm trong `target/debug`
/// hoặc bỏ qua nếu thiếu; các test bên dưới yêu cầu binary có sẵn cạnh test exe).
fn local_guest_runtime_bin() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let deps_dir = exe.parent()?;
    let target_profile = deps_dir.parent()?;
    let suffix = if cfg!(windows) { ".exe" } else { "" };
    let candidate = target_profile.join(format!("windagent-guest-runtime{suffix}"));
    if candidate.is_file() {
        return Some(candidate);
    }
    None
}

/// Transport chạy `windagent-guest-runtime serve` cục bộ trên Windows nhưng
/// mô phỏng đúng đặc tính sống qua ngắt kết nối của `guestd`:
/// stdin và stdout của tiến trình con nằm trong `LiveChild` độc lập nên khi
/// proxy thứ nhất bị drop, tiến trình con VẪN CHẠY tiếp; proxy thứ hai gọi
/// `try_reattach` sẽ nối lại vào đúng tiến trình đó!
struct LocalLiveChild {
    exec_id: String,
    stdin: Arc<Mutex<Option<tokio::process::ChildStdin>>>,
    subscriber: Arc<StdMutex<Option<mpsc::Sender<TransportEvent>>>>,
    child: Arc<Mutex<Child>>,
}

struct LocalStdinWriter {
    stdin: Arc<Mutex<Option<tokio::process::ChildStdin>>>,
}

impl GuestStreamWriter for LocalStdinWriter {
    fn write<'a>(&'a self, data: &'a [u8], close: bool) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let mut guard = self.stdin.lock().await;
            let Some(stdin) = guard.as_mut() else {
                return Err("stdin cục bộ đã đóng".to_string());
            };
            stdin
                .write_all(data)
                .await
                .map_err(|e| format!("ghi stdin cục bộ lỗi: {e}"))?;
            stdin
                .flush()
                .await
                .map_err(|e| format!("flush stdin cục bộ lỗi: {e}"))?;
            if close {
                *guard = None;
            }
            Ok(())
        })
    }
}

struct LocalProcessTransport {
    bin: PathBuf,
    guest_root: PathBuf,
    live: Mutex<Option<Arc<LocalLiveChild>>>,
    detach_called: Arc<StdMutex<Vec<(String, bool)>>>,
    exec_seq: AtomicU64,
}

impl LocalProcessTransport {
    fn new(bin: PathBuf, guest_root: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            bin,
            guest_root,
            live: Mutex::new(None),
            detach_called: Arc::new(StdMutex::new(Vec::new())),
            exec_seq: AtomicU64::new(1),
        })
    }

    /// Ngắt subscriber hiện tại mà KHÔNG giết tiến trình con (mô phỏng host
    /// ngắt khỏi `guestd` giữa lượt).
    async fn disconnect_subscriber(&self) {
        if let Some(live) = self.live.lock().await.as_ref() {
            *live
                .subscriber
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        }
    }

    /// Giết tiến trình con để kiểm nhánh fallback `initialize { resume: true }`.
    async fn kill_child(&self) {
        if let Some(live) = self.live.lock().await.take() {
            let mut child = live.child.lock().await;
            let _ = child.kill().await;
            let _ = child.wait().await;
            drop(child);
            let subscriber = live
                .subscriber
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            if let Some(tx) = subscriber {
                let _ = tx.send(TransportEvent::Lost("máy ảo đã tắt".into())).await;
            }
        }
    }
}

impl GuestRuntimeTransport for LocalProcessTransport {
    fn try_reattach<'a>(
        &'a self,
        _session_id: &'a str,
        _saved_exec_id: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Option<GuestConnection>, String>> {
        Box::pin(async move {
            let guard = self.live.lock().await;
            let Some(live) = guard.as_ref() else {
                return Ok(None);
            };
            // Kiểm tra tiến trình con còn sống hay đã thoát.
            {
                let mut child = live.child.lock().await;
                if child.try_wait().ok().flatten().is_some() {
                    return Ok(None);
                }
            }
            let (tx, rx) = mpsc::channel(256);
            *live
                .subscriber
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(tx);
            Ok(Some(GuestConnection {
                exec_id: live.exec_id.clone(),
                existing: true,
                writer: Arc::new(LocalStdinWriter {
                    stdin: Arc::clone(&live.stdin),
                }),
                events: rx,
                released: None,
            }))
        })
    }

    fn spawn_serve<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, Result<GuestConnection, String>> {
        Box::pin(async move {
            let mut child = Command::new(&self.bin)
                .args([
                    "serve",
                    "--session",
                    session_id,
                    "--root",
                    &self.guest_root.display().to_string(),
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| format!("spawn guest-runtime cục bộ lỗi: {e}"))?;
            let stdin = Arc::new(Mutex::new(child.stdin.take()));
            let mut stdout = child.stdout.take().expect("stdout");
            let mut stderr = child.stderr.take().expect("stderr");
            let (tx, rx) = mpsc::channel(256);
            let subscriber = Arc::new(StdMutex::new(Some(tx)));

            let sub_out = Arc::clone(&subscriber);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                loop {
                    match stdout.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let sender = sub_out
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .clone();
                            if let Some(tx) = sender {
                                let _ = tx.send(TransportEvent::Stdout(buf[..n].to_vec())).await;
                            }
                        }
                    }
                }
            });

            let sub_err = Arc::clone(&subscriber);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                loop {
                    match stderr.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let sender = sub_err
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .clone();
                            if let Some(tx) = sender {
                                let _ = tx.send(TransportEvent::Stderr(buf[..n].to_vec())).await;
                            }
                        }
                    }
                }
            });

            let exec_id = format!(
                "local-exec-{}",
                self.exec_seq.fetch_add(1, Ordering::SeqCst)
            );
            let live = Arc::new(LocalLiveChild {
                exec_id: exec_id.clone(),
                stdin: Arc::clone(&stdin),
                subscriber,
                child: Arc::new(Mutex::new(child)),
            });
            *self.live.lock().await = Some(live);

            Ok(GuestConnection {
                exec_id,
                existing: false,
                writer: Arc::new(LocalStdinWriter { stdin }),
                events: rx,
                released: None,
            })
        })
    }

    fn detach_session<'a>(
        &'a self,
        session_id: &'a str,
        remove_data: bool,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            self.detach_called
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push((session_id.to_string(), remove_data));
            self.kill_child().await;
            Ok(())
        })
    }
}

async fn wait_for_turn_completed_in_sink(sink: &RecordingSink, timeout: Duration) -> TurnState {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        for ev in sink.snapshot() {
            if let SessionUpdate::TurnCompleted { state, .. } = ev.update {
                return state;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "quá hạn chờ TurnCompleted trong sink; hiện có {} sự kiện",
            sink.snapshot().len()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn proxy_guong_su_kien_idempotent_reattach_va_export_changeset() {
    let Some(bin) = local_guest_runtime_bin() else {
        eprintln!(
            "bỏ qua test cục bộ vì chưa có binary target/debug/windagent-guest-runtime (chạy `cargo build -p windagent-guest-runtime` trước)"
        );
        return;
    };
    let temp = tempfile::tempdir().expect("tempdir");
    let host_ws_dir = temp.path().join("host-ws");
    let profile_dir = temp.path().join("profile");
    let guest_root = temp.path().join("guest-root");
    std::fs::create_dir_all(&host_ws_dir).expect("host ws");
    std::fs::create_dir_all(&profile_dir).expect("profile");
    std::fs::create_dir_all(guest_root.join("work")).expect("guest work");
    std::fs::write(host_ws_dir.join("base.txt"), "ban goc\n").expect("write base");
    std::fs::write(guest_root.join("work").join("base.txt"), "ban goc\n").expect("copy base");

    let profile = ProfileRoot::new(profile_dir);
    let audit = Arc::new(windagent_audit::AuditLog::open(profile.clone()).expect("audit"));
    let (heard, mut commands) = mpsc::unbounded_channel();
    audit.add_sink(Arc::new(move |record| {
        let _ = heard.send(record);
    }));
    let registry = WorkspaceRegistry::with_audit(profile, audit);
    let workspace = registry.open(&host_ws_dir).expect("open ws");

    let write_args = serde_json::to_string(&json!({
        "path": "from_guest.txt",
        "content": "noi dung tao trong guest\n",
    }))
    .expect("args");
    let token_v1 = "test-lease-v1";
    let token_v2 = "test-lease-v2";
    let (base_url, mock_state, server_task) = windagent_testkit::start_scripted_provider(
        token_v1,
        vec![
            // Lượt 1: gọi write_file rồi trả lời.
            (
                Duration::ZERO,
                sse_tool_call("call_w1", "write_file", &write_args),
            ),
            (Duration::ZERO, sse_text_reply("Da ghi from_guest.txt.")),
            // Lượt 2 (TC-G7-011): trễ 600ms để host kịp ngắt giữa lượt rồi lượt chạy xong trong guest.
            (
                Duration::from_millis(600),
                sse_text_reply("Luot hai chay xong khi host vang mat."),
            ),
        ],
    )
    .await;

    let (_, pack_manifest) =
        crate::guest_io::pack_workspace(&host_ws_dir, &PackOptions::default()).expect("pack");

    let sink1 = RecordingSink::new();
    let model = ModelRef {
        provider_id: ProviderId::from("openai"),
        model_id: ModelId::from("mock-gpt"),
    };
    let session = Session::create(SessionParams {
        services: crate::sessions::services(),
        workspace: workspace.clone(),
        model_ref: model.clone(),
        title: Some("Phiên proxy test".to_string()),
        kind: SessionKind::Main,
        parent_session_id: None,
        sink: Arc::clone(&sink1) as Arc<dyn UpdateSink>,
        workspace_sink: Arc::new(NoopWorkspaceSink),
        log_path: None,
        log_dir: None,
        record_workspace_id: None,
        context_window: Some(64_000),
        max_steps: Some(10),
        summary_model: None,
        mode: Some(SessionMode::Normal),
        context: None,
    })
    .await
    .expect("create session");
    let log_path = session.log_path().to_path_buf();

    let transport = LocalProcessTransport::new(bin, guest_root.clone());
    let proxy = VmSessionProxy::start_new(
        Arc::clone(&transport) as Arc<dyn GuestRuntimeTransport>,
        VmSessionProxyInit {
            session: Arc::clone(&session),
            workspace: Arc::clone(&workspace),
            workspace_actor: None,
            vm_name: "default".to_string(),
            model_ref: model.clone(),
            title: Some("Phiên proxy test".to_string()),
            mode: Some(SessionMode::Normal),
            settings: GuestAgentSettings {
                max_steps: Some(SafeU64::new(10)),
                command_timeout_s: Some(SafeU64::new(30)),
                ..GuestAgentSettings::default()
            },
            gateway: GuestGatewayConfig {
                base_url: base_url.clone(),
                token: token_v1.to_string(),
                protocol: GuestGatewayProtocol::OpenaiChat,
            },
            lease: None,
            context_files: Vec::new(),
            pack_manifest,
            auto_import_on_turn_end: false,
            gui_enabled: false,
            worker: false,
        },
    )
    .await
    .expect("start_new proxy");

    // Guest chỉ nói được về phiên của nó, dù bản ghi ghi tên phiên khác.
    proxy.take_activity(GuestActivity::Command {
        ts: SafeU64::new(42),
        record: json!({ "command": "ls", "session_id": "ses_khac", "sandbox": "job_only" }),
    });
    let command = commands.recv().await.expect("bản ghi lệnh");
    assert_eq!(command.ts, 42);
    assert_eq!(command.data["session_id"], session.id().as_str());
    assert_eq!(command.data["session_title"], "Phiên proxy test");
    assert_eq!(command.data["sandbox"], "vm");

    // 1) Lượt 1: chạy qua proxy, sự kiện vào event log host + sink đúng seq.
    let turn1 = proxy
        .turn_start("Hãy tạo tệp from_guest.txt".to_string(), Vec::new())
        .await
        .expect("turn_start 1");
    assert!(!turn1.as_str().is_empty());
    let state1 = wait_for_turn_completed_in_sink(&sink1, Duration::from_secs(20)).await;
    assert_eq!(state1, TurnState::Completed);

    let acked_after_turn1 = proxy.last_acked_seq();
    assert!(acked_after_turn1 > 0);
    let events_before_dup = read_log(&log_path).expect("read log").events.len();

    // 2) Kiểm tra idempotent: gửi lại cùng seq đã ghi KHÔNG được nhân đôi.
    let dup = GuestSessionUpdateNotification {
        seq: SafeU64::saturating(acked_after_turn1),
        notification: SessionUpdateNotification {
            session_id: session.id().clone(),
            seq: SafeU64::saturating(acked_after_turn1),
            update: SessionUpdate::AgentMessageChunk {
                item_id: windagent_types::ItemId::from("dup-item"),
                text: "khong duoc nhan doi".to_string(),
            },
        },
    };
    let ingested = proxy
        .ingest_session_update_for_test(dup)
        .await
        .expect("ingest dup");
    assert!(!ingested, "seq đã ghi phải bị bỏ qua");
    let events_after_dup = read_log(&log_path).expect("read log").events.len();
    assert_eq!(events_before_dup, events_after_dup);

    // 3) Mã ra: import_changes tạo ChangeSet trên workspace host.
    let report = proxy
        .import_changes(Some(turn1))
        .await
        .expect("import_changes");
    assert!(report.changeset_id.is_some(), "phải tạo ChangeSet");
    assert_eq!(report.applied, vec!["from_guest.txt".to_string()]);
    assert_eq!(
        std::fs::read_to_string(host_ws_dir.join("from_guest.txt")).expect("read imported"),
        "noi dung tao trong guest\n"
    );

    // 4) Mô phỏng TC-G7-011: bắt đầu lượt 2, ngắt proxy giữa lượt (KHÔNG đóng
    // guest-runtime), chờ lượt chạy xong trong guest, nạp lại Session + dựng
    // proxy mới → reattach → gateway/rotate + events/since bù đủ, không trùng.
    let turn2 = proxy
        .turn_start("Lượt hai chạy khi host ngắt".to_string(), Vec::new())
        .await
        .expect("turn_start 2");
    tokio::time::sleep(Duration::from_millis(120)).await;
    proxy.detach_host_only().await;
    transport.disconnect_subscriber().await;
    drop(proxy);
    let _ = session.close_without_hook().await;
    drop(session);

    // Chờ lượt 2 chạy xong hoàn toàn bên trong guest-runtime khi host vắng mặt.
    tokio::time::sleep(Duration::from_millis(1200)).await;

    let sink2 = RecordingSink::new();
    let reloaded = Session::load_with_options(
        SessionLoadParams {
            services: crate::sessions::services(),
            log_path: log_path.clone(),
            workspace: workspace.clone(),
            sink: Arc::clone(&sink2) as Arc<dyn UpdateSink>,
            workspace_sink: Arc::new(NoopWorkspaceSink),
        },
        true,
    )
    .await
    .expect("reload session preserving running turn");

    *mock_state.expected_token.lock().await = token_v2.to_string();
    let proxy2 = VmSessionProxy::reattach(
        Arc::clone(&transport) as Arc<dyn GuestRuntimeTransport>,
        Arc::clone(&reloaded),
        Arc::clone(&workspace),
        None,
        GuestAgentSettings::default(),
        GuestGatewayConfig {
            base_url: base_url.clone(),
            token: token_v2.to_string(),
            protocol: GuestGatewayProtocol::OpenaiChat,
        },
        None,
        false,
    )
    .await
    .expect("reattach proxy");

    assert!(
        proxy2.last_acked_seq() > acked_after_turn1,
        "phải bù được các sự kiện của lượt 2"
    );
    let turn2_completed_count = read_log(&log_path)
        .expect("read log after reattach")
        .events
        .iter()
        .filter(|rec| {
            matches!(
                &rec.event,
                windagent_session_api::log::StoredEvent::TurnCompleted(done)
                    if done.turn_id == turn2 && done.state == TurnState::Completed
            )
        })
        .count();
    assert_eq!(
        turn2_completed_count, 1,
        "lượt 2 phải có đúng 1 TurnCompleted(Completed), không trùng và không bị Interrupted"
    );
    let has_reply_text = sink2.snapshot().iter().any(|ev| {
        matches!(
            &ev.update,
            SessionUpdate::AgentMessageChunk { text, .. }
                if text.contains("Luot hai chay xong")
        )
    });
    assert!(
        has_reply_text,
        "sink mới phải nhận đủ nội dung bù của lượt 2"
    );

    // 5) Đóng phiên: gửi shutdown + detach_session(remove_data = false).
    proxy2.close(true).await.expect("close proxy");
    let detached = transport
        .detach_called
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert_eq!(detached.len(), 1);
    assert!(
        !detached[0].1,
        "Q-G7-18: không xóa thư mục phiên ngay khi đóng"
    );

    server_task.abort();
}

/// Máy ảo tắt giữa lượt: lượt kết thúc ngay phía host, gắn lại không báo xong
/// lần hai, và lượt sau vẫn được ghi dù guest mất phần cuối nhật ký.
#[tokio::test]
async fn may_ao_tat_giua_luot_thi_luot_dung_va_phien_chay_tiep_duoc() {
    let Some(bin) = local_guest_runtime_bin() else {
        eprintln!("bỏ qua: chưa có target/debug/windagent-guest-runtime");
        return;
    };
    let temp = tempfile::tempdir().expect("tempdir");
    let host_dir = temp.path().join("host-ws");
    let guest_root = temp.path().join("guest-root");
    std::fs::create_dir_all(&host_dir).expect("host ws");
    std::fs::create_dir_all(guest_root.join("work")).expect("guest work");
    let workspace = WorkspaceRegistry::new(ProfileRoot::new(temp.path().join("profile")))
        .open(&host_dir)
        .expect("open ws");
    let token = "test-lease";
    let (base_url, provider, server) = windagent_testkit::start_scripted_provider(
        token,
        vec![
            (Duration::from_secs(30), sse_text_reply("khong bao gio toi")),
            (Duration::ZERO, sse_text_reply("Da chay tiep.")),
        ],
    )
    .await;
    let gateway = GuestGatewayConfig {
        base_url,
        token: token.to_string(),
        protocol: GuestGatewayProtocol::OpenaiChat,
    };
    let model = ModelRef {
        provider_id: ProviderId::from("openai"),
        model_id: ModelId::from("mock-gpt"),
    };
    let sink = RecordingSink::new();
    let session = Session::create(SessionParams {
        services: crate::sessions::services(),
        workspace: workspace.clone(),
        model_ref: model.clone(),
        title: None,
        kind: SessionKind::Main,
        parent_session_id: None,
        sink: Arc::clone(&sink) as Arc<dyn UpdateSink>,
        workspace_sink: Arc::new(NoopWorkspaceSink),
        log_path: None,
        log_dir: None,
        record_workspace_id: None,
        context_window: Some(64_000),
        max_steps: Some(4),
        summary_model: None,
        mode: Some(SessionMode::Normal),
        context: None,
    })
    .await
    .expect("create session");
    let transport = LocalProcessTransport::new(bin, guest_root);
    let proxy = VmSessionProxy::start_new(
        Arc::clone(&transport) as Arc<dyn GuestRuntimeTransport>,
        VmSessionProxyInit {
            session: Arc::clone(&session),
            workspace: Arc::clone(&workspace),
            workspace_actor: None,
            vm_name: "default".to_string(),
            model_ref: model,
            title: None,
            mode: Some(SessionMode::Normal),
            settings: GuestAgentSettings::default(),
            gateway: gateway.clone(),
            lease: None,
            context_files: Vec::new(),
            pack_manifest: PackManifest::default(),
            auto_import_on_turn_end: false,
            gui_enabled: false,
            worker: false,
        },
    )
    .await
    .expect("start_new");
    let cut = proxy
        .turn_start("Lượt bị cắt".to_string(), Vec::new())
        .await
        .expect("turn_start");
    wait_until("lượt đang gọi model", || {
        matches!(session.turn(&cut), Ok(Some(_))) && provider.calls.load(Ordering::SeqCst) == 1
    })
    .await;
    assert!(!proxy.is_gone().await);

    transport.kill_child().await;
    let ended = wait_for_turn_completed_in_sink(&sink, Duration::from_secs(10)).await;
    assert_eq!(ended, TurnState::Interrupted);
    wait_until("kết nối cũ được coi là đã mất", || {
        proxy
            .rpc
            .try_lock()
            .is_ok_and(|rpc| rpc.as_ref().is_some_and(|client| client.is_gone()))
    })
    .await;
    let refused = proxy
        .turn_start("chưa nối lại".to_string(), Vec::new())
        .await;
    assert!(
        refused.is_err(),
        "tiến trình đã mất thì không nhận lượt mới"
    );

    // Guest mất phần cuối nhật ký: host đã ghi nhận xa hơn những gì guest còn.
    proxy
        .update_meta(|meta| meta.last_acked_seq += 1000)
        .expect("meta");
    proxy.detach_host_only().await;
    let again = VmSessionProxy::reattach(
        Arc::clone(&transport) as Arc<dyn GuestRuntimeTransport>,
        Arc::clone(&session),
        workspace,
        None,
        GuestAgentSettings::default(),
        gateway,
        None,
        false,
    )
    .await
    .expect("reattach");
    let next = again
        .turn_start("Lượt sau".to_string(), Vec::new())
        .await
        .expect("turn_start sau khi nối lại");
    wait_until(
        "lượt sau chạy xong",
        || matches!(session.turn(&next), Ok(Some(turn)) if turn.state == TurnState::Completed),
    )
    .await;
    let ends = sink
        .snapshot()
        .iter()
        .filter(|event| {
            matches!(&event.update, SessionUpdate::TurnCompleted { turn_id, .. } if *turn_id == cut)
        })
        .count();
    assert_eq!(ends, 1, "lượt bị cắt chỉ kết thúc một lần");
    again.close(true).await.expect("close");
    server.abort();
}

/// Sổ điều phối giả: ghi lại lời báo xong và tệp host đang có lúc đó.
struct DoneDesk {
    file: PathBuf,
    done: StdMutex<Option<(OrchDoneParams, Option<String>)>>,
}

impl OrchestrationWorkerService for DoneDesk {
    fn ask<'a>(
        &'a self,
        _caller: OrchWorkerCaller,
        _params: OrchAskParams,
    ) -> BoxFuture<'a, Result<OrchAskOutcome, String>> {
        Box::pin(async {
            Ok(OrchAskOutcome {
                message_id: "msg_1".into(),
            })
        })
    }

    fn note<'a>(
        &'a self,
        _caller: OrchWorkerCaller,
        _params: OrchNoteParams,
    ) -> BoxFuture<'a, Result<OrchTask, String>> {
        Box::pin(async { Err("invalid_params: không dùng".to_owned()) })
    }

    fn done<'a>(
        &'a self,
        _caller: OrchWorkerCaller,
        params: OrchDoneParams,
    ) -> BoxFuture<'a, Result<OrchWorkerDoneOutcome, String>> {
        Box::pin(async move {
            let outcome = OrchWorkerDoneOutcome {
                dispatch_id: "dsp_1".into(),
                outcome: params.outcome,
                state: OrchDispatchState::Completed,
                files_modified: Vec::new(),
                changeset_id: None,
                summary: params.summary.clone(),
                message_id: None,
            };
            let on_host = std::fs::read_to_string(&self.file).ok();
            *self.done.lock().expect("done") = Some((params, on_host));
            Ok(outcome)
        })
    }
}

#[tokio::test]
async fn worker_trong_may_ao_hoi_roi_bao_xong_kem_thay_doi() {
    let Some(bin) = local_guest_runtime_bin() else {
        eprintln!("bỏ qua: chưa có target/debug/windagent-guest-runtime");
        return;
    };
    let temp = tempfile::tempdir().expect("tempdir");
    let host_dir = temp.path().join("host-ws");
    let guest_root = temp.path().join("guest-root");
    std::fs::create_dir_all(&host_dir).expect("host ws");
    std::fs::create_dir_all(guest_root.join("work")).expect("guest work");
    let workspace = WorkspaceRegistry::new(ProfileRoot::new(temp.path().join("profile")))
        .open(&host_dir)
        .expect("open ws");
    let token = "test-lease";
    let write = json!({ "path": "ket_qua.txt", "content": "xong trong máy ảo\n" }).to_string();
    let done = json!({ "outcome": "succeeded", "summary": "Đã ghi tệp." }).to_string();
    let (base_url, _provider, server) = windagent_testkit::start_scripted_provider(
        token,
        vec![
            (
                Duration::ZERO,
                sse_tool_call(
                    "c1",
                    "orch_ask",
                    &json!({ "question": "Ghi tệp nào?" }).to_string(),
                ),
            ),
            (Duration::ZERO, sse_tool_call("c2", "write_file", &write)),
            (Duration::ZERO, sse_tool_call("c3", "orch_done", &done)),
        ],
    )
    .await;
    let model = ModelRef {
        provider_id: ProviderId::from("openai"),
        model_id: ModelId::from("mock-gpt"),
    };
    let session = Session::create(SessionParams {
        services: crate::sessions::services(),
        workspace: workspace.clone(),
        model_ref: model.clone(),
        title: None,
        kind: SessionKind::Main,
        parent_session_id: None,
        sink: RecordingSink::new() as Arc<dyn UpdateSink>,
        workspace_sink: Arc::new(NoopWorkspaceSink),
        log_path: None,
        log_dir: None,
        record_workspace_id: None,
        context_window: Some(64_000),
        max_steps: Some(8),
        summary_model: None,
        mode: Some(SessionMode::Normal),
        context: None,
    })
    .await
    .expect("create session");
    let desk = Arc::new(DoneDesk {
        file: host_dir.join("ket_qua.txt"),
        done: StdMutex::default(),
    });
    session
        .set_worker_orchestration_service(Arc::clone(&desk) as Arc<dyn OrchestrationWorkerService>)
        .expect("service");
    let proxy = VmSessionProxy::start_new(
        LocalProcessTransport::new(bin, guest_root) as Arc<dyn GuestRuntimeTransport>,
        VmSessionProxyInit {
            session: Arc::clone(&session),
            workspace,
            workspace_actor: None,
            vm_name: "default".to_string(),
            model_ref: model,
            title: None,
            mode: Some(SessionMode::Normal),
            settings: GuestAgentSettings::default(),
            gateway: GuestGatewayConfig {
                base_url,
                token: token.to_string(),
                protocol: GuestGatewayProtocol::OpenaiChat,
            },
            lease: None,
            context_files: Vec::new(),
            pack_manifest: PackManifest::default(),
            auto_import_on_turn_end: false,
            gui_enabled: false,
            worker: true,
        },
    )
    .await
    .expect("start_new");
    proxy
        .bind_worker(&GuestWorkerBindParams {
            run_id: "run_1".into(),
            task_id: "task_1".into(),
            task_title: "Ghi tệp".to_owned(),
            dispatch_id: "dsp_1".into(),
            depth: 1,
            kind: Some("code".to_owned()),
            effort: Some("high".to_owned()),
            stream_retries: 1,
            step_limit: SafeU64::new(20),
            token_limit: SafeU64::new(1_000_000),
        })
        .await
        .expect("bind");

    let asked = proxy
        .turn_start("Làm việc".to_owned(), Vec::new())
        .await
        .expect("lượt đầu");
    let ended = proxy.turn_ended(&asked).await.expect("lượt đầu xong");
    assert_eq!(ended.state, TurnState::Completed, "{ended:?}");
    assert!(session.worker_waiting(), "đã hỏi thì phải chờ trả lời");
    assert!(!session.worker_done_called());

    session.reset_worker_turn_flags();
    let turn = proxy
        .turn_start("Trả lời: ket_qua.txt".to_owned(), Vec::new())
        .await
        .expect("lượt hai");
    let ended = proxy.turn_ended(&turn).await.expect("lượt hai xong");
    assert_eq!(ended.state, TurnState::Completed, "{ended:?}");
    assert!(session.worker_done_called());
    let (done, on_host) = desk.done.lock().expect("done").take().expect("đã báo xong");
    assert_eq!(done.summary, "Đã ghi tệp.");
    assert_eq!(
        on_host.as_deref(),
        Some("xong trong máy ảo\n"),
        "thay đổi phải về host trước khi việc được coi là xong"
    );

    proxy.close(true).await.expect("close");
    assert!(!lives_in_shared_vm(session.log_path()));
    server.abort();
}

async fn wait_until(what: &str, done: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "quá hạn chờ: {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[test]
fn metadata_path_dat_canh_jsonl_va_roundtrip() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("sess-abc.jsonl");
    let meta_path = metadata_path_for(&log);
    assert_eq!(meta_path, dir.path().join("sess-abc.vm_proxy.json"));
    assert!(!has_proxy_metadata(&log));

    let meta = VmProxyMetadata {
        version: 1,
        session_id: "sess-abc".to_string(),
        vm_name: "default".to_string(),
        workspace_root: r"D:\repo".to_string(),
        model_ref: ModelRef {
            provider_id: ProviderId::from("openai"),
            model_id: ModelId::from("gpt-4.1"),
        },
        last_acked_seq: 42,
        exec_id: Some("exec-7".to_string()),
        pack_manifest: PackManifest::default(),
        closed: false,
        gui_enabled: false,
        worker: false,
    };
    save_proxy_metadata(&meta_path, &meta).expect("save");
    assert!(has_proxy_metadata(&log));
    let loaded = read_proxy_metadata(&log).expect("read").expect("some");
    assert_eq!(loaded.last_acked_seq, 42);
    assert_eq!(loaded.exec_id.as_deref(), Some("exec-7"));
    assert_eq!(loaded.vm_name, "default");
}

#[test]
fn dinh_tuyen_theo_loai_phien_proxy_metadata_hay_duong_cu() {
    assert_eq!(
        resolve_shared_vm(Some("agent-a"), Some("agent-b")),
        Some("agent-a".to_string()),
        "proxy đang nạp thắng metadata"
    );
    assert_eq!(
        resolve_shared_vm(None, Some("agent-b")),
        Some("agent-b".to_string()),
        "chỉ có metadata bền vẫn vào đường dùng chung"
    );
    assert_eq!(
        resolve_shared_vm(None, None),
        None,
        "không có gì → đường cũ"
    );
}

#[test]
fn changes_export_anh_xa_thanh_vm_file_change_da_sap_xep() {
    let entries = vec![
        GuestChangeEntry {
            rel: "src/b.txt".to_string(),
            kind: GuestChangeKind::Modified,
            sha256: None,
            size: SafeU64::new(12),
            mode: 0o644,
            content_omitted: false,
        },
        GuestChangeEntry {
            rel: "a.txt".to_string(),
            kind: GuestChangeKind::Added,
            sha256: None,
            size: SafeU64::new(3),
            mode: 0o644,
            content_omitted: false,
        },
        GuestChangeEntry {
            rel: "old.txt".to_string(),
            kind: GuestChangeKind::Deleted,
            sha256: None,
            size: SafeU64::new(0),
            mode: 0,
            content_omitted: true,
        },
    ];
    let files = entries_to_file_changes(&entries);
    assert_eq!(
        files
            .iter()
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>(),
        vec!["a.txt", "old.txt", "src/b.txt"]
    );
    assert_eq!(files[0].change, VmFileChangeKind::Added);
    assert_eq!(files[0].guest_size.map(|v| v.get()), Some(3));
    assert_eq!(files[1].change, VmFileChangeKind::Deleted);
    assert_eq!(files[1].guest_size, None);
    assert_eq!(files[2].change, VmFileChangeKind::Modified);
}

#[tokio::test]
async fn resolve_concrete_model_auto_uses_auto_resolver_not_fallback_chain() {
    use windagent_gateway_api::{AutoModelSettings, BreakerSettings, ModelTiers, RoutingSettings};

    use crate::base::paths::HostPaths;

    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let app_dir = base.join(windagent_types::Profile::Dev.app_identifier());
    let catalog_dir = app_dir.join("catalog");
    let config_dir = app_dir.join("config");
    std::fs::create_dir_all(&catalog_dir).expect("catalog dir");
    std::fs::create_dir_all(&config_dir).expect("config dir");
    let catalog = json!({
        "providers": [
            { "id": "mock", "name": "Mock", "protocol": "openai_chat", "base_url": "http://127.0.0.1:1/v1", "auth": "none" }
        ],
        "models": [
            { "provider_id": "mock", "model_id": "catalog-model:free", "display_name": "Catalog", "context_window": 128000, "supports_tools": true }
        ]
    });
    std::fs::write(catalog_dir.join("models.user.json"), catalog.to_string())
        .expect("write catalog");
    let catalog_model = ModelRef {
        provider_id: ProviderId::from("mock"),
        model_id: ModelId::from("catalog-model:free"),
    };
    let mut settings = crate::base::settings::default_settings();
    settings.default_model = Some(ModelRef::auto());
    settings.routing = Some(RoutingSettings {
        free_first: true,
        fallback_chain: vec![ModelRef {
            provider_id: ProviderId::from("chain"),
            model_id: ModelId::from("chain-model"),
        }],
        breaker: BreakerSettings {
            failures: SafeU64::new(5),
            window_s: SafeU64::new(60),
            cooldown_s: SafeU64::new(60),
        },
        policy: None,
    });
    settings.auto_model = Some(AutoModelSettings {
        classifier: None,
        deadline_ms: SafeU64::new(400),
        tiers: ModelTiers {
            light: vec![catalog_model.clone()],
            standard: Vec::new(),
            strong: Vec::new(),
        },
    });
    let profile_root = ProfileRoot::new(app_dir);
    crate::base::settings::save_settings(&profile_root, &settings).expect("save settings");
    let paths = HostPaths::from_root(windagent_types::Profile::Dev, base).expect("paths");
    let state = HostState::new(paths).expect("HostState::new");
    let resolved = resolve_concrete_model(&state, &ModelRef::auto())
        .await
        .expect("resolved auto model");
    assert_eq!(resolved, catalog_model);
}

#[test]
fn find_guest_runtime_bin_uu_tien_bien_moi_truong() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fake_bin = dir.path().join("windagent-guest-runtime");
    std::fs::write(&fake_bin, b"elf").expect("write");
    let root = VmRoot::new(dir.path().to_path_buf());
    // Kiểm tra đường dẫn `<data_root>/bin/windagent-guest-runtime` khi không đặt env.
    if std::env::var(GUEST_RUNTIME_BIN_ENV).is_err() {
        let bin_dir = dir.path().join("bin");
        std::fs::create_dir_all(&bin_dir).expect("mkdir");
        std::fs::write(bin_dir.join(GUEST_RUNTIME_BIN_NAME), b"elf").expect("write");
        let found = find_guest_runtime_binary(&root).expect("find");
        assert!(found.is_file());
    }
}
