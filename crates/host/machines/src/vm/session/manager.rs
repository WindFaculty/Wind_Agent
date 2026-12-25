#[cfg(feature = "testkit")]
use super::pack::map_gateway_protocol;
use super::*;

/// Factory tiêm transport giả cho kiểm thử P7a (TC-G7-013) mà không cần WHP.
#[cfg(feature = "testkit")]
pub type TestTransportFactory =
    Arc<dyn Fn(&SessionId, &str) -> Result<Arc<dyn GuestRuntimeTransport>, String> + Send + Sync>;

/// Quản lý toàn bộ [`VmSessionProxy`] của các phiên đang mở trên host.
#[derive(Default)]
pub struct VmSessionManager {
    /// Mỗi lúc chỉ một lần gắn lại, để hai lệnh cùng đến không chạy hai tiến trình.
    reconnecting: Mutex<()>,
    pub(super) proxies: RwLock<HashMap<SessionId, Arc<VmSessionProxy>>>,
    #[cfg(feature = "testkit")]
    pub(super) test_transport: StdMutex<Option<TestTransportFactory>>,
}

impl VmSessionManager {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(feature = "testkit")]
    pub fn set_test_transport(&self, factory: Option<TestTransportFactory>) {
        *self
            .test_transport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = factory;
    }

    /// Kiểm tra settings hiện tại có bật đường máy ảo dùng chung cho phiên mới không
    /// (mặc định `true`; đặt `agent_vm.shared_sessions = false` để quay lại đường cũ).
    #[must_use]
    pub fn shared_sessions_enabled(settings: &HostSettings) -> bool {
        settings
            .agent_vm
            .as_ref()
            .is_none_or(|cfg| cfg.shared_sessions)
    }

    /// Tên `AgentVm` mặc định từ `HostSettings.agent_vm.vm_name` (mặc định `"default"`).
    #[must_use]
    pub fn default_vm_name(settings: &HostSettings) -> String {
        let shared = settings.agent_vm.as_ref();
        shared_machine_name(shared.and_then(|cfg| cfg.vm_name.as_deref()))
    }

    pub async fn get(&self, session_id: &SessionId) -> Option<Arc<VmSessionProxy>> {
        self.proxies.read().await.get(session_id).cloned()
    }

    /// Kết nối còn sống của phiên, không bật máy ảo lên để có nó.
    pub async fn live(&self, session_id: &SessionId) -> Option<Arc<VmSessionProxy>> {
        let proxy = self.get(session_id).await?;
        (!proxy.is_gone().await).then_some(proxy)
    }

    /// Phiên đang nối với máy ảo dùng chung. Máy đã tắt thì bật lại và chạy tiếp
    /// phiên trong đó; phiên đã được host nạp lại thì gắn lại tiến trình guest
    /// đang sống vào bản mới. `None` khi phiên không thuộc máy ảo dùng chung.
    pub async fn connected(
        &self,
        state: &crate::vm::Machines,
        actor: &Arc<SessionActor>,
    ) -> Result<Option<Arc<VmSessionProxy>>, String> {
        let session_id = actor.session.id();
        if let Some(proxy) = self.get(session_id).await {
            if proxy.serves(&actor.session).await {
                return Ok(Some(proxy));
            }
        } else if !has_proxy_metadata(actor.session.log_path()) {
            return Ok(None);
        }
        let _one = self.reconnecting.lock().await;
        if let Some(proxy) = self.get(session_id).await {
            if proxy.serves(&actor.session).await {
                return Ok(Some(proxy));
            }
            self.proxies.write().await.remove(session_id);
            proxy.detach_host_only().await;
        }
        self.reattach_session(state, actor).await
    }

    pub async fn is_loaded(&self, session_id: &SessionId) -> bool {
        self.proxies.read().await.contains_key(session_id)
    }

    /// Tạo phiên `execution = vm` mới trong máy ảo dùng chung:
    /// `ensure_running` → `attach_session` → `ensure_guest_runtime_installed` →
    /// đóng gói + giải nén workspace vào `/agents/<sid>/work` → cấp lease gateway →
    /// spawn `windagent-guest-runtime serve` (stdin bật) → `initialize`.
    /// Trả lỗi tiếng Việt chi tiết để `session/new` có thể rơi về host auto kèm lý do.
    pub async fn create_session(
        &self,
        state: &crate::vm::Machines,
        actor: &Arc<SessionActor>,
        requested_model: &ModelRef,
        session_vm: Option<&VmSettings>,
    ) -> Result<Arc<VmSessionProxy>, String> {
        let gui_enabled = match session_vm {
            Some(vm) => vm.gui,
            None => state.settings_snapshot().vm.unwrap_or_default().gui,
        };
        self.open_session(state, actor, requested_model, gui_enabled, false)
            .await
    }

    /// Như [`Self::create_session`], cho phiên của một worker: bộ điều phối
    /// quyết định lúc nào lấy thay đổi về.
    pub async fn create_worker_session(
        &self,
        state: &crate::vm::Machines,
        actor: &Arc<SessionActor>,
        requested_model: &ModelRef,
    ) -> Result<Arc<VmSessionProxy>, String> {
        let gui_enabled = state.settings_snapshot().vm.unwrap_or_default().gui;
        self.open_session(state, actor, requested_model, gui_enabled, true)
            .await
    }

    async fn open_session(
        &self,
        state: &crate::vm::Machines,
        actor: &Arc<SessionActor>,
        requested_model: &ModelRef,
        gui_enabled: bool,
        worker: bool,
    ) -> Result<Arc<VmSessionProxy>, String> {
        let settings = state.settings_snapshot();
        let vm_name = Self::default_vm_name(&settings);
        let session_id = actor.session.id().clone();
        let workspace = Arc::clone(&actor.workspace);
        let workspace_actor = state.workspace(&actor.workspace_id);

        #[cfg(feature = "testkit")]
        let test_factory = self
            .test_transport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        #[cfg(feature = "testkit")]
        if let Some(factory) = test_factory {
            let transport = factory(&session_id, &vm_name)?;
            let concrete_model = resolve_concrete_model(state, requested_model)
                .await
                .unwrap_or_else(|_| requested_model.clone());
            let guest_settings = guest_settings_from_host(state, &settings, &concrete_model);
            let gateway_cfg = GuestGatewayConfig {
                base_url: "http://127.0.0.1:0/v1".to_string(),
                token: "test-token".to_string(),
                protocol: map_gateway_protocol(protocol_of(state, &concrete_model)),
            };
            let title = actor.session.title().ok();
            let mode = actor.session.mode().ok();
            let proxy = VmSessionProxy::start_new(
                transport,
                VmSessionProxyInit {
                    session: Arc::clone(&actor.session),
                    workspace,
                    workspace_actor,
                    vm_name: vm_name.clone(),
                    model_ref: concrete_model,
                    title,
                    mode,
                    settings: guest_settings,
                    gateway: gateway_cfg,
                    lease: None,
                    context_files: Vec::new(),
                    pack_manifest: PackManifest::default(),
                    auto_import_on_turn_end: false,
                    gui_enabled,
                    worker,
                },
            )
            .await?;
            self.proxies
                .write()
                .await
                .insert(session_id.clone(), Arc::clone(&proxy));
            if let Err(error) = self.show_screen(state, &proxy).await {
                // Roll back so a failed VM session never stays registered as connected.
                self.proxies.write().await.remove(&session_id);
                let _ = proxy.stop(false).await;
                let _ = std::fs::remove_file(metadata_path_for(actor.session.log_path()));
                return Err(error);
            }
            return Ok(proxy);
        }

        let shared = &state.vm.shared;

        if let Err(error) = shared.ensure_running(vm_name.clone()).await {
            eprintln!("windagent-runtime-host: khởi động AgentVm {vm_name} lỗi: {error}");
            return Err(format!(
                "Không khởi động được máy ảo dùng chung {vm_name}: {error}"
            ));
        }
        let attached = shared.attach_session(vm_name.clone(), session_id.clone());
        if let Err(error) = attached.await {
            eprintln!(
                "windagent-runtime-host: nạp phiên {session_id} vào AgentVm {vm_name} lỗi: {error}"
            );
            return Err(format!(
                "Không nạp được phiên vào máy ảo dùng chung {vm_name}: {error}"
            ));
        }
        if let Err(error) = ensure_guest_runtime_installed(&state.vm, &vm_name).await {
            eprintln!(
                "windagent-runtime-host: cài/nâng cấp guest-runtime trong AgentVm {vm_name} lỗi: {error}"
            );
            let _ = shared
                .detach_session(vm_name.clone(), session_id, false)
                .await;
            return Err(format!(
                "Không cài đặt được windagent-guest-runtime trong máy ảo {vm_name}: {error}"
            ));
        }

        // Đóng gói workspace host và giải nén vào `/agents/<sid>/work` qua stdin.
        let pack_manifest = match unpack_workspace_into_guest(
            &**shared,
            &vm_name,
            session_id.as_str(),
            workspace.display_root(),
        )
        .await
        {
            Ok(manifest) => manifest,
            Err(error) => {
                eprintln!(
                    "windagent-runtime-host: đưa workspace vào guest cho phiên {session_id} lỗi: {error}"
                );
                let _ = shared
                    .detach_session(vm_name.clone(), session_id, false)
                    .await;
                return Err(format!("Không đưa được workspace vào máy ảo: {error}"));
            }
        };

        let concrete_model = resolve_concrete_model(state, requested_model)
            .await
            .map_err(|code| format!("Không xác định được model chạy trong máy ảo ({code:?})"))?;
        let (lease, gateway_cfg) = match acquire_guest_lease(
            state,
            &**shared,
            &vm_name,
            &session_id,
            &concrete_model,
        )
        .await
        {
            Ok(pair) => pair,
            Err(error) => {
                eprintln!(
                    "windagent-runtime-host: cấp lease gateway cho phiên {session_id} lỗi: {error}"
                );
                let _ = shared
                    .detach_session(vm_name.clone(), session_id, false)
                    .await;
                return Err(format!(
                    "Không cấp được cổng gateway loopback cho máy ảo: {error}"
                ));
            }
        };

        let guest_settings = guest_settings_from_host(state, &settings, &concrete_model);
        let transport: Arc<dyn GuestRuntimeTransport> =
            Arc::new(AgentVmTransport::new(Arc::clone(shared), vm_name.clone()));

        let title = actor.session.title().ok();
        let mode = actor.session.mode().ok();
        let proxy = match VmSessionProxy::start_new(
            transport,
            VmSessionProxyInit {
                session: Arc::clone(&actor.session),
                workspace,
                workspace_actor,
                vm_name: vm_name.clone(),
                model_ref: concrete_model,
                title,
                mode,
                settings: guest_settings,
                gateway: gateway_cfg,
                lease: Some(lease),
                context_files: Vec::new(),
                pack_manifest,
                auto_import_on_turn_end: !worker,
                gui_enabled,
                worker,
            },
        )
        .await
        {
            Ok(proxy) => proxy,
            Err(error) => {
                eprintln!(
                    "windagent-runtime-host: khởi chạy proxy guest-runtime cho phiên {session_id} lỗi: {error}"
                );
                let _ = shared
                    .detach_session(vm_name.clone(), session_id, false)
                    .await;
                return Err(format!(
                    "Không khởi chạy được runtime agent trong máy ảo: {error}"
                ));
            }
        };

        self.proxies
            .write()
            .await
            .insert(session_id.clone(), Arc::clone(&proxy));
        let holder = match self.show_screen(state, &proxy).await {
            Ok(holder) => holder,
            Err(error) => {
                // Roll back the half-initialized proxy and metadata on screen setup failure.
                self.proxies.write().await.remove(&session_id);
                let _ = proxy.stop(false).await;
                let _ = std::fs::remove_file(metadata_path_for(actor.session.log_path()));
                return Err(error);
            }
        };
        if let Err(error) = proxy.set_gui_lease(holder).await {
            eprintln!(
                "windagent-runtime-host: gửi lease GUI cho phiên {} lỗi: {error}",
                proxy.session_id()
            );
        }
        Ok(proxy)
    }

    /// Chuẩn bị màn hình của phiên. Trả về ai đang điều khiển nó.
    async fn show_screen(
        &self,
        state: &crate::vm::Machines,
        proxy: &Arc<VmSessionProxy>,
    ) -> Result<VmDisplayLeaseHolder, String> {
        let screens = &state.vm.screens;
        let id = proxy.session_id();
        let holder = screens.prepare(id.clone()).await?;
        if proxy.gui_enabled() {
            let vm_name = proxy.vm_name().to_string();
            screens.start_gui(vm_name, id.clone()).await?;
        }
        Ok(holder)
    }

    /// Gắn lại phiên máy ảo dùng chung sau khi host khởi động lại (`ensure_session`).
    async fn reattach_session(
        &self,
        state: &crate::vm::Machines,
        actor: &Arc<SessionActor>,
    ) -> Result<Option<Arc<VmSessionProxy>>, String> {
        let session_id = actor.session.id().clone();
        let Some(meta) = read_proxy_metadata(actor.session.log_path())? else {
            return Ok(None);
        };
        if meta.closed {
            return Ok(None);
        }
        let settings = state.settings_snapshot();
        let shared = &state.vm.shared;
        shared.ensure_running(meta.vm_name.clone()).await?;
        let _ = ensure_guest_runtime_installed(&state.vm, &meta.vm_name).await;

        let concrete_model = resolve_concrete_model(state, &meta.model_ref)
            .await
            .map_err(|code| {
                format!("Không giải quyết được model cho phiên {session_id}: {code:?}")
            })?;
        let (lease, gateway_cfg) = acquire_guest_lease(
            state,
            &**shared,
            &meta.vm_name,
            &session_id,
            &concrete_model,
        )
        .await?;

        let guest_settings = guest_settings_from_host(state, &settings, &concrete_model);
        let transport: Arc<dyn GuestRuntimeTransport> = Arc::new(AgentVmTransport::new(
            Arc::clone(shared),
            meta.vm_name.clone(),
        ));
        let workspace = Arc::clone(&actor.workspace);
        let workspace_actor = state.workspace(&actor.workspace_id);

        let proxy = VmSessionProxy::reattach(
            transport,
            Arc::clone(&actor.session),
            workspace,
            workspace_actor,
            guest_settings,
            gateway_cfg,
            Some(lease),
            !meta.worker,
        )
        .await?;

        self.proxies
            .write()
            .await
            .insert(session_id.clone(), Arc::clone(&proxy));
        let holder = match self.show_screen(state, &proxy).await {
            Ok(holder) => holder,
            Err(error) => {
                // Detach host-side state only so the guest runtime stays alive for retry.
                self.proxies.write().await.remove(&session_id);
                proxy.detach_host_only().await;
                return Err(error);
            }
        };
        if let Err(error) = proxy.set_gui_lease(holder).await {
            eprintln!(
                "windagent-runtime-host: gửi lease GUI cho phiên {} lỗi: {error}",
                proxy.session_id()
            );
        }
        Ok(Some(proxy))
    }

    /// Đổi model cho một phiên máy ảo dùng chung đang chạy: cấp lease mới cho
    /// model mới rồi xoay gateway + gọi `session/set_model` trong guest.
    pub async fn set_model(
        &self,
        state: &crate::vm::Machines,
        session_id: &SessionId,
        requested_model: &ModelRef,
    ) -> Result<ModelRef, ErrorCode> {
        let Some(proxy) = self.get(session_id).await else {
            return Err(ErrorCode::NotFound);
        };
        let concrete_model = resolve_concrete_model(state, requested_model).await?;
        let (lease, gateway_cfg) = acquire_guest_lease(
            state,
            &*state.vm.shared,
            proxy.vm_name(),
            session_id,
            &concrete_model,
        )
        .await
        .map_err(|error| {
            eprintln!(
                "windagent-runtime-host: cấp lease mới khi đổi model {session_id} lỗi: {error}"
            );
            ErrorCode::Internal
        })?;
        proxy
            .set_model(concrete_model, gateway_cfg, Some(lease))
            .await
            .map_err(|error| {
                eprintln!("windagent-runtime-host: đổi model phiên VM {session_id} lỗi: {error}");
                ErrorCode::Internal
            })
    }

    /// Đóng phiên tường minh (khi `session/delete`): `shutdown` → `detach_session`
    /// (giữ thư mục theo Q-G7-18) → thu hồi lease.
    pub async fn close_session(&self, session_id: &SessionId, graceful: bool) {
        let removed = self.proxies.write().await.remove(session_id);
        if let Some(proxy) = removed
            && let Err(error) = proxy.close(graceful).await
        {
            eprintln!(
                "windagent-runtime-host: đóng phiên máy ảo dùng chung {session_id} lỗi: {error}"
            );
        }
    }

    /// Tắt tiến trình guest của phiên nhưng giữ phiên để [`Self::connected`] mở lại.
    pub async fn park_session(&self, session_id: &SessionId) {
        let removed = self.proxies.write().await.remove(session_id);
        if let Some(proxy) = removed
            && let Err(error) = proxy.stop(true).await
        {
            eprintln!(
                "windagent-runtime-host: tạm cất phiên máy ảo dùng chung {session_id} lỗi: {error}"
            );
        }
    }

    /// Tắt các worker trong máy ảo khi host đóng: không còn ai nhận câu hỏi hay
    /// kết quả của chúng.
    pub async fn stop_workers(&self) {
        let workers: Vec<SessionId> = self
            .proxies
            .read()
            .await
            .values()
            .filter(|proxy| proxy.is_worker())
            .map(|proxy| proxy.session_id().clone())
            .collect();
        let stopping = workers
            .iter()
            .map(|session_id| self.park_session(session_id));
        futures_util::future::join_all(stopping).await;
    }

    /// Ngắt toàn bộ proxy phía host khi ứng dụng đóng mà KHÔNG dừng lượt trong guest.
    pub async fn detach_all_host_only(&self) {
        let proxies: Vec<Arc<VmSessionProxy>> = self
            .proxies
            .write()
            .await
            .drain()
            .map(|(_, proxy)| proxy)
            .collect();
        for proxy in proxies {
            proxy.detach_host_only().await;
        }
    }
}
