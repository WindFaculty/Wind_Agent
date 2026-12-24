use super::*;

/// Sự kiện byte đến từ tiến trình `windagent-guest-runtime serve`.
#[derive(Debug)]
pub enum TransportEvent {
    Stdout(Vec<u8>),
    Stderr(Vec<u8>),
    Exit {
        code: Option<i32>,
        signal: Option<i32>,
    },
    Lost(String),
}

/// Kênh ghi stdin vào tiến trình `windagent-guest-runtime serve`.
pub trait GuestStreamWriter: Send + Sync {
    fn write<'a>(&'a self, data: &'a [u8], close: bool) -> BoxFuture<'a, Result<(), String>>;
}

/// Một kết nối sống tới tiến trình `windagent-guest-runtime serve`.
pub struct GuestConnection {
    pub exec_id: String,
    /// `true` khi vừa gắn lại một tiến trình đang chạy từ trước.
    pub existing: bool,
    pub writer: Arc<dyn GuestStreamWriter>,
    pub events: mpsc::Receiver<TransportEvent>,
    /// Kết thúc sau khi `events` bị bỏ và tiến trình được nhả ra cho lần gắn sau.
    pub released: Option<JoinHandle<()>>,
}

/// Giao diện vận chuyển cho [`VmSessionProxy`]: sản phẩm dùng [`AgentVmTransport`]
/// qua `AgentVmService`/`guestd`; test trên Windows thay bằng tiến trình cục bộ.
pub trait GuestRuntimeTransport: Send + Sync {
    fn try_reattach<'a>(
        &'a self,
        session_id: &'a str,
        saved_exec_id: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Option<GuestConnection>, String>>;

    fn spawn_serve<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, Result<GuestConnection, String>>;

    fn detach_session<'a>(
        &'a self,
        session_id: &'a str,
        remove_data: bool,
    ) -> BoxFuture<'a, Result<(), String>>;
}

pub(super) struct AgentVmStdinWriter {
    pub(super) agent_vm: Arc<AgentVmService>,
    pub(super) vm_name: String,
    pub(super) exec_id: String,
}

impl GuestStreamWriter for AgentVmStdinWriter {
    fn write<'a>(&'a self, data: &'a [u8], close: bool) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            if data.is_empty() {
                return self
                    .agent_vm
                    .write_stdin(&self.vm_name, &self.exec_id, &[], close)
                    .await;
            }
            let mut offset = 0usize;
            while offset < data.len() {
                let end = (offset + MAX_GUESTD_INPUT_BYTES).min(data.len());
                let is_last = end == data.len();
                self.agent_vm
                    .write_stdin(
                        &self.vm_name,
                        &self.exec_id,
                        &data[offset..end],
                        close && is_last,
                    )
                    .await?;
                offset = end;
            }
            Ok(())
        })
    }
}

/// Transport thật chạy `windagent-guest-runtime serve` bên trong `AgentVm` qua `guestd`.
pub struct AgentVmTransport {
    pub(super) agent_vm: Arc<AgentVmService>,
    pub(super) vm_name: String,
}

impl AgentVmTransport {
    #[must_use]
    pub fn new(agent_vm: Arc<AgentVmService>, vm_name: String) -> Self {
        Self { agent_vm, vm_name }
    }

    pub(super) fn runtime_tag(session_id: &str) -> String {
        format!("agent-vm-runtime:{session_id}")
    }

    pub(super) fn wrap_handle(
        agent_vm: Arc<AgentVmService>,
        vm_name: String,
        mut handle: windagent_vm_service::guestd::ExecHandle,
        existing: bool,
    ) -> GuestConnection {
        let exec_id = handle.exec_id.clone();
        let (tx, rx) = mpsc::channel(256);
        let released = tokio::spawn(async move {
            loop {
                let event = tokio::select! {
                    event = handle.next_event() => event,
                    () = tx.closed() => None,
                };
                let Some(event) = event else {
                    break;
                };
                let mapped = match event {
                    ExecEvent::Output {
                        stream: Stream::Stdout,
                        data,
                        ..
                    } => TransportEvent::Stdout(data),
                    ExecEvent::Output {
                        stream: Stream::Stderr,
                        data,
                        ..
                    } => TransportEvent::Stderr(data),
                    ExecEvent::Exit(info) => TransportEvent::Exit {
                        code: info.code,
                        signal: info.signal,
                    },
                    ExecEvent::Lost { reason } => TransportEvent::Lost(reason),
                };
                if tx.send(mapped).await.is_err() {
                    break;
                }
            }
        });
        let writer: Arc<dyn GuestStreamWriter> = Arc::new(AgentVmStdinWriter {
            agent_vm,
            vm_name,
            exec_id: exec_id.clone(),
        });
        GuestConnection {
            exec_id,
            existing,
            writer,
            events: rx,
            released: Some(released),
        }
    }
}

impl GuestRuntimeTransport for AgentVmTransport {
    fn try_reattach<'a>(
        &'a self,
        session_id: &'a str,
        saved_exec_id: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Option<GuestConnection>, String>> {
        Box::pin(async move {
            self.agent_vm.ensure_running(&self.vm_name).await?;
            let execs = self.agent_vm.list_execs(&self.vm_name).await?;
            let tag = Self::runtime_tag(session_id);
            let candidate = execs
                .iter()
                .find(|rec| {
                    matches!(rec.state, ExecState::Running)
                        && saved_exec_id.is_some_and(|saved| rec.exec_id == saved)
                })
                .or_else(|| {
                    execs.iter().find(|rec| {
                        matches!(rec.state, ExecState::Running)
                            && rec.tag.as_deref() == Some(tag.as_str())
                    })
                });
            let Some(rec) = candidate else {
                return Ok(None);
            };
            // Gắn từ cuối luồng hiện tại để tránh phát lại phần ring đã cắt
            // hoặc nằm giữa dòng; sự kiện thiếu sẽ được bù đầy đủ qua `events/since`.
            let handle = self
                .agent_vm
                .attach_exec_from(&self.vm_name, &rec.exec_id, rec.stdout_len, rec.stderr_len)
                .await?;
            Ok(Some(Self::wrap_handle(
                Arc::clone(&self.agent_vm),
                self.vm_name.clone(),
                handle,
                true,
            )))
        })
    }

    fn spawn_serve<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, Result<GuestConnection, String>> {
        Box::pin(async move {
            let argv = vec![
                GUEST_RUNTIME_BIN_GUEST_PATH.to_string(),
                "serve".to_string(),
                "--session".to_string(),
                session_id.to_string(),
                "--root".to_string(),
                format!("/agents/{session_id}"),
            ];
            let handle = self
                .agent_vm
                .spawn_in_session_with_stdin(
                    &self.vm_name,
                    session_id,
                    &argv,
                    &[],
                    true,
                    Some(Self::runtime_tag(session_id)),
                )
                .await?;
            Ok(Self::wrap_handle(
                Arc::clone(&self.agent_vm),
                self.vm_name.clone(),
                handle,
                false,
            ))
        })
    }

    fn detach_session<'a>(
        &'a self,
        session_id: &'a str,
        remove_data: bool,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            self.agent_vm
                .detach_session(&self.vm_name, session_id, remove_data)
                .await
        })
    }
}
