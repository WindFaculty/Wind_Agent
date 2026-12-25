//! Test tích hợp JSON-RPC cho `windagent-guest-runtime serve` (P4, chạy trên
//! Windows host không cần VM).
//!
//! Sinh tiến trình con `windagent-guest-runtime serve` kết nối tới một server
//! HTTP `axum` giả lập OpenAI `/v1/chat/completions`, kiểm tra:
//! - `initialize` (kèm `context_files`) → `ping` → `turn/start`
//! - Mô hình giả gọi `write_file` rồi trả lời kết thúc lượt
//! - Dãy `session/update` (và `workspace/update`) có `seq` tăng nghiêm ngặt
//! - Tệp được ghi đúng vào `<root>/work`
//! - `events/since { seq: 0 }` trả đủ sự kiện khớp 100% những gì nhận trên stdout
//! - `session/set_mode`, `session/set_model`, `gateway/rotate`, `shutdown`
//! - `resume: true` mở lại từ journal và tiếp tục `seq` đơn điệu.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use windagent_agent_api::guest::{
    GUEST_CONTENT_CHUNK_BYTES, GUEST_RUNTIME_PROTOCOL_VERSION, GuestActivity, GuestAgentSettings,
    GuestBaseFile, GuestChangeChunk, GuestChangeKind, GuestChangesExportParams,
    GuestChangesExportResult, GuestContentReadParams, GuestContentReadResult, GuestContextFile,
    GuestEventsSinceParams, GuestEventsSinceResult, GuestGatewayConfig, GuestGatewayProtocol,
    GuestGatewayRotateParams, GuestGatewayRotateResult, GuestGuiLeaseHolder, GuestGuiLeaseParams,
    GuestGuiLeaseResult, GuestInitializeParams, GuestInitializeResult, GuestJournalEvent,
    GuestPingResult, GuestSessionSetGuiParams, GuestSessionSetGuiResult, GuestSessionSetModeParams,
    GuestSessionSetModeResult, GuestSessionSetModelParams, GuestSessionSetModelResult,
    GuestSessionUpdateNotification, GuestShutdownParams, GuestShutdownResult, GuestTurnStartParams,
    GuestTurnStartResult, GuestWorkspaceUpdateNotification, HUMAN_CONTROLS_REASON,
};
use windagent_disk::{ObjectStore, ProfileRoot};
use windagent_session_api::{SessionMode, SessionUpdate, ToolStatus, TurnState};
use windagent_text::decode_base64;
use windagent_types::{ContentRef, ModelId, ModelRef, ProviderId, SafeU64, SessionId};

fn sse_tool_call(call_id: &str, tool_name: &str, args_json: &str) -> String {
    let chunk1 = json!({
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
    let chunk2 = json!({
        "id": "cmpl-tool",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "tool_calls"
        }]
    });
    format!("data: {chunk1}\n\ndata: {chunk2}\n\ndata: [DONE]\n\n")
}

fn sse_text_reply(text: &str) -> String {
    let chunk1 = json!({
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
    let chunk2 = json!({
        "id": "cmpl-text",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "stop"
        }]
    });
    format!("data: {chunk1}\n\ndata: {chunk2}\n\ndata: [DONE]\n\n")
}

struct RpcClient {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    received_events: Vec<GuestJournalEvent>,
    received_chunks: Vec<GuestChangeChunk>,
    activities: Vec<GuestActivity>,
}

impl RpcClient {
    fn spawn(session_id: &str, root: &Path) -> Self {
        Self::spawn_with_env(session_id, root, &[])
    }

    fn spawn_with_env(session_id: &str, root: &Path, extra_env: &[(&str, &str)]) -> Self {
        let bin = env!("CARGO_BIN_EXE_windagent-guest-runtime");
        let mut command = Command::new(bin);
        command.args([
            "serve",
            "--session",
            session_id,
            "--root",
            &root.display().to_string(),
        ]);
        for (key, value) in extra_env {
            command.env(key, value);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("spawn windagent-guest-runtime serve");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        Self {
            child,
            stdin,
            stdout,
            next_id: 1,
            received_events: Vec::new(),
            received_chunks: Vec::new(),
            activities: Vec::new(),
        }
    }

    async fn send_request(&mut self, method: &str, params: Value) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let line = serde_json::to_string(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .expect("encode request");
        self.stdin
            .write_all(line.as_bytes())
            .await
            .expect("write request");
        self.stdin.write_all(b"\n").await.expect("write newline");
        self.stdin.flush().await.expect("flush stdin");
        id
    }

    async fn read_frame(&mut self) -> Value {
        let mut line = String::new();
        let n = tokio::time::timeout(Duration::from_secs(30), self.stdout.read_line(&mut line))
            .await
            .expect("timeout đọc dòng stdout")
            .expect("read_line stdout");
        assert!(n > 0, "guest-runtime đóng stdout bất ngờ");
        serde_json::from_str::<Value>(line.trim())
            .unwrap_or_else(|err| panic!("dòng stdout không phải JSON ({err}): {line:?}"))
    }

    fn record_notification(&mut self, frame: &Value) {
        let Some(method) = frame.get("method").and_then(Value::as_str) else {
            return;
        };
        let params = frame.get("params").cloned().unwrap_or(Value::Null);
        match method {
            "session/update" => {
                let parsed: GuestSessionUpdateNotification =
                    serde_json::from_value(params).expect("parse session/update");
                self.received_events
                    .push(GuestJournalEvent::SessionUpdate(parsed));
            }
            "workspace/update" => {
                let parsed: GuestWorkspaceUpdateNotification =
                    serde_json::from_value(params).expect("parse workspace/update");
                self.received_events
                    .push(GuestJournalEvent::WorkspaceUpdate(parsed));
            }
            "runtime/notice" => {
                eprintln!("runtime/notice: {params}");
            }
            "changes/chunk" => {
                let parsed: GuestChangeChunk =
                    serde_json::from_value(params).expect("parse changes/chunk");
                self.received_chunks.push(parsed);
            }
            "activity/add" => {
                self.activities
                    .push(serde_json::from_value(params).expect("parse activity/add"));
            }
            other => panic!("thông báo lạ từ guest-runtime: {other}"),
        }
    }

    async fn call_raw(&mut self, method: &str, params: Value) -> Value {
        let id = self.send_request(method, params).await;
        loop {
            let frame = self.read_frame().await;
            if frame.get("id").and_then(Value::as_u64) == Some(id) {
                return frame;
            }
            self.record_notification(&frame);
        }
    }

    async fn call<P: serde::Serialize, R: serde::de::DeserializeOwned>(
        &mut self,
        method: &str,
        params: &P,
    ) -> R {
        let frame = self
            .call_raw(method, serde_json::to_value(params).expect("to_value"))
            .await;
        if let Some(error) = frame.get("error") {
            panic!("RPC {method} trả lỗi: {error}");
        }
        serde_json::from_value(frame["result"].clone())
            .unwrap_or_else(|err| panic!("không giải mã kết quả {method} ({err}): {frame}"))
    }

    async fn wait_turn_completed(&mut self, expected_turn_id: &str) -> TurnState {
        loop {
            let frame = self.read_frame().await;
            self.record_notification(&frame);
            if let Some(GuestJournalEvent::SessionUpdate(ev)) = self.received_events.last()
                && let SessionUpdate::TurnCompleted {
                    turn_id,
                    state,
                    error,
                    ..
                } = &ev.notification.update
                && turn_id.as_str() == expected_turn_id
            {
                if let Some(err) = error {
                    eprintln!("TurnCompleted error={err}");
                }
                return *state;
            }
        }
    }

    async fn wait_exit(mut self) -> std::process::ExitStatus {
        tokio::time::timeout(Duration::from_secs(10), self.child.wait())
            .await
            .expect("timeout chờ tiến trình con thoát")
            .expect("wait child")
    }
}

#[tokio::test]
async fn rpc_serve_full_turn_write_file_and_events_since() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().join("agent-root");
    let session_id = "sess-rpc-1";
    let token_v1 = "lease-token-v1-secret";
    let token_v2 = "lease-token-v2-rotated";

    let write_args = serde_json::to_string(&json!({
        "path": "hello.txt",
        "content": "xin chao tu guest runtime\n",
    }))
    .expect("args json");
    let (base_url, mock_state, server_task) = windagent_testkit::start_scripted_provider(
        token_v1,
        vec![
            (
                Duration::ZERO,
                sse_tool_call("call_write_1", "write_file", &write_args),
            ),
            (
                Duration::ZERO,
                sse_text_reply("Da ghi tep hello.txt thanh cong."),
            ),
            (
                Duration::ZERO,
                sse_text_reply("Luot thu hai sau khi rotate va resume thanh cong."),
            ),
        ],
    )
    .await;

    // 1) Khởi chạy lần 1: initialize -> turn/start -> nhận stream -> kiểm tra tệp + events/since -> rotate -> shutdown.
    let mut client = RpcClient::spawn(session_id, &root);
    let init: GuestInitializeResult = client
        .call(
            "initialize",
            &GuestInitializeParams {
                protocol_version: GUEST_RUNTIME_PROTOCOL_VERSION,
                session_id: SessionId::from(session_id),
                model_ref: ModelRef {
                    provider_id: ProviderId::from("openai"),
                    model_id: ModelId::from("mock-gpt"),
                },
                title: Some("Phiên tích hợp P4".to_string()),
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
                context_files: vec![GuestContextFile {
                    path: "AGENTS.md".to_string(),
                    content: "# Quy tắc thử nghiệm\nLuôn trả lời ngắn gọn.\n".to_string(),
                }],
                resume: false,
            },
        )
        .await;
    assert!(init.guest_version.starts_with("windagent-guest-runtime "));
    assert_eq!(init.seq_head.get(), 0);

    let pong: GuestPingResult = client.call("ping", &json!({})).await;
    assert!(pong.pong);

    let started: GuestTurnStartResult = client
        .call(
            "turn/start",
            &GuestTurnStartParams {
                prompt: "Hãy tạo tệp hello.txt".to_string(),
                attachments: Vec::new(),
            },
        )
        .await;
    let final_state = client.wait_turn_completed(started.turn_id.as_str()).await;
    assert_eq!(final_state, TurnState::Completed);

    // Kiểm tra tệp được ghi đúng trong `<root>/work` và AGENTS.md được chép vào.
    let written = std::fs::read_to_string(root.join("work").join("hello.txt"))
        .expect("đọc tệp hello.txt trong <root>/work");
    assert_eq!(written, "xin chao tu guest runtime\n");
    let agents_md = std::fs::read_to_string(root.join("work").join("AGENTS.md"))
        .expect("đọc AGENTS.md từ context_files");
    assert!(agents_md.contains("Quy tắc thử nghiệm"));

    // Kiểm tra chuỗi seq tăng nghiêm ngặt và có đủ các loại update chính.
    assert!(!client.received_events.is_empty());
    let mut prev_seq = 0u64;
    let mut saw_tool_call = false;
    let mut saw_message_chunk = false;
    let mut saw_turn_completed = false;
    for ev in &client.received_events {
        assert!(
            ev.seq() > prev_seq,
            "seq không tăng nghiêm ngặt: prev={prev_seq}, cur={}",
            ev.seq()
        );
        prev_seq = ev.seq();
        if let GuestJournalEvent::SessionUpdate(su) = ev {
            match &su.notification.update {
                SessionUpdate::ToolCall { tool, .. } if tool == "write_file" => {
                    saw_tool_call = true;
                }
                SessionUpdate::AgentMessageChunk { text, .. } if text.contains("hello.txt") => {
                    saw_message_chunk = true;
                }
                SessionUpdate::TurnCompleted { state, .. } if *state == TurnState::Completed => {
                    saw_turn_completed = true;
                }
                _ => {}
            }
        }
    }
    assert!(saw_tool_call, "thiếu ToolCall write_file");
    assert!(saw_message_chunk, "thiếu AgentMessageChunk");
    assert!(saw_turn_completed, "thiếu TurnCompleted");

    // `events/since { seq: 0 }` phải khớp toàn bộ sự kiện đã nhận trên stdout.
    let replay: GuestEventsSinceResult = client
        .call(
            "events/since",
            &GuestEventsSinceParams {
                seq: SafeU64::new(0),
            },
        )
        .await;
    assert_eq!(replay.seq_head.get(), prev_seq);
    assert_eq!(replay.events, client.received_events);

    // Kiểm tra các phương thức điều khiển: set_mode, set_model, gateway/rotate.
    let mode_res: GuestSessionSetModeResult = client
        .call(
            "session/set_mode",
            &GuestSessionSetModeParams {
                mode: SessionMode::Normal,
            },
        )
        .await;
    assert_eq!(mode_res.mode, SessionMode::Normal);

    let model_res: GuestSessionSetModelResult = client
        .call(
            "session/set_model",
            &GuestSessionSetModelParams {
                model_ref: ModelRef {
                    provider_id: ProviderId::from("openai"),
                    model_id: ModelId::from("mock-gpt-2"),
                },
            },
        )
        .await;
    assert_eq!(model_res.model_ref.model_id.as_str(), "mock-gpt-2");

    *mock_state.expected_token.lock().await = token_v2.to_string();
    let rot: GuestGatewayRotateResult = client
        .call(
            "gateway/rotate",
            &GuestGatewayRotateParams {
                base_url: base_url.clone(),
                token: token_v2.to_string(),
                protocol: None,
            },
        )
        .await;
    assert!(rot.rotated);

    let shut: GuestShutdownResult = client
        .call("shutdown", &GuestShutdownParams { graceful: true })
        .await;
    assert!(shut.ok);
    let seq_after_run1 = client
        .received_events
        .last()
        .map(GuestJournalEvent::seq)
        .unwrap_or(0);
    let status = client.wait_exit().await;
    assert!(status.success(), "guest-runtime thoát lỗi: {status}");

    // 2) Khởi động lại với `resume: true`: seq_head giữ nguyên và tiếp tục tăng.
    let mut client2 = RpcClient::spawn(session_id, &root);
    let init2: GuestInitializeResult = client2
        .call(
            "initialize",
            &GuestInitializeParams {
                protocol_version: GUEST_RUNTIME_PROTOCOL_VERSION,
                session_id: SessionId::from(session_id),
                model_ref: ModelRef {
                    provider_id: ProviderId::from("openai"),
                    model_id: ModelId::from("mock-gpt-2"),
                },
                title: None,
                mode: None,
                settings: GuestAgentSettings::default(),
                gateway: GuestGatewayConfig {
                    base_url,
                    token: token_v2.to_string(),
                    protocol: GuestGatewayProtocol::OpenaiChat,
                },
                context_files: Vec::new(),
                resume: true,
            },
        )
        .await;
    assert!(init2.seq_head.get() >= seq_after_run1);

    let started2: GuestTurnStartResult = client2
        .call(
            "turn/start",
            &GuestTurnStartParams {
                prompt: "Tiếp tục sau khi resume".to_string(),
                attachments: Vec::new(),
            },
        )
        .await;
    let state2 = client2.wait_turn_completed(started2.turn_id.as_str()).await;
    assert_eq!(state2, TurnState::Completed);
    assert!(
        client2
            .received_events
            .iter()
            .all(|ev| ev.seq() > seq_after_run1),
        "sự kiện sau resume phải có seq > seq_head trước đó"
    );

    let replay2: GuestEventsSinceResult = client2
        .call(
            "events/since",
            &GuestEventsSinceParams {
                seq: SafeU64::saturating(seq_after_run1),
            },
        )
        .await;
    assert_eq!(replay2.events, client2.received_events);

    let shut2: GuestShutdownResult = client2
        .call("shutdown", &GuestShutdownParams { graceful: true })
        .await;
    assert!(shut2.ok);
    let status2 = client2.wait_exit().await;
    assert!(status2.success());

    server_task.abort();
}

#[tokio::test]
async fn rpc_gui_lease_human_rejects_gui_act_cua_driver_gia() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().join("agent-gui-lease");
    let session_id = "sess-gui-lease";
    let token = "lease-gui-lease";
    let fake_driver = temp.path().join(if cfg!(windows) {
        "fake-cua-driver.cmd"
    } else {
        "fake-cua-driver.sh"
    });
    let script = if cfg!(windows) {
        "@echo off\r\necho {\"windows\":[]}\r\nexit /b 0\r\n"
    } else {
        "#!/bin/sh\nprintf '%s\\n' '{\"windows\":[]}'\n"
    };
    std::fs::write(&fake_driver, script).expect("write fake cua-driver");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&fake_driver).expect("meta").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_driver, perms).expect("chmod fake cua-driver");
    }
    let observe_args = "{}".to_string();
    let act_args = serde_json::to_string(&json!({
        "action": "click",
        "pid": 123,
        "window_id": 1,
        "x": 10,
        "y": 20,
    }))
    .expect("args");
    let (base_url, _mock_state, server_task) = windagent_testkit::start_scripted_provider(
        token,
        vec![
            (
                Duration::ZERO,
                sse_tool_call("call_gui_observe", "gui_observe", &observe_args),
            ),
            (
                Duration::ZERO,
                sse_text_reply("gui_observe chạy với cua-driver giả."),
            ),
            (
                Duration::ZERO,
                sse_tool_call("call_gui_blocked", "gui_act", &act_args),
            ),
            (
                Duration::ZERO,
                sse_text_reply("gui_act bị từ chối khi người dùng giữ quyền điều khiển."),
            ),
        ],
    )
    .await;
    let driver_env = fake_driver.to_string_lossy().into_owned();
    let mut client = RpcClient::spawn_with_env(
        session_id,
        &root,
        &[("WINDAGENT_CUA_DRIVER_BIN", driver_env.as_str())],
    );
    let _init: GuestInitializeResult = client
        .call(
            "initialize",
            &GuestInitializeParams {
                protocol_version: GUEST_RUNTIME_PROTOCOL_VERSION,
                session_id: SessionId::from(session_id),
                model_ref: ModelRef {
                    provider_id: ProviderId::from("openai"),
                    model_id: ModelId::from("mock-gpt"),
                },
                title: None,
                mode: None,
                settings: GuestAgentSettings::default(),
                gateway: GuestGatewayConfig {
                    base_url,
                    token: token.to_string(),
                    protocol: GuestGatewayProtocol::OpenaiChat,
                },
                context_files: Vec::new(),
                resume: false,
            },
        )
        .await;
    let gui: GuestSessionSetGuiResult = client
        .call(
            "session/set_gui",
            &GuestSessionSetGuiParams {
                enabled: true,
                display: Some(":1".to_string()),
                socket: Some("/agents/sess-gui-lease/run/cua-driver.sock".to_string()),
            },
        )
        .await;
    assert!(gui.enabled);
    let observe_started: GuestTurnStartResult = client
        .call(
            "turn/start",
            &GuestTurnStartParams {
                prompt: "Quan sát GUI với cua-driver giả".to_string(),
                attachments: Vec::new(),
            },
        )
        .await;
    assert_eq!(
        client
            .wait_turn_completed(observe_started.turn_id.as_str())
            .await,
        TurnState::Completed
    );
    let observed = client.received_events.iter().find_map(|ev| {
        if let GuestJournalEvent::SessionUpdate(su) = ev
            && let SessionUpdate::ToolCallUpdate {
                tool_call_id,
                status,
                output_preview,
                ..
            } = &su.notification.update
            && tool_call_id.as_str() == "call_gui_observe"
        {
            return Some((*status, output_preview.clone()));
        }
        None
    });
    assert_eq!(
        observed.as_ref().map(|(status, _)| *status),
        Some(ToolStatus::Completed),
        "gui_observe phải chạy qua cua-driver giả: {observed:?}"
    );
    assert!(
        observed
            .and_then(|(_, preview)| preview)
            .is_some_and(|preview| preview.contains("windows")),
        "kết quả gui_observe phải có danh sách cửa sổ"
    );

    let lease: GuestGuiLeaseResult = client
        .call(
            "gui/lease",
            &GuestGuiLeaseParams {
                holder: GuestGuiLeaseHolder::Human,
            },
        )
        .await;
    assert_eq!(lease.holder, GuestGuiLeaseHolder::Human);

    let started: GuestTurnStartResult = client
        .call(
            "turn/start",
            &GuestTurnStartParams {
                prompt: "Thử click khi người dùng đang điều khiển".to_string(),
                attachments: Vec::new(),
            },
        )
        .await;
    let state = client.wait_turn_completed(started.turn_id.as_str()).await;
    assert_eq!(state, TurnState::Completed);

    let mut saw_blocked = false;
    for ev in &client.received_events {
        if let GuestJournalEvent::SessionUpdate(su) = ev
            && let SessionUpdate::ToolCallUpdate {
                tool_call_id,
                status,
                output_preview,
                ..
            } = &su.notification.update
            && tool_call_id.as_str() == "call_gui_blocked"
            && *status == ToolStatus::Failed
            && output_preview
                .as_deref()
                .is_some_and(|preview| preview.contains(HUMAN_CONTROLS_REASON))
        {
            saw_blocked = true;
        }
    }
    assert!(
        saw_blocked,
        "gui_act phải bị từ chối với HUMAN_CONTROLS_REASON khi lease human: {:?}",
        client.received_events
    );

    let released: GuestGuiLeaseResult = client
        .call(
            "gui/lease",
            &GuestGuiLeaseParams {
                holder: GuestGuiLeaseHolder::Agent,
            },
        )
        .await;
    assert_eq!(released.holder, GuestGuiLeaseHolder::Agent);

    let shut: GuestShutdownResult = client
        .call("shutdown", &GuestShutdownParams { graceful: true })
        .await;
    assert!(shut.ok);
    let status = client.wait_exit().await;
    assert!(status.success());
    server_task.abort();
}

#[tokio::test]
async fn rpc_initialize_rejects_auto_model_ref() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().join("agent-auto");
    let mut client = RpcClient::spawn("sess-auto", &root);

    let frame = client
        .call_raw(
            "initialize",
            serde_json::to_value(GuestInitializeParams {
                protocol_version: GUEST_RUNTIME_PROTOCOL_VERSION,
                session_id: SessionId::from("sess-auto"),
                model_ref: ModelRef {
                    provider_id: ProviderId::from("auto"),
                    model_id: ModelId::from("auto"),
                },
                title: None,
                mode: None,
                settings: GuestAgentSettings::default(),
                gateway: GuestGatewayConfig {
                    base_url: "http://127.0.0.1:18080/v1".to_string(),
                    token: "tok".to_string(),
                    protocol: GuestGatewayProtocol::OpenaiChat,
                },
                context_files: Vec::new(),
                resume: false,
            })
            .expect("serialize"),
        )
        .await;
    assert_eq!(frame["error"]["code"].as_i64(), Some(-32602));

    let shut: GuestShutdownResult = client
        .call("shutdown", &GuestShutdownParams { graceful: false })
        .await;
    assert!(shut.ok);
    let status = client.wait_exit().await;
    assert!(status.success());
}

#[tokio::test]
async fn rpc_changes_export_streams_chunks_and_manifest() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().join("agent-export");
    let work = root.join("work");
    std::fs::create_dir_all(work.join("src")).expect("work/src");
    std::fs::create_dir_all(work.join("target/debug")).expect("work/target");
    std::fs::create_dir_all(work.join(".git")).expect("work/.git");

    std::fs::write(work.join("src/new.rs"), "fn hello() {}\n").expect("write new.rs");
    std::fs::write(work.join("target/debug/out"), "ignored").expect("write target");
    std::fs::write(work.join(".git/config"), "[core]\n").expect("write git");

    let mut client = RpcClient::spawn("sess-export", &root);
    let exported: GuestChangesExportResult = client
        .call(
            "changes/export",
            &GuestChangesExportParams {
                base_files: vec![GuestBaseFile {
                    rel: "src/removed.rs".to_string(),
                    sha256: "0000000000000000000000000000000000000000000000000000000000000000"
                        .to_string(),
                }],
                chunk_bytes: Some(SafeU64::new(6)),
                export_id: Some("exp-rpc-1".to_string()),
            },
        )
        .await;

    assert_eq!(exported.export_id.as_deref(), Some("exp-rpc-1"));
    assert_eq!(exported.entries.len(), 2);
    assert_eq!(exported.entries[0].rel, "src/new.rs");
    assert_eq!(exported.entries[0].kind, GuestChangeKind::Added);
    assert!(!exported.entries[0].content_omitted);
    assert_eq!(exported.entries[1].rel, "src/removed.rs");
    assert_eq!(exported.entries[1].kind, GuestChangeKind::Deleted);
    assert!(exported.entries[1].content_omitted);

    let mut content = Vec::new();
    for chunk in &client.received_chunks {
        assert_eq!(chunk.export_id.as_deref(), Some("exp-rpc-1"));
        assert_eq!(chunk.rel, "src/new.rs");
        content.extend(decode_base64(&chunk.data_base64).expect("decode chunk"));
    }
    assert_eq!(content, b"fn hello() {}\n");
    assert!(client.received_chunks.last().expect("chunk").eof);

    let shut: GuestShutdownResult = client
        .call("shutdown", &GuestShutdownParams { graceful: false })
        .await;
    assert!(shut.ok);
    let status = client.wait_exit().await;
    assert!(status.success());
}

#[tokio::test]
async fn rpc_content_read_returns_a_stored_blob_in_parts() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().join("agent-content");
    let stored: Vec<u8> = (0..GUEST_CONTENT_CHUNK_BYTES + 7)
        .map(|at| (at % 251) as u8)
        .collect();
    let hash = ObjectStore::new(&ProfileRoot::new(root.join("home/.windagent")))
        .put_bytes(&stored)
        .expect("put");
    let ask = |content_ref: &str, offset: usize| GuestContentReadParams {
        content_ref: ContentRef::from(content_ref),
        offset: SafeU64::new(offset as u64),
    };

    let mut client = RpcClient::spawn("sess-content", &root);
    let mut read = Vec::new();
    for expected in [GUEST_CONTENT_CHUNK_BYTES, 7, 0] {
        let part: GuestContentReadResult = client
            .call("content/read", &ask(hash.as_str(), read.len()))
            .await;
        assert_eq!(part.total_bytes.get(), stored.len() as u64);
        let bytes = decode_base64(&part.data_base64).expect("base64");
        assert_eq!(bytes.len(), expected);
        read.extend(bytes);
    }
    assert_eq!(read, stored);

    // Mã lạ và đường dẫn trá hình đều chỉ là "không có".
    for bad in ["0".repeat(64), "../../work/secret".to_string()] {
        let params = serde_json::to_value(ask(&bad, 0)).expect("params");
        let reply = client.call_raw("content/read", params).await;
        assert_eq!(reply["error"]["code"], -32004, "{reply}");
    }

    let shut: GuestShutdownResult = client
        .call("shutdown", &GuestShutdownParams { graceful: false })
        .await;
    assert!(shut.ok);
    assert!(client.wait_exit().await.success());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn rpc_serve_runs_bash_and_rejects_pwsh_on_linux() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().join("agent-linux-sh");
    let session_id = "sess-linux-sh";
    let token = "lease-linux-sh";

    let bash_args = serde_json::to_string(&json!({
        "command": "echo linux-bash-ok"
    }))
    .expect("bash args");
    let pwsh_args = serde_json::to_string(&json!({
        "command": "Write-Output nope",
        "shell": "pwsh"
    }))
    .expect("pwsh args");

    let (base_url, mock_state, server_task) = windagent_testkit::start_scripted_provider(
        token,
        vec![
            (
                Duration::ZERO,
                sse_tool_call("call_bash", "run_command", &bash_args),
            ),
            (
                Duration::ZERO,
                sse_tool_call("call_pwsh", "run_command", &pwsh_args),
            ),
            (
                Duration::ZERO,
                sse_text_reply("Da chay bash va xac nhan pwsh bi tu choi."),
            ),
        ],
    )
    .await;

    let mut client = RpcClient::spawn(session_id, &root);
    let _init: GuestInitializeResult = client
        .call(
            "initialize",
            &GuestInitializeParams {
                protocol_version: GUEST_RUNTIME_PROTOCOL_VERSION,
                session_id: SessionId::from(session_id),
                model_ref: ModelRef {
                    provider_id: ProviderId::from("openai"),
                    model_id: ModelId::from("mock-gpt"),
                },
                title: None,
                mode: None,
                settings: GuestAgentSettings::default(),
                gateway: GuestGatewayConfig {
                    base_url,
                    token: token.to_string(),
                    protocol: GuestGatewayProtocol::OpenaiChat,
                },
                context_files: Vec::new(),
                resume: false,
            },
        )
        .await;

    let started: GuestTurnStartResult = client
        .call(
            "turn/start",
            &GuestTurnStartParams {
                prompt: "Chạy bash và thử pwsh".to_string(),
                attachments: Vec::new(),
            },
        )
        .await;
    let state = client.wait_turn_completed(started.turn_id.as_str()).await;
    assert_eq!(state, TurnState::Completed);

    // Lệnh vừa chạy được báo cho host để vào nhật ký của máy.
    let commands: Vec<_> = client
        .activities
        .iter()
        .map(|activity| match activity {
            GuestActivity::Command { record, .. } => (
                record["command"].as_str().unwrap_or_default(),
                record["tool_call_id"].as_str().unwrap_or_default(),
                record["exit_code"].as_i64(),
            ),
            GuestActivity::Gui(step) => panic!("không có thao tác màn hình: {step:?}"),
        })
        .collect();
    assert_eq!(commands, [("echo linux-bash-ok", "call_bash", Some(0))]);

    let bodies = mock_state.received_bodies.lock().await;
    let last_body = serde_json::to_string(bodies.last().expect("last request")).expect("json");
    assert!(last_body.contains("linux-bash-ok"));
    assert!(last_body.contains("sandbox: vm"));
    assert!(last_body.contains("không hỗ trợ pwsh"));

    let shut: GuestShutdownResult = client
        .call("shutdown", &GuestShutdownParams { graceful: true })
        .await;
    assert!(shut.ok);
    let status = client.wait_exit().await;
    assert!(status.success());
    server_task.abort();
}
