use super::*;

pub(super) struct DisplaySession {
    pub(super) listener: Arc<TcpListener>,
    pub(super) screen_port: u16,
    pub(super) root_workload: bool,
    pub(super) network: StdMutex<windagent_vm::VmNetworkPreset>,
    pub(super) inner: StdMutex<DisplayInner>,
    pub(super) guest_id: AtomicU64,
    /// Id của peer guest đã xác thực và đang giữ suất kết nối.
    pub(super) guest_claim: AtomicU64,
    /// Số peer đang xác thực preface đồng thời (giới hạn chống chiếm suất).
    pub(super) auth_pending: AtomicU64,
    pub(super) viewer_id: AtomicU64,
    pub(super) next_guest_id: AtomicU64,
    pub(super) next_viewer_id: AtomicU64,
    pub(super) wait_guest_timeout: Duration,
    pub(super) ticket_ttl: Duration,
    pub(super) guest_preface_timeout: Duration,
}

impl DisplaySession {
    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, DisplayInner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn shutdown(&self) {
        let (ws, accept_cancel, accept_task, viewer, pending_guest, guest_token) = {
            let mut inner = self.lock();
            inner.lease = DisplayLeaseHolder::Agent;
            (
                inner.ws.take(),
                inner.accept_cancel.take(),
                inner.accept_task.take(),
                inner.viewer.take(),
                inner.pending_guest.take(),
                inner.guest_token.take(),
            )
        };
        self.guest_id.store(0, Ordering::Release);
        self.guest_claim.store(0, Ordering::Release);
        self.viewer_id.store(0, Ordering::Release);
        if let Some(cancel) = accept_cancel {
            cancel.cancel();
        }
        if let Some(task) = accept_task {
            task.abort();
        }
        if let Some(ws) = ws {
            ws.shutdown.cancel();
            ws.task.abort();
        }
        if let Some(viewer) = viewer {
            viewer.cancel.cancel();
            drop(viewer);
        }
        drop(pending_guest);
        drop(guest_token);
    }

    pub(super) fn attach_guest(&self, guest: GuestConn) {
        let mut inner = self.lock();
        if inner.ws.is_none() {
            drop(inner);
            drop(guest);
            return;
        }
        if let Some(slot) = inner.viewer.as_mut()
            && let Some(tx) = slot.guest_tx.take()
        {
            let old = inner.pending_guest.take();
            drop(inner);
            drop(old);
            let _ = tx.send(guest);
            return;
        }
        let old = inner.pending_guest.replace(guest);
        drop(inner);
        drop(old);
    }

    pub(super) fn clear_viewer_slot(&self, viewer_id: u64) {
        let mut inner = self.lock();
        if inner
            .viewer
            .as_ref()
            .is_some_and(|slot| slot.id == viewer_id)
        {
            inner.viewer = None;
        }
    }

    pub(super) fn consume_ticket(&self, provided: &str) -> bool {
        let mut inner = self.lock();
        let Some(ws) = inner.ws.as_mut() else {
            return false;
        };
        let Some(ticket) = ws.ticket.as_mut() else {
            return false;
        };
        let matched = token_matches(&ticket.value, provided);
        let valid = !ticket.used && Instant::now() <= ticket.expires_at;
        if matched && valid {
            ticket.used = true;
            true
        } else {
            false
        }
    }

    pub(super) fn expected_guest_token(&self) -> Option<String> {
        self.lock().guest_token.clone()
    }

    pub(super) fn lease(&self) -> DisplayLeaseHolder {
        self.lock().lease
    }

    pub(super) fn set_lease(&self, holder: DisplayLeaseHolder) {
        self.lock().lease = holder;
    }
}

impl Drop for DisplaySession {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub(super) enum ConnKind {
    Guest,
    Viewer,
}

/// Gỡ cờ kết nối khi stream đóng; so id để không xóa nhầm kết nối mới hơn.
pub(super) struct ConnGuard {
    pub(super) session: Arc<DisplaySession>,
    pub(super) kind: ConnKind,
    pub(super) id: u64,
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        match self.kind {
            ConnKind::Guest => {
                let _ = self.session.guest_id.compare_exchange(
                    self.id,
                    0,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
                let _ = self.session.guest_claim.compare_exchange(
                    self.id,
                    0,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
            }
            ConnKind::Viewer => {
                let _ = self.session.viewer_id.compare_exchange(
                    self.id,
                    0,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
            }
        }
    }
}

pub(super) struct GuestConn {
    pub(super) stream: TcpStream,
    pub(super) _guard: ConnGuard,
}

/// Gỡ đếm số peer đang xác thực khi tác vụ kết thúc (kể cả lỗi/hủy).
pub(super) struct AuthGuard {
    pub(super) session: Arc<DisplaySession>,
}

impl Drop for AuthGuard {
    fn drop(&mut self) {
        self.session.auth_pending.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(super) async fn accept_loop(session: Arc<DisplaySession>, cancel: CancellationToken) {
    loop {
        let accepted = tokio::select! {
            () = cancel.cancelled() => break,
            accepted = session.listener.accept() => accepted,
        };
        let (stream, peer) = match accepted {
            Ok(pair) => pair,
            Err(_) => {
                tokio::time::sleep(ACCEPT_RETRY_DELAY).await;
                continue;
            }
        };
        if peer.ip() != IpAddr::V4(Ipv4Addr::LOCALHOST) {
            continue;
        }
        let _ = stream.set_nodelay(true);
        let pending = session.auth_pending.fetch_add(1, Ordering::AcqRel) + 1;
        if pending > MAX_GUEST_AUTH_PENDING {
            session.auth_pending.fetch_sub(1, Ordering::AcqRel);
            // Quá nhiều peer đang chờ xác thực: đóng ngay, không giữ suất.
            continue;
        }
        let id = session.next_guest_id.fetch_add(1, Ordering::Relaxed) + 1;
        let session_auth = Arc::clone(&session);
        let cancel_auth = cancel.clone();
        tokio::spawn(async move {
            let _auth_guard = AuthGuard {
                session: Arc::clone(&session_auth),
            };
            let mut stream = stream;
            let authenticated = match session_auth.expected_guest_token() {
                Some(expected) => {
                    authenticate_guest(
                        &mut stream,
                        &expected,
                        session_auth.guest_preface_timeout,
                        &cancel_auth,
                    )
                    .await
                }
                None => false,
            };
            if !authenticated || cancel_auth.is_cancelled() {
                return;
            }
            if session_auth
                .guest_claim
                .compare_exchange(0, id, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                // Đã có guest khác xác thực xong và đang giữ suất: đóng peer mới.
                return;
            }
            let guard = ConnGuard {
                session: Arc::clone(&session_auth),
                kind: ConnKind::Guest,
                id,
            };
            session_auth.guest_id.store(id, Ordering::Release);
            session_auth.attach_guest(GuestConn {
                stream,
                _guard: guard,
            });
        });
    }
}

pub(super) async fn authenticate_guest(
    stream: &mut TcpStream,
    expected: &str,
    timeout: Duration,
    cancel: &CancellationToken,
) -> bool {
    let read_preface = async {
        let mut line = Vec::new();
        loop {
            if line.len() >= GUEST_PREFACE_MAX_BYTES {
                return false;
            }
            let mut byte = [0u8; 1];
            match stream.read(&mut byte).await {
                Ok(0) | Err(_) => return false,
                Ok(_) => {}
            }
            if byte[0] == b'\n' {
                break;
            }
            line.push(byte[0]);
        }
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        let Ok(text) = std::str::from_utf8(&line) else {
            return false;
        };
        let Some(token) = text.strip_prefix(GUEST_PREFACE_PREFIX) else {
            return false;
        };
        token_matches(expected, token)
    };
    tokio::select! {
        () = cancel.cancelled() => false,
        ok = tokio::time::timeout(timeout, read_preface) => matches!(ok, Ok(true)),
    }
}
