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
    pub(super) shared: Arc<dyn SharedMachines>,
    pub(super) vm_name: String,
    pub(super) exec_id: String,
}

impl GuestStreamWriter for AgentVmStdinWriter {
    fn write<'a>(&'a self, data: &'a [u8], close: bool) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            write_stdin(&*self.shared, &self.vm_name, &self.exec_id, data, close).await
        })
    }
}

/// Ghi từng phần vừa một thông điệp; phần cuối đóng stdin nếu `close`.
pub(super) async fn write_stdin(
    shared: &dyn SharedMachines,
    vm_name: &str,
    exec_id: &str,
    data: &[u8],
    close: bool,
) -> Result<(), String> {
    let mut rest = data;
    loop {
        let (part, after) = rest.split_at(rest.len().min(STDIN_PART_BYTES));
        rest = after;
        let last = rest.is_empty();
        let (vm, exec) = (vm_name.to_string(), exec_id.to_string());
        shared
            .write_stdin(vm, exec, part.to_vec().into(), close && last)
            .await?;
        if last {
            return Ok(());
        }
    }
}

/// Transport thật chạy `windagent-guest-runtime serve` bên trong `AgentVm` qua `guestd`.
pub struct AgentVmTransport {
    pub(super) shared: Arc<dyn SharedMachines>,
    pub(super) vm_name: String,
}

impl AgentVmTransport {
    #[must_use]
    pub fn new(shared: Arc<dyn SharedMachines>, vm_name: String) -> Self {
        Self { shared, vm_name }
    }

    pub(super) fn runtime_tag(session_id: &str) -> String {
        format!("agent-vm-runtime:{session_id}")
    }

    async fn connect(
        &self,
        mut stream: BoxStream<'static, Result<GuestEvent, String>>,
        existing: bool,
    ) -> Result<GuestConnection, String> {
        let exec_id = match stream.next().await {
            Some(Ok(GuestEvent::Started { exec_id })) => exec_id,
            Some(Err(error)) => return Err(error),
            _ => return Err("tiến trình guest kết thúc trước khi chạy".to_string()),
        };
        let (tx, rx) = mpsc::channel(256);
        let released = tokio::spawn(async move {
            loop {
                let event = tokio::select! {
                    event = stream.next() => event,
                    () = tx.closed() => None,
                };
                let mapped = match event {
                    Some(Ok(GuestEvent::Stdout(data))) => TransportEvent::Stdout(data.0),
                    Some(Ok(GuestEvent::Stderr(data))) => TransportEvent::Stderr(data.0),
                    Some(Ok(GuestEvent::Exit { code, signal })) => {
                        TransportEvent::Exit { code, signal }
                    }
                    Some(Ok(GuestEvent::Lost(reason)) | Err(reason)) => {
                        TransportEvent::Lost(reason)
                    }
                    Some(Ok(GuestEvent::Started { .. })) => continue,
                    None => break,
                };
                if tx.send(mapped).await.is_err() {
                    break;
                }
            }
        });
        let writer: Arc<dyn GuestStreamWriter> = Arc::new(AgentVmStdinWriter {
            shared: Arc::clone(&self.shared),
            vm_name: self.vm_name.clone(),
            exec_id: exec_id.clone(),
        });
        Ok(GuestConnection {
            exec_id,
            existing,
            writer,
            events: rx,
            released: Some(released),
        })
    }
}

impl GuestRuntimeTransport for AgentVmTransport {
    fn try_reattach<'a>(
        &'a self,
        session_id: &'a str,
        saved_exec_id: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Option<GuestConnection>, String>> {
        Box::pin(async move {
            self.shared.ensure_running(self.vm_name.clone()).await?;
            let execs = self.shared.execs(self.vm_name.clone()).await?;
            let tag = Self::runtime_tag(session_id);
            let mut running = execs.iter().filter(|exec| exec.running);
            let candidate = running
                .clone()
                .find(|exec| saved_exec_id == Some(exec.exec_id.as_str()))
                .or_else(|| running.find(|exec| exec.tag.as_deref() == Some(tag.as_str())));
            let Some(exec) = candidate else {
                return Ok(None);
            };
            // Gắn từ cuối luồng hiện tại để tránh phát lại phần ring đã cắt
            // hoặc nằm giữa dòng; sự kiện thiếu sẽ được bù đầy đủ qua `events/since`.
            let stream = self.shared.follow(self.vm_name.clone(), exec.clone());
            Ok(Some(self.connect(stream, true).await?))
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
            let program = GuestProgram {
                argv,
                stdin: true,
                tag: Self::runtime_tag(session_id),
            };
            let vm = self.vm_name.clone();
            let stream = self.shared.spawn(vm, session_id.into(), program);
            self.connect(stream, false).await
        })
    }

    fn detach_session<'a>(
        &'a self,
        session_id: &'a str,
        remove_data: bool,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let vm = self.vm_name.clone();
            self.shared
                .detach_session(vm, session_id.into(), remove_data)
                .await
        })
    }
}
