use super::*;

impl GuestdHub {
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(HubInner {
                sessions: StdMutex::new(HashMap::new()),
                request_timeout: REQUEST_TIMEOUT,
                hello_timeout: Duration::from_millis(HELLO_TIMEOUT_MS),
            }),
        }
    }

    #[cfg(test)]
    pub(super) fn with_timeouts(request_timeout: Duration, hello_timeout: Duration) -> Self {
        Self {
            inner: Arc::new(HubInner {
                sessions: StdMutex::new(HashMap::new()),
                request_timeout,
                hello_timeout,
            }),
        }
    }

    pub(super) fn lock_sessions(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<Session>>> {
        self.inner
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn session_opt(&self, session_id: &str) -> Option<Arc<Session>> {
        self.lock_sessions().get(session_id).cloned()
    }

    pub(super) fn session(&self, session_id: &str) -> Result<Arc<Session>, GuestdError> {
        self.session_opt(session_id).ok_or(GuestdError::NotBound)
    }

    /// Binding hiện có của phiên (nếu đã bind), không tạo listener mới.
    #[must_use]
    pub fn binding(&self, session_id: &str) -> Option<GuestdBinding> {
        self.session_opt(session_id).map(|session| GuestdBinding {
            port: session.port,
            token: session.token.clone(),
        })
    }

    /// Cấp listener loopback cho phiên. Gọi lại khi phiên đã có thì giữ nguyên
    /// cổng và token cũ.
    pub async fn bind_session(&self, session_id: &str) -> std::io::Result<GuestdBinding> {
        self.bind_session_at(session_id, None).await
    }

    /// Như [`Self::bind_session`] nhưng có thể buộc dùng đúng `preferred_port`
    /// (gắn lại VM đang chạy sau khi host khởi động lại phải trùng cổng mà
    /// chính sách mạng đã mở). Cổng bận → lỗi; phiên đã có listener thì giữ
    /// nguyên cổng/token cũ.
    pub async fn bind_session_at(
        &self,
        session_id: &str,
        preferred_port: Option<u16>,
    ) -> std::io::Result<GuestdBinding> {
        self.bind_session_inner(session_id, preferred_port, None)
            .await
    }

    /// Bind phiên với đúng cổng và token cho trước (token phiên đã lưu qua
    /// host khởi động lại để daemon cũ nối lại được). Token phải là 64 ký tự
    /// hex; cổng khác 0. Phiên đã bind thì giữ nguyên cổng/token hiện có.
    pub async fn bind_session_with(
        &self,
        session_id: &str,
        port: u16,
        token: String,
    ) -> std::io::Result<GuestdBinding> {
        if port == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "cổng guestd không hợp lệ",
            ));
        }
        if !valid_session_token(&token) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "token guestd không hợp lệ",
            ));
        }
        self.bind_session_inner(session_id, Some(port), Some(token))
            .await
    }

    pub(super) async fn bind_session_inner(
        &self,
        session_id: &str,
        preferred_port: Option<u16>,
        fixed_token: Option<String>,
    ) -> std::io::Result<GuestdBinding> {
        if let Some(existing) = self.session_opt(session_id) {
            return Ok(GuestdBinding {
                port: existing.port,
                token: existing.token.clone(),
            });
        }
        let token = match fixed_token {
            Some(token) => token,
            None => random_token().map_err(|error| std::io::Error::other(error.to_string()))?,
        };
        let listener = match preferred_port {
            Some(port) => TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?,
            None => TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?,
        };
        let port = listener.local_addr()?.port();
        let cancel = CancellationToken::new();
        let (gen_tx, _gen_rx) = watch::channel(0u64);
        let session = Arc::new(Session {
            session_id: session_id.to_string(),
            token: token.clone(),
            port,
            cancel: cancel.clone(),
            next_req_id: AtomicU64::new(0),
            conn_gen: gen_tx,
            state: StdMutex::new(SessionState::default()),
            accept_task: StdMutex::new(None),
            request_timeout: self.inner.request_timeout,
            hello_timeout: self.inner.hello_timeout,
        });
        {
            let mut sessions = self.lock_sessions();
            if let Some(existing) = sessions.get(session_id) {
                return Ok(GuestdBinding {
                    port: existing.port,
                    token: existing.token.clone(),
                });
            }
            sessions.insert(session_id.to_string(), Arc::clone(&session));
        }
        let task = tokio::spawn(accept_loop(Arc::clone(&session), listener, cancel));
        *session
            .accept_task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(task);
        Ok(GuestdBinding { port, token })
    }

    /// Gỡ phiên: đóng listener, kết nối và báo `Lost` cho mọi handle còn mở.
    pub async fn unregister_session(&self, session_id: &str) {
        let removed = self.lock_sessions().remove(session_id);
        if let Some(session) = removed {
            session.shutdown().await;
        }
    }

    /// Gỡ toàn bộ phiên đang bind trên hub (dùng khi host tắt để nhả cổng TCP
    /// mà không dừng tiến trình máy ảo).
    pub async fn unregister_all(&self) {
        let sessions: Vec<Arc<Session>> = self
            .lock_sessions()
            .drain()
            .map(|(_, session)| session)
            .collect();
        for session in sessions {
            session.shutdown().await;
        }
    }

    /// Hủy đồng bộ toàn bộ listener/kết nối đang mở (dùng trong `Drop` để
    /// tránh rò rỉ cổng TCP khi service bị drop trực tiếp trong test).
    pub fn cancel_all_sync(&self) {
        let sessions: Vec<Arc<Session>> = self
            .lock_sessions()
            .drain()
            .map(|(_, session)| session)
            .collect();
        for session in sessions {
            session.cancel.cancel();
            if let Some(task) = session
                .accept_task
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
            {
                task.abort();
            }
        }
    }

    /// Tối đa `max_bytes` byte output cuối của một lệnh đang được theo dõi;
    /// `None` khi chưa ai gắn vào lệnh đó.
    pub fn tail(&self, session_id: &str, exec_id: &str, max_bytes: usize) -> Option<Vec<u8>> {
        self.session_opt(session_id)?.tail(exec_id, max_bytes)
    }

    pub fn has_handle(&self, session_id: &str, exec_id: &str) -> bool {
        self.session_opt(session_id)
            .is_some_and(|session| session.has_handle(exec_id))
    }

    #[must_use]
    pub fn status(&self, session_id: &str) -> GuestdStatus {
        let Some(session) = self.session_opt(session_id) else {
            return GuestdStatus::default();
        };
        let state = session.lock_state();
        let info = state.info.as_ref();
        GuestdStatus {
            connected: state.active.is_some(),
            boot_id: info.map(|info| info.boot_id.clone()),
            guestd_version: info.map(|info| info.guestd_version.clone()),
            reconnects: info.map_or(0, |info| info.reconnects),
            capabilities: info
                .map(|info| info.capabilities.clone())
                .unwrap_or_default(),
            last_error: state.last_error.clone(),
        }
    }

    /// Chờ tới khi có daemon hợp lệ kết nối tới phiên.
    pub async fn wait_connected(
        &self,
        session_id: &str,
        timeout: Duration,
    ) -> Result<(), GuestdError> {
        let session = self.session(session_id)?;
        let deadline = Instant::now() + timeout;
        loop {
            if session.cancel.is_cancelled() {
                return Err(GuestdError::NotBound);
            }
            let mut rx = session.conn_gen.subscribe();
            if session.has_active_connection() {
                return Ok(());
            }
            let remaining = match deadline.checked_duration_since(Instant::now()) {
                Some(remaining) if !remaining.is_zero() => remaining,
                _ => return Err(GuestdError::Timeout),
            };
            tokio::select! {
                () = session.cancel.cancelled() => return Err(GuestdError::NotBound),
                result = tokio::time::timeout(remaining, rx.changed()) => match result {
                    Ok(Ok(())) => continue,
                    Ok(Err(_)) | Err(_) => return Err(GuestdError::Timeout),
                },
            }
        }
    }

    pub async fn spawn(
        &self,
        session_id: &str,
        req: windagent_guestd_proto::SpawnRequest,
    ) -> Result<ExecHandle, GuestdError> {
        let session = self.session(session_id)?;
        let deadline = Instant::now() + self.inner.request_timeout;
        let conn = wait_for_connection(&session, deadline).await?;
        let timeout = self.inner.request_timeout;
        let reply = send_on_conn(
            &session,
            &conn,
            Op::Spawn(req),
            Vec::new(),
            timeout,
            PendingKind::Spawn,
        )
        .await?;
        let Reply::Spawned {
            exec_id,
            pid,
            existing,
        } = reply
        else {
            return Err(unexpected_reply("spawn", &reply));
        };
        // Host luôn sinh request_id mới (uuid) cho mỗi lần spawn: guest trả
        // `existing: true` nghĩa là nó đang dùng lại request_id cũ hoặc
        // ledger lệch → coi là lỗi giao thức, không tạo handle.
        if existing {
            return Err(GuestdError::Protocol(format!(
                "guest báo exec '{exec_id}' đã tồn tại cho spawn mới"
            )));
        }
        let (handle, entry_id) = match create_handle(&session, exec_id.clone(), pid, existing) {
            Ok(created) => created,
            Err(error) => {
                let mut state = session.lock_state();
                state.pending_handle_ids.remove(&exec_id);
                state.buffered_events.remove(&exec_id);
                return Err(error);
            }
        };
        claim_buffered_events(&session, &exec_id, entry_id);
        Ok(handle)
    }

    pub async fn write_stdin(
        &self,
        session_id: &str,
        exec_id: &str,
        data: &[u8],
        close: bool,
    ) -> Result<(), GuestdError> {
        let reply = self
            .call(
                session_id,
                Op::WriteStdin {
                    exec_id: exec_id.to_string(),
                    close,
                },
                data.to_vec(),
            )
            .await?;
        expect_done(reply)
    }

    /// [`Self::write_stdin`] for a transfer: waits while the guest still has
    /// to write what it was sent before, instead of failing.
    pub async fn write_stdin_waiting(
        &self,
        session_id: &str,
        exec_id: &str,
        data: &[u8],
        close: bool,
    ) -> Result<(), GuestdError> {
        let deadline = Instant::now() + STDIN_DRAIN_TIMEOUT;
        loop {
            match self.write_stdin(session_id, exec_id, data, close).await {
                Err(GuestdError::Rejected(error))
                    if error.code == ErrorCode::Busy && Instant::now() < deadline =>
                {
                    tokio::time::sleep(STDIN_DRAIN_POLL).await;
                }
                done => return done,
            }
        }
    }

    pub async fn signal(
        &self,
        session_id: &str,
        exec_id: &str,
        signal: Signal,
    ) -> Result<(), GuestdError> {
        let reply = self
            .call(
                session_id,
                Op::Signal {
                    exec_id: exec_id.to_string(),
                    signal,
                },
                Vec::new(),
            )
            .await?;
        expect_done(reply)
    }

    pub async fn resize(
        &self,
        session_id: &str,
        exec_id: &str,
        rows: u16,
        cols: u16,
    ) -> Result<(), GuestdError> {
        let reply = self
            .call(
                session_id,
                Op::Resize {
                    exec_id: exec_id.to_string(),
                    rows,
                    cols,
                },
                Vec::new(),
            )
            .await?;
        expect_done(reply)
    }

    /// Gắn lại một exec đã tồn tại trong guest theo `exec_id`.
    pub async fn attach(&self, session_id: &str, exec_id: &str) -> Result<ExecHandle, GuestdError> {
        self.attach_from(session_id, exec_id, 0, 0).await
    }

    /// Gắn exec theo `exec_id` từ offset tuyệt đối chỉ định của mỗi luồng
    /// (phát lại phần còn trong ring rồi stream tiếp).
    pub async fn attach_from(
        &self,
        session_id: &str,
        exec_id: &str,
        stdout_offset: u64,
        stderr_offset: u64,
    ) -> Result<ExecHandle, GuestdError> {
        let session = self.session(session_id)?;
        if session.has_handle(exec_id) {
            return Err(GuestdError::Protocol(
                "exec đã được theo dõi trên hub".to_string(),
            ));
        }
        let deadline = Instant::now() + self.inner.request_timeout;
        let conn = wait_for_connection(&session, deadline).await?;
        let (handle, entry_id) = create_handle(&session, exec_id.to_string(), 0, true)?;
        let timeout = self.inner.request_timeout;
        let result = send_on_conn(
            &session,
            &conn,
            Op::Attach {
                exec_id: exec_id.to_string(),
                stdout_offset,
                stderr_offset,
            },
            Vec::new(),
            timeout,
            PendingKind::Attach {
                exec_id: exec_id.to_string(),
                entry_id,
            },
        )
        .await;
        match result {
            Ok(Reply::Attached { .. }) => Ok(handle),
            Ok(other) => {
                session.forget_handle(exec_id, entry_id);
                Err(unexpected_reply("attach", &other))
            }
            Err(error) => {
                session.forget_handle(exec_id, entry_id);
                Err(error)
            }
        }
    }

    pub async fn list_execs(
        &self,
        session_id: &str,
    ) -> Result<Vec<windagent_guestd_proto::ExecRecord>, GuestdError> {
        match self.call(session_id, Op::ListExecs, Vec::new()).await? {
            Reply::Execs { execs } => Ok(execs),
            other => Err(unexpected_reply("list_execs", &other)),
        }
    }

    pub async fn forget(&self, session_id: &str, exec_id: &str) -> Result<(), GuestdError> {
        let reply = self
            .call(
                session_id,
                Op::Forget {
                    exec_id: exec_id.to_string(),
                },
                Vec::new(),
            )
            .await?;
        expect_done(reply)
    }

    pub async fn watch_start(
        &self,
        session_id: &str,
        root: &str,
        exclude_dirs: &[String],
    ) -> Result<String, GuestdError> {
        let reply = self
            .call(
                session_id,
                Op::WatchStart {
                    root: root.to_string(),
                    exclude_dirs: exclude_dirs.to_vec(),
                },
                Vec::new(),
            )
            .await?;
        match reply {
            Reply::Watching { watch_id } => Ok(watch_id),
            other => Err(unexpected_reply("watch_start", &other)),
        }
    }

    pub async fn drain_changes(
        &self,
        session_id: &str,
        watch_id: &str,
    ) -> Result<(Vec<String>, bool), GuestdError> {
        let reply = self
            .call(
                session_id,
                Op::DrainChanges {
                    watch_id: watch_id.to_string(),
                },
                Vec::new(),
            )
            .await?;
        match reply {
            Reply::Changes { paths, overflow } => Ok((paths, overflow)),
            other => Err(unexpected_reply("drain_changes", &other)),
        }
    }

    pub async fn watch_stop(&self, session_id: &str, watch_id: &str) -> Result<(), GuestdError> {
        let reply = self
            .call(
                session_id,
                Op::WatchStop {
                    watch_id: watch_id.to_string(),
                },
                Vec::new(),
            )
            .await?;
        expect_done(reply)
    }

    pub async fn sync_copy(
        &self,
        session_id: &str,
        req: SyncCopyRequest,
    ) -> Result<SyncCopyResult, GuestdError> {
        match self.call(session_id, Op::SyncCopy(req), Vec::new()).await? {
            Reply::Synced(result) => Ok(result),
            other => Err(unexpected_reply("sync_copy", &other)),
        }
    }

    pub async fn health(
        &self,
        session_id: &str,
    ) -> Result<windagent_guestd_proto::HealthInfo, GuestdError> {
        match self.call(session_id, Op::Health, Vec::new()).await? {
            Reply::Health(info) => Ok(info),
            other => Err(unexpected_reply("health", &other)),
        }
    }

    pub(super) async fn call(
        &self,
        session_id: &str,
        op: Op,
        payload: Vec<u8>,
    ) -> Result<Reply, GuestdError> {
        let session = self.session(session_id)?;
        let deadline = Instant::now() + self.inner.request_timeout;
        let conn = wait_for_connection(&session, deadline).await?;
        let timeout = self.inner.request_timeout;
        send_on_conn(&session, &conn, op, payload, timeout, PendingKind::Normal).await
    }
}
