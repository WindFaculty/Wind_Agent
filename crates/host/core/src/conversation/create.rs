//! A new session, in a machine or on this computer.

use std::sync::Arc;

use serde_json::json;
use windagent_session_api::SessionMode;
use windagent_setting_api::{HostPermissionMode, HostSettings};
use windagent_types::{Failure, ModelRef, SessionId, WorkspaceId};
use windagent_vm::runtime::ProbeResult;
use windagent_vm_api::{SessionExecution, VmSettings};

use super::refused;
use crate::state::HostState;
use windagent_host_base::models::validate_model;
use windagent_host_machines::vm::session::VmSessionManager;
use windagent_host_sessions::sessions::SessionActor;
use windagent_session_store::SessionConfig;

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

/// Where a session runs: what the caller asked for, else the setting. A
/// session that conducts others runs on the host only, so there the setting
/// does not count.
#[must_use]
pub fn planned_execution(
    settings: &HostSettings,
    mode: Option<SessionMode>,
    asked: Option<SessionExecution>,
) -> SessionExecution {
    asked.unwrap_or_else(|| {
        if mode == Some(SessionMode::Orchestrate) {
            SessionExecution::Host
        } else {
            settings.effective_default_execution()
        }
    })
}

/// When no machine can be had, the session runs on the host in auto mode and
/// `fallback_reason` tells the user why (REQ-G7-012).
pub async fn create(state: &Arc<HostState>, params: NewSession) -> Result<Created, Failure> {
    let settings = state.settings_snapshot();
    let requested_execution = planned_execution(&settings, params.mode, params.execution);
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
        let probe = state.vm.probe();
        let vm_error = match &probe {
            ProbeResult::Unavailable(reason) => Some(reason.clone()),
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
            let cause = if !state.vm.root().package_present() {
                "Máy này chưa cài gói máy ảo"
            } else if !probe.is_available() {
                "Windows trên máy này chưa bật tính năng chạy máy ảo"
            } else {
                "Máy ảo không khởi động được"
            };
            state.log.log(
                "session_vm_fallback",
                json!({
                    "session_id": session_id.as_str(),
                    "reason": reason,
                }),
            );
            fallback_reason = Some(format!("{cause} nên hội thoại chạy trên máy của bạn."));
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
        assert_eq!(
            reason,
            "Máy này chưa cài gói máy ảo nên hội thoại chạy trên máy của bạn."
        );
        assert!(
            !state.vm_sessions.is_loaded(&result.session_id).await,
            "fallback session must not be registered in vm_sessions"
        );
        let actor = state
            .session(&result.session_id)
            .expect("session registered");
        assert_eq!(
            actor.effective_permission(),
            windagent_session_store::SessionPermission::Auto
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
        assert!(
            reason.ends_with(" nên hội thoại chạy trên máy của bạn."),
            "reason: {reason}"
        );
        assert!(!reason.contains("AgentVm"), "reason: {reason}");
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
            windagent_session_store::SessionPermission::Auto
        );

        state.shutdown.cancel();
        let _ = std::fs::remove_dir_all(root);
    }

    struct StubScreens {
        fail_prepare: bool,
        open_holder: windagent_vm_api::VmDisplayLeaseHolder,
    }

    impl windagent_vm_api::Screens for StubScreens {
        fn prepare(
            &self,
            _session: SessionId,
        ) -> BoxFuture<'_, Result<windagent_vm_api::VmDisplayLeaseHolder, String>> {
            let fail = self.fail_prepare;
            let holder = self.open_holder;
            Box::pin(async move {
                if fail {
                    Err("screen unavailable".to_string())
                } else {
                    Ok(holder)
                }
            })
        }

        fn start_gui(&self, _vm: String, _session: SessionId) -> BoxFuture<'_, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }

        fn check_shared(&self, _vm: String) -> BoxFuture<'_, Result<(), Failure>> {
            Box::pin(async { Ok(()) })
        }

        fn open(
            &self,
            params: windagent_vm_api::VmDisplayOpenParams,
            _shared: Option<windagent_vm_api::SharedScreen>,
        ) -> BoxFuture<'_, Result<windagent_vm_api::VmDisplayOpenResult, Failure>> {
            let holder = self.open_holder;
            Box::pin(async move {
                Ok(windagent_vm_api::VmDisplayOpenResult {
                    session_id: params.session_id,
                    ws_url: "ws://127.0.0.1:1/?token=t".to_string(),
                    state: windagent_vm_api::VmDisplayState::Connected,
                    holder,
                })
            })
        }

        fn close(
            &self,
            _session: SessionId,
            _shared: Option<String>,
        ) -> BoxFuture<'_, Result<(), Failure>> {
            Box::pin(async { Ok(()) })
        }

        fn close_all(&self) -> BoxFuture<'_, Result<(), Failure>> {
            Box::pin(async { Ok(()) })
        }

        fn status(
            &self,
            session: SessionId,
            _shared: Option<String>,
        ) -> BoxFuture<'_, Result<windagent_vm_api::VmDisplayStatusResult, Failure>> {
            let holder = self.open_holder;
            Box::pin(async move {
                Ok(windagent_vm_api::VmDisplayStatusResult {
                    session_id: session,
                    guest_connected: false,
                    viewer_connected: false,
                    holder,
                })
            })
        }

        fn ticket(
            &self,
            _session: SessionId,
            _shared: Option<String>,
        ) -> BoxFuture<'_, Result<String, Failure>> {
            Box::pin(async { Ok("ws://127.0.0.1:1/?token=t".to_string()) })
        }

        fn set_holder(
            &self,
            _session: SessionId,
            _shared: Option<String>,
            holder: windagent_vm_api::VmDisplayLeaseHolder,
        ) -> BoxFuture<'_, Result<windagent_vm_api::VmDisplayLeaseHolder, Failure>> {
            Box::pin(async move { Ok(holder) })
        }
    }

    struct DummyVmExec;

    impl windagent_agent_api::vm_exec::VmExec for DummyVmExec {
        fn exec<'a>(
            &'a self,
            _request: windagent_agent_api::vm_exec::VmExecRequest,
            _cancel: tokio_util::sync::CancellationToken,
        ) -> BoxFuture<'a, Result<windagent_agent_api::vm_exec::VmExecOutcome, String>> {
            Box::pin(async { Err("unused".to_string()) })
        }

        fn guest_cwd(&self, _cwd_host: &std::path::Path) -> String {
            "/tmp/work".to_string()
        }
    }

    #[tokio::test]
    async fn vm_host_introduce_configures_shared_closes_stale_ui_and_releases_doors() {
        use windagent_host_machines::vm::host::VmHostSide;
        use windagent_host_machines::vm::{Machines, Vm};
        use windagent_host_sessions::sessions::Sessions;
        use windagent_types::SafeU64;
        use windagent_vm::VmRoot;
        use windagent_vm_api::{AgentVmSettings, VmDisplayLeaseHolder, VmHost as _};
        use windagent_vm_core::front::Front;
        use windagent_vm_core::service::VmService;

        let (root, state, ws_id) = setup_test_host("vm-introduce").await;
        {
            let mut settings = state.settings.write().expect("settings write");
            settings.agent_vm = Some(AgentVmSettings {
                processors: SafeU64::new(4),
                memory_mib: SafeU64::new(8192),
                ..AgentVmSettings::default()
            });
        }

        let vm_root = VmRoot::new(root.join("vm-svc"));
        let service = Arc::new(VmService::open(vm_root.clone(), None));
        let vm_sessions = Arc::new(VmSessionManager::new());
        let vm_host = VmHostSide::new(Arc::clone(&vm_sessions));
        let front = Front::new(Arc::clone(&service), Arc::clone(&vm_host) as _);

        service
            .display()
            .bind_session("own-1", None, true)
            .await
            .expect("bind own");
        service.display().open("own-1").await.expect("open own");
        service
            .display()
            .set_lease("own-1", VmDisplayLeaseHolder::Human)
            .await
            .expect("lease own");
        service
            .agent_vm()
            .display()
            .bind_session("shared-1", None, true)
            .await
            .expect("bind shared");
        service
            .agent_vm()
            .display()
            .open("shared-1")
            .await
            .expect("open shared");
        service
            .agent_vm()
            .display()
            .set_lease("shared-1", VmDisplayLeaseHolder::Human)
            .await
            .expect("lease shared");

        // Before `attach`, `introduce` returns early without configuring `agent_vm`.
        vm_host
            .introduce(&*front, &*front, &*front, &*front)
            .await
            .expect("introduce before attach");
        assert_eq!(service.agent_vm().configured_spec().processors, 2);
        assert!(service.display().is_open("own-1"));

        let sessions: &Arc<Sessions> = &state;
        vm_host.attach(sessions);
        vm_host
            .introduce(&*front, &*front, &*front, &*front)
            .await
            .expect("introduce after attach");

        assert_eq!(service.agent_vm().configured_spec().processors, 4);
        assert_eq!(service.agent_vm().configured_spec().memory_mib, 8192);
        assert!(!service.display().is_open("own-1"));
        assert_eq!(
            service.display().lease("own-1"),
            VmDisplayLeaseHolder::Agent
        );
        assert!(!service.agent_vm().display().is_open("shared-1"));
        assert_eq!(
            service.agent_vm().display().lease("shared-1"),
            VmDisplayLeaseHolder::Agent
        );

        let workspace = state.open_workspace(&ws_id).await.expect("workspace");
        let actor = SessionActor::create(
            Arc::clone(sessions),
            workspace,
            ModelRef::auto(),
            None,
            None,
        )
        .await
        .expect("session");
        let sid = actor.session.id().clone();
        state.register_session(Arc::clone(&actor));
        vm_host
            .open_gateway(sid.clone())
            .await
            .expect("open gateway");
        assert!(vm_host.has_door(&sid).await);

        let machines = Arc::new(Machines {
            layer: Arc::clone(sessions),
            vm_activities: Arc::clone(&state.vm_activities),
            vm: Vm::new(Arc::clone(&front), Arc::clone(&vm_host), vm_root),
            vm_sessions,
        });
        machines.forget_own_machine(&sid).await;
        assert!(
            !vm_host.has_door(&sid).await,
            "forget_own_machine must release the loopback door"
        );

        state.shutdown.cancel();
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn open_session_rolls_back_proxy_and_metadata_when_show_screen_fails() {
        use windagent_host_machines::vm::host::VmHostSide;
        use windagent_host_machines::vm::session::has_proxy_metadata;
        use windagent_host_machines::vm::{Machines, Vm};
        use windagent_host_sessions::sessions::Sessions;
        use windagent_vm::VmRoot;
        use windagent_vm_api::VmDisplayLeaseHolder;
        use windagent_vm_core::front::Front;
        use windagent_vm_core::service::VmService;

        let (root, state, ws_id) = setup_test_host("screen-fail").await;
        let sessions: &Arc<Sessions> = &state;
        let vm_root = VmRoot::new(root.join("vm-svc"));
        let service = Arc::new(VmService::open(vm_root.clone(), None));
        let vm_sessions = Arc::new(VmSessionManager::new());
        let spawn_calls = Arc::new(AtomicUsize::new(0));
        let init_calls = Arc::new(AtomicUsize::new(0));
        vm_sessions.set_test_transport(Some(Arc::new(move |_sid, _vm| {
            Ok(Arc::new(FakeGuestTransport {
                spawn_calls: Arc::clone(&spawn_calls),
                init_calls: Arc::clone(&init_calls),
            }) as Arc<dyn GuestRuntimeTransport>)
        })));
        let vm_host = VmHostSide::new(Arc::clone(&vm_sessions));
        vm_host.attach(sessions);
        let front = Front::new(service, Arc::clone(&vm_host) as _);
        let screens = Arc::new(StubScreens {
            fail_prepare: true,
            open_holder: VmDisplayLeaseHolder::Agent,
        });
        let vm = Vm::with(
            Arc::clone(&front) as _,
            Arc::clone(&front) as _,
            screens,
            Arc::clone(&front) as _,
            vm_host,
            vm_root,
        );
        let machines = Arc::new(Machines {
            layer: Arc::clone(sessions),
            vm_activities: Arc::clone(&state.vm_activities),
            vm,
            vm_sessions,
        });

        let workspace = state.open_workspace(&ws_id).await.expect("workspace");
        let actor = SessionActor::create(
            Arc::clone(sessions),
            workspace,
            ModelRef::auto(),
            None,
            None,
        )
        .await
        .expect("session");
        state.register_session(Arc::clone(&actor));

        let err = machines
            .vm_sessions
            .create_session(&machines, &actor, &ModelRef::auto(), None)
            .await
            .err()
            .expect("show_screen failure must fail create_session");
        assert!(err.contains("screen unavailable"), "{err}");
        assert!(
            !machines.vm_sessions.is_loaded(actor.session.id()).await,
            "failed proxy must be removed from vm_sessions"
        );
        assert!(
            !has_proxy_metadata(actor.session.log_path()),
            "failed session must not leave vm proxy metadata on disk"
        );

        state.shutdown.cancel();
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn display_open_syncs_gui_input_blocked_with_holder() {
        use windagent_host_machines::vm::host::VmHostSide;
        use windagent_host_machines::vm::{Machines, Vm};
        use windagent_host_sessions::sessions::Sessions;
        use windagent_vm::VmRoot;
        use windagent_vm_api::{VmDisplayLeaseHolder, VmDisplayOpenParams};
        use windagent_vm_core::front::Front;
        use windagent_vm_core::service::VmService;

        let (root, state, ws_id) = setup_test_host("display-holder").await;
        let sessions: &Arc<Sessions> = &state;
        let vm_root = VmRoot::new(root.join("vm-svc"));
        let service = Arc::new(VmService::open(vm_root.clone(), None));
        let vm_sessions = Arc::new(VmSessionManager::new());
        let vm_host = VmHostSide::new(Arc::clone(&vm_sessions));
        vm_host.attach(sessions);
        let front = Front::new(service, Arc::clone(&vm_host) as _);
        let screens = Arc::new(StubScreens {
            fail_prepare: false,
            open_holder: VmDisplayLeaseHolder::Human,
        });
        let vm = Vm::with(
            Arc::clone(&front) as _,
            Arc::clone(&front) as _,
            screens,
            Arc::clone(&front) as _,
            vm_host,
            vm_root,
        );
        let machines = Arc::new(Machines {
            layer: Arc::clone(sessions),
            vm_activities: Arc::clone(&state.vm_activities),
            vm,
            vm_sessions,
        });

        let workspace = state.open_workspace(&ws_id).await.expect("workspace");
        let actor = SessionActor::create(
            Arc::clone(sessions),
            workspace,
            ModelRef::auto(),
            None,
            None,
        )
        .await
        .expect("session");
        actor.session.set_vm_exec(Arc::new(DummyVmExec));
        state.register_session(Arc::clone(&actor));

        assert!(actor.session.gui_input_blocked().is_none());
        let opened = windagent_host_machines::vm::ops::display::display_open(
            &machines,
            VmDisplayOpenParams {
                session_id: actor.session.id().clone(),
                width: None,
                height: None,
            },
        )
        .await
        .expect("display_open");
        assert_eq!(opened.holder, VmDisplayLeaseHolder::Human);
        assert_eq!(
            actor.session.gui_input_blocked().as_deref(),
            Some(windagent_agent_api::guest::HUMAN_CONTROLS_REASON)
        );

        state.shutdown.cancel();
        let _ = std::fs::remove_dir_all(root);
    }
}
