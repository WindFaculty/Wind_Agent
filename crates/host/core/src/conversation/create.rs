//! A new session, in a machine or on this computer.

use std::sync::Arc;

use serde_json::json;
use windagent_session_api::SessionMode;
use windagent_setting_api::HostPermissionMode;
use windagent_types::{Failure, ModelRef, SessionId, WorkspaceId};
use windagent_vm::runtime::ProbeResult;
use windagent_vm_api::{SessionExecution, VmSettings};

use super::refused;
use crate::state::HostState;
use windagent_host_base::models::validate_model;
use windagent_host_base::session_config::SessionConfig;
use windagent_host_machines::vm::session::VmSessionManager;
use windagent_host_sessions::sessions::SessionActor;

/// A session as the client wants it.
pub struct NewSession {
    pub workspace_id: WorkspaceId,
    pub model_ref: ModelRef,
    pub title: Option<String>,
    pub mode: Option<SessionMode>,
    /// The setting decides when the client does not.
    pub execution: Option<SessionExecution>,
    /// Only for a session on the host.
    pub host_permission_mode: Option<HostPermissionMode>,
    /// Only for a machine of its own.
    pub vm: Option<VmSettings>,
}

pub struct Created {
    pub session_id: SessionId,
    /// Where it runs, which may be the host although a machine was asked for.
    pub execution: SessionExecution,
    pub fallback_reason: Option<String>,
}

fn permission_only(mode: HostPermissionMode) -> SessionConfig {
    SessionConfig {
        permission: Some(mode.into()),
        ..SessionConfig::default()
    }
}

/// When no machine can be had, the session runs on the host in auto mode and
/// `fallback_reason` tells the user why (REQ-G7-012).
pub async fn create(state: &Arc<HostState>, params: NewSession) -> Result<Created, Failure> {
    let settings = state.settings_snapshot();
    let requested_execution = params
        .execution
        .unwrap_or_else(|| settings.effective_default_execution());
    if params.mode == Some(SessionMode::Orchestrate) {
        if !settings.effective_orchestration_enabled() {
            return Err(refused(super::ORCHESTRATION_OFF));
        }
        if requested_execution == SessionExecution::Vm {
            return Err(refused(
                "Chế độ Điều phối chỉ chạy trên host: tạo phiên với execution=\"host\" (không hỗ trợ máy ảo).",
            ));
        }
    }
    let workspace = state.open_workspace(&params.workspace_id).await?;
    validate_model(state, &params.model_ref).await?;
    let model_ref = params.model_ref.clone();
    let actor = SessionActor::create(
        Arc::clone(state),
        workspace,
        params.model_ref,
        params.title,
        params.mode,
    )
    .await?;
    let session_id = actor.session.id().clone();
    state.register_session(Arc::clone(&actor));

    let mut effective_execution = requested_execution;
    let mut fallback_reason: Option<String> = None;

    if requested_execution == SessionExecution::Host {
        if let Some(mode) = params.host_permission_mode {
            actor.configure(permission_only(mode))?;
        }
    } else {
        // G7 P7a (REQ-G7-012): kiểm tra WHP + gói nvx trước khi khởi tạo phiên máy ảo.
        // Nếu máy không có WHP hoặc AgentVm không khởi động được thì rơi về phiên host auto
        // và trả thông báo tiếng Việt rõ ràng qua `Created::fallback_reason`.
        let vm_error = match state.vm.probe() {
            ProbeResult::Unavailable(reason) => Some(reason),
            ProbeResult::Available => {
                let use_shared = VmSessionManager::shared_sessions_enabled(&settings);
                if use_shared {
                    state
                        .vm_sessions
                        .create_session(state, &actor, &model_ref, params.vm.as_ref())
                        .await
                        .err()
                } else {
                    state
                        .attach_own_machine(&actor, params.vm.as_ref(), &model_ref)
                        .await
                        .err()
                        .map(|code| {
                            format!("Không khởi tạo được máy ảo của phiên (mã lỗi {code:?}).")
                        })
                }
            }
        };

        if let Some(reason) = vm_error {
            effective_execution = SessionExecution::Host;
            actor.configure(permission_only(HostPermissionMode::Auto))?;
            let message = format!(
                "Không thể tạo phiên trong máy ảo ({reason}). Phiên đã chuyển sang chế độ Host tự động."
            );
            state.log.log(
                "session_vm_fallback",
                json!({
                    "session_id": session_id.as_str(),
                    "reason": reason,
                }),
            );
            fallback_reason = Some(message);
        }
    }

    Ok(Created {
        session_id,
        execution: effective_execution,
        fallback_reason,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use futures_util::future::BoxFuture;
    use tokio::sync::mpsc;
    use windagent_agent_api::guest::GuestInitializeResult;
    use windagent_types::Profile;
    use windagent_workspace_api::StorageMode;

    use crate::state::HostState;
    use windagent_host_base::base::paths::HostPaths;
    use windagent_host_machines::vm::session::{
        GuestConnection, GuestRuntimeTransport, GuestStreamWriter, TransportEvent,
    };
    use windagent_host_sessions::sessions::WorkspaceActor;

    fn unique_temp_dir(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "wa-p7a-{label}-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    async fn setup_test_host(label: &str) -> (std::path::PathBuf, Arc<HostState>, WorkspaceId) {
        let root = unique_temp_dir(label);
        let profile_dir = root.join("profile");
        let ws_dir = root.join("workspace");
        std::fs::create_dir_all(&ws_dir).expect("create workspace");
        let paths = HostPaths::from_root(Profile::Dev, &profile_dir).expect("HostPaths");
        let state = HostState::new(paths).expect("HostState::new");
        let opened = state.registry.open(&ws_dir).expect("open workspace");
        let ws_id = opened.id().clone();
        let ws_actor = WorkspaceActor::open(Arc::clone(&state), opened, StorageMode::AppData)
            .await
            .expect("WorkspaceActor");
        state
            .workspaces
            .write()
            .expect("workspaces write")
            .insert(ws_id.clone(), ws_actor);
        (root, state, ws_id)
    }

    struct FakeInitializeWriter {
        tx: mpsc::Sender<TransportEvent>,
        init_calls: Arc<AtomicUsize>,
    }

    impl GuestStreamWriter for FakeInitializeWriter {
        fn write<'a>(&'a self, data: &'a [u8], _close: bool) -> BoxFuture<'a, Result<(), String>> {
            let text = String::from_utf8_lossy(data).into_owned();
            Box::pin(async move {
                for line in text.lines() {
                    let Ok(msg) = serde_json::from_str::<Value>(line) else {
                        continue;
                    };
                    let id = msg.get("id").cloned().unwrap_or(Value::from(1));
                    let result = match msg.get("method").and_then(Value::as_str) {
                        Some("initialize") => {
                            self.init_calls.fetch_add(1, Ordering::SeqCst);
                            serde_json::to_value(GuestInitializeResult {
                                guest_version: "0.1.0-test".to_string(),
                                seq_head: windagent_types::SafeU64::new(0),
                            })
                            .expect("encode initialize result")
                        }
                        // `close_session` waits for this reply; answer like the
                        // real guest runtime instead of waiting for the timeout.
                        Some("shutdown") => serde_json::json!({ "ok": true }),
                        _ => continue,
                    };
                    let reply = serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": result,
                    });
                    let mut line_bytes = serde_json::to_vec(&reply).expect("encode reply");
                    line_bytes.push(b'\n');
                    let _ = self.tx.send(TransportEvent::Stdout(line_bytes)).await;
                }
                Ok(())
            })
        }
    }

    struct FakeGuestTransport {
        spawn_calls: Arc<AtomicUsize>,
        init_calls: Arc<AtomicUsize>,
    }

    impl GuestRuntimeTransport for FakeGuestTransport {
        fn try_reattach<'a>(
            &'a self,
            _session_id: &'a str,
            _saved_exec_id: Option<&'a str>,
        ) -> BoxFuture<'a, Result<Option<GuestConnection>, String>> {
            Box::pin(async { Ok(None) })
        }

        fn spawn_serve<'a>(
            &'a self,
            session_id: &'a str,
        ) -> BoxFuture<'a, Result<GuestConnection, String>> {
            let sid = session_id.to_string();
            Box::pin(async move {
                self.spawn_calls.fetch_add(1, Ordering::SeqCst);
                let (tx, rx) = mpsc::channel(32);
                Ok(GuestConnection {
                    exec_id: format!("fake-exec-{sid}"),
                    existing: false,
                    writer: Arc::new(FakeInitializeWriter {
                        tx,
                        init_calls: Arc::clone(&self.init_calls),
                    }),
                    events: rx,
                    released: None,
                })
            })
        }

        fn detach_session<'a>(
            &'a self,
            _session_id: &'a str,
            _remove_data: bool,
        ) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
    }

    /// TC-G7-013 (runtime-host): mặc định không truyền `execution` mà máy không có WHP
    /// → tự rơi về phiên host auto (kể cả khi cấu hình chung đang là `ask`) và trả `fallback_reason` tiếng Việt.
    #[tokio::test]
    async fn session_new_falls_back_to_host_auto_when_whp_unavailable() {
        let (root, state, ws_id) = setup_test_host("no-whp").await;
        // Cài đặt chung là `ask`, để xác minh fallback vẫn ép phiên sang `host_permission_mode = auto`.
        {
            let mut settings = state.settings.write().expect("settings write");
            settings.host_permission_mode = Some(HostPermissionMode::Ask);
            settings.default_execution = None; // mặc định là vm
        }
        state.vm.set_probe_override(Some(Arc::new(|_| {
            windagent_vm::runtime::ProbeResult::Unavailable(
                "Hypervisor Platform (WHP) không khả dụng trên máy này".to_string(),
            )
        })));

        let result = create(
            &state,
            NewSession {
                workspace_id: ws_id,
                model_ref: ModelRef::auto(),
                title: Some("Phiên mặc định".to_string()),
                mode: None,
                execution: None,
                host_permission_mode: None,
                vm: None,
            },
        )
        .await
        .expect("session/new must succeed via host auto fallback");

        assert_eq!(result.execution, SessionExecution::Host);
        let reason = result
            .fallback_reason
            .as_deref()
            .expect("must return Vietnamese fallback_reason");
        assert!(reason.contains("Host tự động"), "reason: {reason}");
        assert!(reason.contains("WHP"), "reason: {reason}");
        assert!(
            !state.vm_sessions.is_loaded(&result.session_id).await,
            "fallback session must not be registered in vm_sessions"
        );
        let actor = state
            .session(&result.session_id)
            .expect("session registered");
        assert_eq!(
            actor.effective_permission(),
            windagent_host_base::session_config::SessionPermission::Auto
        );

        state.shutdown.cancel();
        let _ = std::fs::remove_dir_all(root);
    }

    /// TC-G7-013 (runtime-host): có WHP → `session/new` mặc định (execution = None)
    /// gọi proxy P5 (`VmSessionProxy`) qua transport giả, không có `fallback_reason`.
    #[tokio::test]
    async fn session_new_uses_p5_proxy_when_whp_available() {
        let (root, state, ws_id) = setup_test_host("with-whp").await;
        let spawn_calls = Arc::new(AtomicUsize::new(0));
        let init_calls = Arc::new(AtomicUsize::new(0));
        state.vm.set_probe_override(Some(Arc::new(|_| {
            windagent_vm::runtime::ProbeResult::Available
        })));
        let spawn_ref = Arc::clone(&spawn_calls);
        let init_ref = Arc::clone(&init_calls);
        state
            .vm_sessions
            .set_test_transport(Some(Arc::new(move |_sid, _vm| {
                Ok(Arc::new(FakeGuestTransport {
                    spawn_calls: Arc::clone(&spawn_ref),
                    init_calls: Arc::clone(&init_ref),
                }) as Arc<dyn GuestRuntimeTransport>)
            })));

        let result = create(
            &state,
            NewSession {
                workspace_id: ws_id,
                model_ref: ModelRef::auto(),
                title: Some("Phiên máy ảo mặc định".to_string()),
                mode: None,
                execution: None,
                host_permission_mode: None,
                vm: None,
            },
        )
        .await
        .expect("session/new with WHP must succeed");

        assert_eq!(result.execution, SessionExecution::Vm);
        assert_eq!(result.fallback_reason, None);
        assert_eq!(spawn_calls.load(Ordering::SeqCst), 1);
        assert_eq!(init_calls.load(Ordering::SeqCst), 1);
        assert!(state.vm_sessions.is_loaded(&result.session_id).await);

        state
            .vm_sessions
            .close_session(&result.session_id, false)
            .await;
        state.shutdown.cancel();
        let _ = std::fs::remove_dir_all(root);
    }

    /// Khi có WHP nhưng AgentVm không khởi động được → cũng rơi về host auto có thông báo.
    #[tokio::test]
    async fn session_new_falls_back_when_agent_vm_startup_fails() {
        let (root, state, ws_id) = setup_test_host("vm-fail").await;
        state.vm.set_probe_override(Some(Arc::new(|_| {
            windagent_vm::runtime::ProbeResult::Available
        })));
        state
            .vm_sessions
            .set_test_transport(Some(Arc::new(|_sid, _vm| {
                Err("Không khởi động được AgentVm default".to_string())
            })));

        let result = create(
            &state,
            NewSession {
                workspace_id: ws_id,
                model_ref: ModelRef::auto(),
                title: None,
                mode: None,
                execution: Some(SessionExecution::Vm),
                host_permission_mode: None,
                vm: None,
            },
        )
        .await
        .expect("must fall back instead of failing");

        assert_eq!(result.execution, SessionExecution::Host);
        let reason = result.fallback_reason.expect("fallback_reason");
        assert!(reason.contains("AgentVm"), "reason: {reason}");
        assert!(!state.vm_sessions.is_loaded(&result.session_id).await);

        state.shutdown.cancel();
        let _ = std::fs::remove_dir_all(root);
    }

    /// Chọn tường minh "Host tự động" (`execution = host`, `host_permission_mode = auto`)
    /// không probe VM và không có `fallback_reason`.
    #[tokio::test]
    async fn session_new_explicit_host_auto_skips_vm_and_sets_auto_mode() {
        let (root, state, ws_id) = setup_test_host("explicit-host").await;
        {
            let mut settings = state.settings.write().expect("settings write");
            settings.host_permission_mode = Some(HostPermissionMode::Ask);
        }
        let probe_calls = Arc::new(AtomicUsize::new(0));
        let probe_ref = Arc::clone(&probe_calls);
        state.vm.set_probe_override(Some(Arc::new(move |_| {
            probe_ref.fetch_add(1, Ordering::SeqCst);
            windagent_vm::runtime::ProbeResult::Available
        })));

        let result = create(
            &state,
            NewSession {
                workspace_id: ws_id,
                model_ref: ModelRef::auto(),
                title: Some("Host auto".to_string()),
                mode: None,
                execution: Some(SessionExecution::Host),
                host_permission_mode: Some(HostPermissionMode::Auto),
                vm: None,
            },
        )
        .await
        .expect("explicit host session");

        assert_eq!(result.execution, SessionExecution::Host);
        assert_eq!(result.fallback_reason, None);
        assert_eq!(probe_calls.load(Ordering::SeqCst), 0);
        let actor = state.session(&result.session_id).expect("actor");
        assert_eq!(
            actor.effective_permission(),
            windagent_host_base::session_config::SessionPermission::Auto
        );

        state.shutdown.cancel();
        let _ = std::fs::remove_dir_all(root);
    }
}
