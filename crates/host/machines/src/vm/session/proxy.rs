use super::*;

/// Tùy chọn khởi tạo một [`VmSessionProxy`].
pub struct VmSessionProxyInit {
    pub session: Arc<Session>,
    pub workspace: Arc<Workspace>,
    pub workspace_actor: Option<Arc<WorkspaceActor>>,
    pub vm_name: String,
    pub model_ref: ModelRef,
    pub title: Option<String>,
    pub mode: Option<SessionMode>,
    pub settings: GuestAgentSettings,
    pub gateway: GuestGatewayConfig,
    pub lease: Option<LoopbackLease>,
    pub context_files: Vec<GuestContextFile>,
    pub pack_manifest: PackManifest,
    pub auto_import_on_turn_end: bool,
    pub gui_enabled: bool,
    pub worker: bool,
}

/// Proxy phía host cho MỘT phiên chạy trong máy ảo dùng chung.
pub struct VmSessionProxy {
    pub(super) session_id: SessionId,
    pub(super) vm_name: String,
    pub(super) session: Arc<Session>,
    pub(super) workspace: Arc<Workspace>,
    pub(super) workspace_actor: Option<Arc<WorkspaceActor>>,
    pub(super) meta_path: PathBuf,
    pub(super) meta: StdMutex<VmProxyMetadata>,
    pub(super) transport: Arc<dyn GuestRuntimeTransport>,
    pub(super) rpc: Mutex<Option<Arc<ActiveRpcClient>>>,
    pub(super) lease: Mutex<Option<LoopbackLease>>,
    pub(super) ingest_gate: Mutex<IngestGate>,
    pub(super) export_chunks: Arc<StdMutex<HashMap<String, Vec<GuestChangeChunk>>>>,
    /// Kết quả xem trước thay đổi gần nhất: `(seq, lúc lấy, danh sách)`.
    pub(super) preview_cache: StdMutex<Option<(u64, std::time::Instant, Vec<VmFileChange>)>>,
    pub(super) import_lock: Mutex<()>,
    /// Mỗi lúc chỉ chép một nội dung từ guest.
    pub(super) content_lock: Mutex<()>,
    pub(super) auto_import_on_turn_end: bool,
    pub(super) last_turn: LastTurn,
}

impl VmSessionProxy {
    /// Khởi tạo phiên mới trên `transport`: spawn `guest-runtime serve`, gọi
    /// `initialize { resume: false }` và lưu metadata bền.
    pub async fn start_new(
        transport: Arc<dyn GuestRuntimeTransport>,
        init: VmSessionProxyInit,
    ) -> Result<Arc<Self>, String> {
        let meta_path = metadata_path_for(init.session.log_path());
        let started = Self::start_process(transport, init).await;
        if started.is_err() {
            // Phiên sẽ chạy nơi khác: đừng để lại dấu vết rằng nó thuộc máy ảo.
            let _ = std::fs::remove_file(meta_path);
        }
        started
    }

    async fn start_process(
        transport: Arc<dyn GuestRuntimeTransport>,
        init: VmSessionProxyInit,
    ) -> Result<Arc<Self>, String> {
        let session_id = init.session.id().clone();
        let meta_path = metadata_path_for(init.session.log_path());
        let initial_meta = VmProxyMetadata {
            version: 1,
            session_id: session_id.as_str().to_string(),
            vm_name: init.vm_name.clone(),
            workspace_root: init.workspace.display_root().to_string_lossy().into_owned(),
            model_ref: init.model_ref.clone(),
            last_acked_seq: 0,
            exec_id: None,
            pack_manifest: init.pack_manifest,
            closed: false,
            gui_enabled: init.gui_enabled,
            worker: init.worker,
        };
        save_proxy_metadata(&meta_path, &initial_meta)?;

        let proxy = Arc::new(Self {
            session_id: session_id.clone(),
            vm_name: init.vm_name,
            session: init.session,
            workspace: init.workspace,
            workspace_actor: init.workspace_actor,
            meta_path,
            meta: StdMutex::new(initial_meta),
            transport,
            rpc: Mutex::new(None),
            lease: Mutex::new(init.lease),
            ingest_gate: Mutex::new(IngestGate::live()),
            export_chunks: Arc::new(StdMutex::new(HashMap::new())),
            preview_cache: StdMutex::new(None),
            import_lock: Mutex::new(()),
            content_lock: Mutex::new(()),
            auto_import_on_turn_end: init.auto_import_on_turn_end,
            last_turn: LastTurn::default(),
        });

        let conn = proxy.transport.spawn_serve(session_id.as_str()).await?;
        let exec_id = conn.exec_id.clone();
        let client = proxy.attach_connection(conn);
        *proxy.rpc.lock().await = Some(Arc::clone(&client));

        let init_result: GuestInitializeResult = client
            .call(
                METHOD_INITIALIZE,
                &GuestInitializeParams {
                    protocol_version: GUEST_RUNTIME_PROTOCOL_VERSION,
                    session_id: session_id.clone(),
                    model_ref: init.model_ref,
                    title: init.title,
                    mode: init.mode,
                    settings: init.settings,
                    gateway: init.gateway,
                    context_files: init.context_files,
                    resume: false,
                },
                RPC_INITIALIZE_TIMEOUT,
            )
            .await?;
        let _ = init_result;

        proxy.update_meta(|meta| {
            meta.exec_id = Some(exec_id);
            meta.closed = false;
        })?;
        Ok(proxy)
    }

    /// Gắn lại phiên đã tồn tại sau khi host khởi động lại:
    /// 1. Bật bộ đệm sự kiện trước khi gắn kênh để không bị đảo thứ tự `seq`.
    /// 2. Thử gắn lại exec `guest-runtime` đang sống qua `transport.try_reattach`;
    ///    nếu còn sống và trả lời `ping` thì gửi `gateway/rotate`.
    /// 3. Nếu tiến trình cũ đã chết/thoát, spawn lại và gửi `initialize { resume: true }`.
    /// 4. Gọi `events/since { seq: last_acked_seq }` để bù toàn bộ sự kiện còn
    ///    thiếu, sau đó xả hàng đợi sống (idempotent theo `seq`).
    #[allow(clippy::too_many_arguments)]
    pub async fn reattach(
        transport: Arc<dyn GuestRuntimeTransport>,
        session: Arc<Session>,
        workspace: Arc<Workspace>,
        workspace_actor: Option<Arc<WorkspaceActor>>,
        settings: GuestAgentSettings,
        new_gateway: GuestGatewayConfig,
        new_lease: Option<LoopbackLease>,
        auto_import_on_turn_end: bool,
    ) -> Result<Arc<Self>, String> {
        let session_id = session.id().clone();
        let meta_path = metadata_path_for(session.log_path());
        let saved = read_proxy_metadata(session.log_path())?.ok_or_else(|| {
            format!(
                "Không tìm thấy metadata proxy cho phiên {} tại {}",
                session_id,
                meta_path.display()
            )
        })?;
        if saved.closed {
            return Err(format!("Phiên máy ảo dùng chung {session_id} đã đóng."));
        }
        let vm_name = saved.vm_name.clone();
        let saved_exec_id = saved.exec_id.clone();
        let model_ref = saved.model_ref.clone();

        let proxy = Arc::new(Self {
            session_id: session_id.clone(),
            vm_name,
            session: Arc::clone(&session),
            workspace,
            workspace_actor,
            meta_path,
            meta: StdMutex::new(saved),
            transport,
            rpc: Mutex::new(None),
            lease: Mutex::new(new_lease),
            ingest_gate: Mutex::new(IngestGate::buffering()),
            export_chunks: Arc::new(StdMutex::new(HashMap::new())),
            preview_cache: StdMutex::new(None),
            import_lock: Mutex::new(()),
            content_lock: Mutex::new(()),
            auto_import_on_turn_end,
            last_turn: LastTurn::default(),
        });

        let (client, respawned) = Self::connect_reattach_client(
            &proxy,
            &session,
            &session_id,
            saved_exec_id.as_deref(),
            model_ref,
            settings,
            new_gateway,
        )
        .await?;
        let exec_id = client.exec_id.clone();
        *proxy.rpc.lock().await = Some(Arc::clone(&client));
        proxy.update_meta(|meta| {
            meta.exec_id = Some(exec_id);
        })?;

        // Bù mọi sự kiện phát sinh khi host không có mặt, sau đó xả bộ đệm sống.
        let replay: GuestEventsSinceResult = client
            .call(
                METHOD_EVENTS_SINCE,
                &GuestEventsSinceParams {
                    seq: SafeU64::saturating(proxy.last_acked_seq()),
                },
                RPC_CALL_TIMEOUT,
            )
            .await?;

        let mut completed_turns = Vec::new();
        {
            let mut gate = proxy.ingest_gate.lock().await;
            for event in replay.events {
                if let Some(turn_id) = proxy.ingest_journal_event_locked(event).await? {
                    completed_turns.push(turn_id);
                }
            }
            let drained = std::mem::take(&mut gate.buffered);
            gate.buffering = false;
            for event in drained {
                if let Some(turn_id) = proxy.ingest_journal_event_locked(event).await? {
                    completed_turns.push(turn_id);
                }
            }
        }

        if respawned {
            proxy.end_open_turns().await;
        }

        // Nếu trong lúc host đóng có lượt đã hoàn tất, tự kiểm tra và tạo ChangeSet chờ duyệt.
        if proxy.auto_import_on_turn_end
            && let Some(last_turn) = completed_turns.pop()
        {
            let proxy_bg = Arc::clone(&proxy);
            tokio::spawn(async move {
                if let Err(error) = proxy_bg.import_changes(Some(last_turn)).await {
                    eprintln!(
                        "windagent-runtime-host: tự động lấy thay đổi sau khi gắn lại phiên {} lỗi: {error}",
                        proxy_bg.session_id
                    );
                }
            });
        }

        Ok(proxy)
    }

    #[must_use]
    pub fn session_id(&self) -> &SessionId {
        &self.session_id
    }

    #[must_use]
    pub fn vm_name(&self) -> &str {
        &self.vm_name
    }

    #[must_use]
    pub fn gui_enabled(&self) -> bool {
        self.meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .gui_enabled
    }

    #[must_use]
    pub(super) fn is_worker(&self) -> bool {
        self.meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .worker
    }

    /// Bật/tắt công cụ GUI trong guest-runtime (`session/set_gui`).
    pub async fn set_gui(
        &self,
        enabled: bool,
        display: Option<String>,
        socket: Option<String>,
    ) -> Result<(), String> {
        let client = self.active_rpc().await?;
        let _res: GuestSessionSetGuiResult = client
            .call(
                METHOD_SESSION_SET_GUI,
                &GuestSessionSetGuiParams {
                    enabled,
                    display,
                    socket,
                },
                RPC_CALL_TIMEOUT,
            )
            .await?;
        Ok(())
    }

    /// Báo bên giữ quyền điều khiển màn hình cho guest-runtime (`gui/lease`).
    pub async fn set_gui_lease(&self, holder: VmDisplayLeaseHolder) -> Result<(), String> {
        let client = self.active_rpc().await?;
        let holder = match holder {
            VmDisplayLeaseHolder::Agent => GuestGuiLeaseHolder::Agent,
            VmDisplayLeaseHolder::Human => GuestGuiLeaseHolder::Human,
        };
        let _res: GuestGuiLeaseResult = client
            .call(
                METHOD_GUI_LEASE,
                &GuestGuiLeaseParams { holder },
                RPC_CALL_TIMEOUT,
            )
            .await?;
        Ok(())
    }

    #[must_use]
    pub fn last_acked_seq(&self) -> u64 {
        self.meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .last_acked_seq
    }

    #[must_use]
    pub fn pack_manifest(&self) -> PackManifest {
        self.meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pack_manifest
            .clone()
    }

    pub(super) fn attach_connection(
        self: &Arc<Self>,
        conn: GuestConnection,
    ) -> Arc<ActiveRpcClient> {
        let weak = Arc::downgrade(self);
        let chunks = Arc::clone(&self.export_chunks);
        let on_notify: Arc<dyn Fn(String, Value) -> BoxFuture<'static, ()> + Send + Sync> =
            Arc::new(move |method: String, params: Value| {
                let weak = weak.clone();
                let chunks = Arc::clone(&chunks);
                Box::pin(async move {
                    if method == NOTIFY_CHANGES_CHUNK {
                        if let Ok(chunk) = serde_json::from_value::<GuestChangeChunk>(params) {
                            let key = chunk
                                .export_id
                                .clone()
                                .unwrap_or_else(|| "default".to_string());
                            chunks
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .entry(key)
                                .or_default()
                                .push(chunk);
                        }
                        return;
                    }
                    if method == NOTIFY_RUNTIME_NOTICE {
                        if let Ok(notice) = serde_json::from_value::<GuestRuntimeNotice>(params) {
                            eprintln!(
                                "windagent-guest-runtime[{:?}]: {}",
                                notice.level, notice.message
                            );
                        }
                        return;
                    }
                    let Some(proxy) = weak.upgrade() else {
                        return;
                    };
                    match method.as_str() {
                        NOTIFY_SESSION_UPDATE => {
                            if let Ok(ev) =
                                serde_json::from_value::<GuestSessionUpdateNotification>(params)
                            {
                                let _ = proxy
                                    .handle_incoming_journal_event(
                                        GuestJournalEvent::SessionUpdate(ev),
                                    )
                                    .await;
                            }
                        }
                        NOTIFY_WORKSPACE_UPDATE => {
                            if let Ok(ev) =
                                serde_json::from_value::<GuestWorkspaceUpdateNotification>(params)
                            {
                                let _ = proxy
                                    .handle_incoming_journal_event(
                                        GuestJournalEvent::WorkspaceUpdate(ev),
                                    )
                                    .await;
                            }
                        }
                        NOTIFY_ACTIVITY => {
                            if let Ok(activity) = serde_json::from_value(params) {
                                proxy.take_activity(activity);
                            }
                        }
                        NOTIFY_HOST_CALL => {
                            if let Ok(call) = serde_json::from_value(params) {
                                proxy.answer_host_call(call);
                            }
                        }
                        _ => {}
                    }
                })
            });
        let weak = Arc::downgrade(self);
        let on_lost = Box::pin(async move {
            if let Some(proxy) = weak.upgrade() {
                proxy.end_open_turns().await;
            }
        });
        ActiveRpcClient::start(conn, on_notify, on_lost)
    }

    /// Lượt đang chạy trong một tiến trình đã mất thì không bao giờ tự báo xong.
    pub(super) async fn end_open_turns(&self) {
        let ended = match self.session.interrupt_open_turns().await {
            Ok(ended) => ended,
            Err(error) => {
                eprintln!(
                    "windagent-runtime-host: không kết thúc được lượt dở của phiên {}: {error}",
                    self.session_id
                );
                return;
            }
        };
        if let Some(workspace) = &self.workspace_actor {
            for turn_id in &ended {
                workspace.end_turn(turn_id).await;
            }
        }
        if let Some(turn_id) = ended.into_iter().next_back() {
            self.turn_was_ended(TurnOutcome {
                turn_id,
                state: TurnState::Interrupted,
                stop_reason: "interrupted".to_owned(),
                error: Some("Máy ảo dùng chung đã tắt giữa lượt.".to_owned()),
            });
        }
    }

    /// Còn nối với tiến trình guest và báo sự kiện về đúng bản này của phiên.
    pub(super) async fn serves(&self, session: &Arc<Session>) -> bool {
        Arc::ptr_eq(&self.session, session) && !self.is_gone().await
    }

    /// Kết nối tới tiến trình trong máy ảo đã mất; phải gắn lại mới dùng tiếp được.
    pub async fn is_gone(&self) -> bool {
        self.rpc
            .lock()
            .await
            .as_ref()
            .is_none_or(|client| client.is_gone())
    }

    /// Ghi việc agent làm trong guest theo đúng đường của các phiên khác: thao
    /// tác màn hình qua bộ ghi của phiên, lệnh qua audit của host. Guest chỉ
    /// được nói về phiên của chính nó.
    pub fn take_activity(&self, activity: GuestActivity) {
        match activity {
            GuestActivity::Gui(mut step) => {
                step.session_id = self.session_id.clone();
                if let Some(recorder) = self.session.gui_recorder() {
                    recorder.record(step);
                }
            }
            GuestActivity::Command { ts, mut record } => {
                let (Some(audit), Some(fields)) = (self.workspace.audit(), record.as_object_mut())
                else {
                    return;
                };
                fields.insert("session_id".to_owned(), json!(self.session_id.as_str()));
                fields.insert("session_title".to_owned(), json!(self.session.title().ok()));
                fields.insert("sandbox".to_owned(), json!("vm"));
                let ts = i64::try_from(ts.get()).unwrap_or(i64::MAX);
                let _ = audit.append(AuditRecord::at(AuditKind::Command, record, ts));
            }
        }
    }

    pub(super) async fn handle_incoming_journal_event(self: &Arc<Self>, event: GuestJournalEvent) {
        let completed_turn = {
            let mut gate = self.ingest_gate.lock().await;
            if gate.buffering {
                gate.buffered.push(event);
                return;
            }
            match self.ingest_journal_event_locked(event).await {
                Ok(turn) => turn,
                Err(error) => {
                    eprintln!(
                        "windagent-runtime-host: lỗi gương sự kiện guest cho phiên {}: {error}",
                        self.session_id
                    );
                    None
                }
            }
        };

        if let Some(turn_id) = completed_turn
            && self.auto_import_on_turn_end
        {
            let proxy_bg = Arc::clone(self);
            tokio::spawn(async move {
                if let Err(error) = proxy_bg.import_changes(Some(turn_id)).await {
                    eprintln!(
                        "windagent-runtime-host: tự động tạo ChangeSet cuối lượt cho phiên {} lỗi: {error}",
                        proxy_bg.session_id
                    );
                }
            });
        }
    }

    /// Gương một sự kiện từ guest (gọi khi đã giữ khóa `ingest_gate`).
    /// Trả `Ok(Some(turn_id))` khi vừa ghi một `TurnCompleted { Completed }`.
    pub(super) async fn ingest_journal_event_locked(
        self: &Arc<Self>,
        event: GuestJournalEvent,
    ) -> Result<Option<TurnId>, String> {
        let guest_seq = event.seq();
        let current_acked = self.last_acked_seq();
        if guest_seq <= current_acked {
            // Idempotent: seq <= seq đã ghi thì bỏ qua.
            return Ok(None);
        }

        let mut completed_turn: Option<TurnId> = None;
        let mut ended_any_turn: Option<TurnId> = None;
        let mut outcome: Option<TurnOutcome> = None;

        match event {
            GuestJournalEvent::SessionUpdate(ev) => {
                let mut update = ev.notification.update;
                self.rewrite_guest_provider_in_update(&mut update);
                if let SessionUpdate::ToolCallUpdate {
                    content_ref: Some(ref content_ref),
                    ..
                } = update
                {
                    self.keep_content(content_ref.clone());
                }
                if let SessionUpdate::TurnCompleted {
                    ref turn_id,
                    state,
                    ref stop_reason,
                    ref error,
                    ..
                } = update
                {
                    outcome = Some(TurnOutcome {
                        turn_id: turn_id.clone(),
                        state,
                        stop_reason: stop_reason.clone(),
                        error: error.clone(),
                    });
                    ended_any_turn = Some(turn_id.clone());
                    if state == TurnState::Completed {
                        completed_turn = Some(turn_id.clone());
                    }
                }
                // Lượt host đã kết thúc khi mất kết nối thì không kết thúc lần nữa.
                let already_ended = ended_any_turn.as_ref().is_some_and(|turn_id| {
                    matches!(self.session.turn(turn_id), Ok(Some(turn)) if turn.is_terminal())
                });
                if !already_ended {
                    self.session
                        .ingest_external_update(update, None)
                        .await
                        .map_err(|error| format!("ingest_external_update lỗi: {error}"))?;
                }
            }
            GuestJournalEvent::WorkspaceUpdate(_ev) => {
                // Sự kiện workspace bên trong guest không ghi đè workspace host;
                // thay đổi mã đi qua `changes/export` → ChangeSet ba chiều.
            }
        }

        self.update_meta(|meta| {
            if guest_seq > meta.last_acked_seq {
                meta.last_acked_seq = guest_seq;
            }
        })?;

        if let Some(turn_id) = ended_any_turn
            && let Some(ws_actor) = &self.workspace_actor
        {
            ws_actor.end_turn(&turn_id).await;
        }
        if let Some(outcome) = outcome {
            self.turn_was_ended(outcome);
        }

        Ok(completed_turn)
    }

    /// Chép nền một nội dung về host. Không chờ ở đây: nơi gọi đang giữ
    /// đường nhận thông báo, mà câu trả lời của guest cũng đi qua đường đó.
    fn keep_content(self: &Arc<Self>, content_ref: ContentRef) {
        let proxy = Arc::clone(self);
        tokio::spawn(async move {
            if let Err(error) = proxy.fetch_content(&content_ref).await {
                eprintln!(
                    "windagent-runtime-host: chưa chép được nội dung {content_ref} của phiên {}: {error}",
                    proxy.session_id
                );
            }
        });
    }

    /// Có nội dung `content_ref` trong kho của host, chép từ guest nếu thiếu.
    pub async fn fetch_content(&self, content_ref: &ContentRef) -> Result<(), String> {
        let hash = Sha256Hex::parse(content_ref.as_str()).map_err(|error| error.to_string())?;
        let _one_at_a_time = self.content_lock.lock().await;
        let objects = self.workspace.objects().clone();
        if objects.exists(&hash) {
            return Ok(());
        }
        let client = self.active_rpc().await?;
        let mut bytes = Vec::new();
        loop {
            let part: GuestContentReadResult = client
                .call(
                    METHOD_CONTENT_READ,
                    &GuestContentReadParams {
                        content_ref: content_ref.clone(),
                        offset: SafeU64::saturating(bytes.len() as u64),
                    },
                    RPC_CALL_TIMEOUT,
                )
                .await?;
            let total = part.total_bytes.get();
            if total > CONTENT_MAX_BYTES {
                return Err(format!("nội dung quá lớn ({total} byte)"));
            }
            let read = decode_base64(&part.data_base64)
                .map_err(|_| "guest trả dữ liệu base64 hỏng".to_string())?;
            let ended = read.is_empty();
            bytes.extend(read);
            if bytes.len() as u64 >= total {
                break;
            }
            if ended {
                return Err(format!("guest chỉ trả {} trên {total} byte", bytes.len()));
            }
        }
        let stored = tokio::task::spawn_blocking(move || {
            let stored = objects.put_bytes(&bytes)?;
            if stored != hash {
                objects.remove(&stored)?;
            }
            Ok::<_, std::io::Error>(stored == hash)
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
        if stored {
            Ok(())
        } else {
            Err("nội dung guest trả không khớp mã của nó".to_string())
        }
    }

    /// Thay `provider_id = "guest-gateway"` nội bộ của guest bằng provider thật
    /// của phiên trên host để UI hiển thị đúng tên model/provider.
    pub(super) fn rewrite_guest_provider_in_update(&self, update: &mut SessionUpdate) {
        let host_model = self
            .meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .model_ref
            .clone();
        match update {
            SessionUpdate::TurnStarted { model_ref, .. }
            | SessionUpdate::ModelChanged { model_ref, .. } => {
                if model_ref.provider_id.as_str() == "guest-gateway" {
                    model_ref.provider_id = host_model.provider_id;
                }
            }
            SessionUpdate::ModelCallStarted { provider_id, .. }
                if provider_id.as_str() == "guest-gateway" =>
            {
                *provider_id = host_model.provider_id;
            }
            _ => {}
        }
    }

    /// Gửi sự kiện giả lập trực tiếp qua đường gương (hữu ích cho kiểm thử đơn vị
    /// tính idempotent theo `seq`).
    pub async fn ingest_session_update_for_test(
        self: &Arc<Self>,
        ev: GuestSessionUpdateNotification,
    ) -> Result<bool, String> {
        let before = self.last_acked_seq();
        let gate = self.ingest_gate.lock().await;
        let _ = self
            .ingest_journal_event_locked(GuestJournalEvent::SessionUpdate(ev))
            .await?;
        drop(gate);
        Ok(self.last_acked_seq() > before)
    }

    pub fn update_meta<F>(&self, f: F) -> Result<(), String>
    where
        F: FnOnce(&mut VmProxyMetadata),
    {
        let snapshot = {
            let mut guard = self
                .meta
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            f(&mut guard);
            guard.clone()
        };
        save_proxy_metadata(&self.meta_path, &snapshot)
    }

    pub(super) async fn active_rpc(&self) -> Result<Arc<ActiveRpcClient>, String> {
        let client = self.rpc.lock().await.clone();
        client.filter(|client| !client.is_gone()).ok_or_else(|| {
            format!(
                "Phiên {} chưa nối với máy ảo dùng chung (máy đã tắt hoặc tiến trình đã thoát)",
                self.session_id
            )
        })
    }

    pub async fn ping(&self) -> Result<GuestPingResult, String> {
        let client = self.active_rpc().await?;
        client
            .call(METHOD_PING, &GuestPingParams {}, RPC_CALL_TIMEOUT)
            .await
    }

    pub async fn turn_start(
        &self,
        prompt: String,
        attachments: Vec<ContentBlock>,
    ) -> Result<TurnId, String> {
        let client = self.active_rpc().await?;
        let res: GuestTurnStartResult = client
            .call(
                METHOD_TURN_START,
                &GuestTurnStartParams {
                    prompt,
                    attachments,
                },
                RPC_CALL_TIMEOUT,
            )
            .await?;
        Ok(res.turn_id)
    }

    pub async fn turn_cancel(&self, turn_id: &TurnId) -> Result<TurnState, String> {
        let client = self.active_rpc().await?;
        let res: GuestTurnCancelResult = client
            .call(
                METHOD_TURN_CANCEL,
                &GuestTurnCancelParams {
                    turn_id: turn_id.clone(),
                },
                RPC_CALL_TIMEOUT,
            )
            .await?;
        Ok(res.state)
    }

    /// Xin lượt dừng sau bước đang làm, hoặc rút lời xin đó.
    pub async fn turn_pause(&self, turn_id: &TurnId, on: bool) -> Result<(), String> {
        let client = self.active_rpc().await?;
        let _: GuestTurnPauseResult = client
            .call(
                METHOD_TURN_PAUSE,
                &GuestTurnPauseParams {
                    turn_id: turn_id.clone(),
                    on,
                },
                RPC_CALL_TIMEOUT,
            )
            .await?;
        Ok(())
    }

    pub async fn turn_steer(&self, turn_id: &TurnId, text: String) -> Result<bool, String> {
        let client = self.active_rpc().await?;
        let res: GuestTurnSteerResult = client
            .call(
                METHOD_TURN_STEER,
                &GuestTurnSteerParams {
                    turn_id: turn_id.clone(),
                    text,
                },
                RPC_CALL_TIMEOUT,
            )
            .await?;
        Ok(res.accepted)
    }

    /// Đổi model của phiên: xoay lease gateway mới (`gateway/rotate`) rồi gọi
    /// `session/set_model` trong guest; thu hồi lease cũ sau khi xoay xong.
    pub async fn set_model(
        &self,
        model_ref: ModelRef,
        new_gateway: GuestGatewayConfig,
        new_lease: Option<LoopbackLease>,
    ) -> Result<ModelRef, String> {
        let client = self.active_rpc().await?;
        let _rot: GuestGatewayRotateResult = client
            .call(
                METHOD_GATEWAY_ROTATE,
                &GuestGatewayRotateParams {
                    base_url: new_gateway.base_url,
                    token: new_gateway.token,
                    protocol: Some(new_gateway.protocol),
                },
                RPC_CALL_TIMEOUT,
            )
            .await?;

        self.update_meta(|meta| {
            meta.model_ref = model_ref.clone();
        })?;

        let old_lease = {
            let mut slot = self.lease.lock().await;
            std::mem::replace(&mut *slot, new_lease)
        };
        if let Some(old) = old_lease {
            old.release().await;
        }

        let _res: GuestSessionSetModelResult = client
            .call(
                METHOD_SESSION_SET_MODEL,
                &GuestSessionSetModelParams {
                    model_ref: model_ref.clone(),
                },
                RPC_CALL_TIMEOUT,
            )
            .await?;
        Ok(model_ref)
    }

    pub async fn set_mode(&self, mode: SessionMode) -> Result<SessionMode, String> {
        let client = self.active_rpc().await?;
        let res: GuestSessionSetModeResult = client
            .call(
                METHOD_SESSION_SET_MODE,
                &GuestSessionSetModeParams { mode },
                RPC_CALL_TIMEOUT,
            )
            .await?;
        Ok(res.mode)
    }

    /// Trả kèm `true` khi tiến trình cũ đã mất và phải chạy tiến trình mới.
    async fn connect_reattach_client(
        proxy: &Arc<Self>,
        session: &Arc<Session>,
        session_id: &SessionId,
        saved_exec_id: Option<&str>,
        model_ref: ModelRef,
        settings: GuestAgentSettings,
        new_gateway: GuestGatewayConfig,
    ) -> Result<(Arc<ActiveRpcClient>, bool), String> {
        let mut reattached_client: Option<Arc<ActiveRpcClient>> = None;
        if let Some(conn) = proxy
            .transport
            .try_reattach(session_id.as_str(), saved_exec_id)
            .await?
        {
            let client = proxy.attach_connection(conn);
            let ping_ok: Result<GuestPingResult, String> = client
                .call(METHOD_PING, &GuestPingParams {}, RPC_REATTACH_PING_TIMEOUT)
                .await;
            if ping_ok.is_ok_and(|res| res.pong) {
                let _rot: GuestGatewayRotateResult = client
                    .call(
                        METHOD_GATEWAY_ROTATE,
                        &GuestGatewayRotateParams {
                            base_url: new_gateway.base_url.clone(),
                            token: new_gateway.token.clone(),
                            protocol: Some(new_gateway.protocol),
                        },
                        RPC_CALL_TIMEOUT,
                    )
                    .await?;
                reattached_client = Some(client);
            } else {
                client.disconnect().await;
            }
        }

        let client = match reattached_client {
            Some(client) => (client, false),
            None => {
                // Tiến trình guest-runtime trước đã kết thúc: khởi động lại với `resume: true`.
                let conn = proxy.transport.spawn_serve(session_id.as_str()).await?;
                let client = proxy.attach_connection(conn);
                let mode = session.mode().ok();
                let init: GuestInitializeResult = client
                    .call(
                        METHOD_INITIALIZE,
                        &GuestInitializeParams {
                            protocol_version: GUEST_RUNTIME_PROTOCOL_VERSION,
                            session_id: session_id.clone(),
                            model_ref,
                            title: None,
                            mode,
                            settings,
                            gateway: new_gateway,
                            context_files: Vec::new(),
                            resume: true,
                        },
                        RPC_INITIALIZE_TIMEOUT,
                    )
                    .await?;
                // Máy tắt đột ngột có thể làm mất phần cuối nhật ký trong guest:
                // các số thứ tự đó sẽ được dùng lại cho sự kiện mới.
                proxy.update_meta(|meta| {
                    meta.last_acked_seq = meta.last_acked_seq.min(init.seq_head.get());
                })?;
                (client, true)
            }
        };
        Ok(client)
    }
}

impl VmSessionProxy {
    /// Màn hình của phiên đã dựng xong: bật công cụ GUI cho agent.
    pub(in crate::vm) async fn screen_ready(
        &self,
        display: String,
        socket: String,
        holder: VmDisplayLeaseHolder,
    ) {
        let session_id = &self.session_id;
        if let Err(error) = self.set_gui(true, Some(display), Some(socket)).await {
            eprintln!(
                "windagent-runtime-host: báo bật công cụ GUI cho phiên {session_id} lỗi: {error}"
            );
            return;
        }
        if let Err(error) = self.set_gui_lease(holder).await {
            eprintln!("windagent-runtime-host: gửi lease GUI cho phiên {session_id} lỗi: {error}");
        }
    }
}
