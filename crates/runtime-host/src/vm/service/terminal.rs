use super::*;

/// Giới hạn terminal theo phiên và kích thước bộ đệm vòng mỗi terminal.
pub(super) const TERMINAL_MAX_PER_SESSION: usize = 4;

pub(super) const TERMINAL_BUFFER_BYTES: usize = 1024 * 1024;

pub(super) const TERMINAL_TAG: &str = "terminal";

/// Bộ đệm vòng byte theo offset tuyệt đối cho terminal PTY.
pub(super) struct TerminalBuffer {
    pub(super) data: VecDeque<u8>,
    pub(super) capacity: usize,
    /// Offset tuyệt đối của `data[0]` (số byte đã bị bỏ khỏi đầu).
    pub(super) start: u64,
    pub(super) exited: bool,
    pub(super) exit_code: Option<i32>,
}

impl TerminalBuffer {
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            data: VecDeque::new(),
            capacity,
            start: 0,
            exited: false,
            exit_code: None,
        }
    }

    pub(super) fn total(&self) -> u64 {
        self.start.saturating_add(self.data.len() as u64)
    }

    pub(super) fn push(&mut self, bytes: &[u8]) {
        if self.capacity == 0 || bytes.is_empty() {
            return;
        }
        if bytes.len() >= self.capacity {
            let keep = &bytes[bytes.len() - self.capacity..];
            let dropped = self.data.len() as u64 + (bytes.len() - self.capacity) as u64;
            self.start = self.start.saturating_add(dropped);
            self.data.clear();
            self.data.extend(keep.iter().copied());
            return;
        }
        self.data.extend(bytes.iter().copied());
        while self.data.len() > self.capacity {
            self.data.pop_front();
            self.start = self.start.saturating_add(1);
        }
    }

    /// Đọc tối đa `max_bytes` từ offset tuyệt đối `offset`; offset cũ hơn
    /// phần còn giữ được kẹp về đầu bộ đệm, offset vượt quá cuối trả rỗng ở
    /// `total()`.
    pub(super) fn read(&self, offset: u64, max_bytes: usize) -> (Vec<u8>, u64) {
        let total = self.total();
        if offset >= total {
            return (Vec::new(), total);
        }
        let start = offset.max(self.start);
        let index = (start - self.start) as usize;
        let take = max_bytes.min(self.data.len().saturating_sub(index));
        let bytes = self
            .data
            .iter()
            .skip(index)
            .take(take)
            .copied()
            .collect::<Vec<u8>>();
        let next = start.saturating_add(bytes.len() as u64);
        (bytes, next)
    }

    pub(super) fn mark_exited(&mut self, exit_code: Option<i32>) {
        self.exited = true;
        self.exit_code = exit_code;
    }
}

/// Kết quả đọc một khúc terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalReadChunk {
    pub data: Vec<u8>,
    pub next_offset: u64,
    pub exited: bool,
    pub exit_code: Option<i32>,
}

pub(super) struct TerminalSlot {
    pub(super) exec_id: Option<String>,
    pub(super) buffer: Arc<StdMutex<TerminalBuffer>>,
    pub(super) task: Option<tokio::task::JoinHandle<()>>,
    /// Tên AgentVm khi terminal thuộc phiên máy ảo dùng chung (G7 P9b).
    pub(super) shared_vm: Option<String>,
}

/// Chờ terminal hết hạn/đóng: đọc event của guestd vào bộ đệm vòng.
pub(super) async fn terminal_reader(
    mut handle: windagent_vm_service::guestd::ExecHandle,
    buffer: Arc<StdMutex<TerminalBuffer>>,
) {
    while let Some(event) = handle.next_event().await {
        match event {
            ExecEvent::Output { data, .. } => {
                buffer
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(&data);
            }
            ExecEvent::Exit(exit) => {
                buffer
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .mark_exited(exit.code);
                return;
            }
            ExecEvent::Lost { .. } => {
                buffer
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .mark_exited(None);
                return;
            }
        }
    }
    buffer
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .mark_exited(None);
}

impl VmService {
    pub(super) fn terminal_not_found() -> VmOperationError {
        VmOperationError::new(ErrorCode::NotFound, "Không tìm thấy terminal.")
    }

    pub(super) fn terminal_guestd_error(error: GuestdError) -> VmOperationError {
        match error {
            GuestdError::NotBound | GuestdError::NotConnected => VmOperationError::new(
                ErrorCode::InvalidParams,
                "Terminal cần daemon guest (phiên root, mạng Default)",
            ),
            GuestdError::Rejected(op) if op.code == GuestdErrorCode::NotFound => {
                VmOperationError::new(ErrorCode::NotFound, "Không tìm thấy terminal.")
            }
            GuestdError::Rejected(op) if op.code == GuestdErrorCode::InvalidArgument => {
                VmOperationError::new(ErrorCode::InvalidParams, "Terminal đã đóng.")
            }
            GuestdError::Rejected(op) if op.code == GuestdErrorCode::Busy => VmOperationError::new(
                ErrorCode::InvalidParams,
                guestd_spawn_error(GuestdError::Rejected(op)),
            ),
            other => VmOperationError::new(
                ErrorCode::Internal,
                format!("Lỗi terminal trong máy ảo: {other}"),
            ),
        }
    }

    pub(super) fn terminal_buffer(
        &self,
        session_id: &str,
        terminal_id: &str,
    ) -> Option<Arc<StdMutex<TerminalBuffer>>> {
        self.terminals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .and_then(|map| map.get(terminal_id))
            .map(|slot| Arc::clone(&slot.buffer))
    }

    pub(super) fn terminal_exec_and_vm(
        &self,
        session_id: &str,
        terminal_id: &str,
    ) -> Option<(String, Option<String>)> {
        self.terminals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .and_then(|map| map.get(terminal_id))
            .and_then(|slot| {
                slot.exec_id
                    .clone()
                    .map(|exec_id| (exec_id, slot.shared_vm.clone()))
            })
    }

    pub(super) fn shared_terminal_error(error: String) -> VmOperationError {
        eprintln!("windagent-runtime-host: terminal máy ảo dùng chung lỗi: {error}");
        let code = if error.contains("chưa kết nối") {
            ErrorCode::InvalidParams
        } else {
            ErrorCode::Internal
        };
        VmOperationError::new(code, error)
    }

    pub(super) fn take_terminal_slot(
        &self,
        session_id: &str,
        terminal_id: &str,
    ) -> Option<TerminalSlot> {
        let mut all = self
            .terminals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let removed = all
            .get_mut(session_id)
            .and_then(|map| map.remove(terminal_id));
        if all.get(session_id).is_some_and(HashMap::is_empty) {
            all.remove(session_id);
        }
        removed
    }

    pub(super) async fn close_terminal_slot(&self, session_id: &str, slot: TerminalSlot) {
        if let Some(task) = slot.task {
            task.abort();
        }
        let Some(exec_id) = slot.exec_id else {
            return;
        };
        if let Some(vm_name) = slot.shared_vm {
            if !self.agent_vm.guestd_connected(&vm_name) {
                return;
            }
            let _ = self
                .agent_vm
                .signal_exec(&vm_name, &exec_id, Signal::Term)
                .await;
            let agent_vm = Arc::clone(&self.agent_vm);
            tokio::spawn(async move {
                tokio::time::sleep(GUESTD_KILL_DELAY).await;
                let _ = agent_vm.signal_exec(&vm_name, &exec_id, Signal::Kill).await;
            });
            return;
        }
        if !self.guestd_connected(session_id) {
            return;
        }
        let _ = self.guestd.signal(session_id, &exec_id, Signal::Term).await;
        let guestd = self.guestd.clone();
        let sid = session_id.to_string();
        tokio::spawn(async move {
            tokio::time::sleep(GUESTD_KILL_DELAY).await;
            let _ = guestd.signal(&sid, &exec_id, Signal::Kill).await;
        });
    }

    /// Đóng mọi terminal của phiên (khi VM dừng/xóa phiên).
    pub async fn close_all_terminals(&self, session_id: &str) {
        let removed = self
            .terminals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session_id);
        if let Some(map) = removed {
            for (_, slot) in map {
                self.close_terminal_slot(session_id, slot).await;
            }
        }
    }

    /// Đóng mọi terminal của mọi phiên (khi ứng dụng tắt); caller bọc timeout
    /// ngắn. Gỡ và hủy task đọc của tất cả slot trước, rồi gửi SIGTERM song
    /// song cho phần còn kết nối — best-effort trong hạn tổng.
    pub async fn close_all_terminals_all_sessions(&self) {
        let removed: Vec<(String, HashMap<String, TerminalSlot>)> = self
            .terminals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain()
            .collect();
        let mut signals: Vec<BoxFuture<'static, ()>> = Vec::new();
        for (session_id, map) in removed {
            for (_, mut slot) in map {
                if let Some(task) = slot.task.take() {
                    task.abort();
                }
                let Some(exec_id) = slot.exec_id.take() else {
                    continue;
                };
                if let Some(vm_name) = slot.shared_vm {
                    if self.agent_vm.guestd_connected(&vm_name) {
                        let agent_vm = Arc::clone(&self.agent_vm);
                        signals.push(Box::pin(async move {
                            let _ = agent_vm.signal_exec(&vm_name, &exec_id, Signal::Term).await;
                        }));
                    }
                } else if self.guestd_connected(&session_id) {
                    let guestd = self.guestd.clone();
                    let sid = session_id.clone();
                    signals.push(Box::pin(async move {
                        let _ = guestd.signal(&sid, &exec_id, Signal::Term).await;
                    }));
                }
            }
        }
        let _ = futures_util::future::join_all(signals).await;
    }

    /// Mở terminal PTY cho một phiên trong AgentVm dùng chung (G7 P9b): chạy
    /// `bash -l` bằng root trong cgroup của phiên, cwd `/agents/<sid>/work`,
    /// HOME/TMP của phiên. Bộ đệm/slot dùng chung với đường cũ theo session id.
    pub async fn shared_terminal_open(
        &self,
        vm_name: &str,
        session_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<String, VmOperationError> {
        if cols == 0 || rows == 0 {
            return Err(VmOperationError::new(
                ErrorCode::InvalidParams,
                "Kích thước terminal không hợp lệ.",
            ));
        }
        if !self.agent_vm.guestd_connected(vm_name) {
            return Err(VmOperationError::new(
                ErrorCode::InvalidParams,
                "Terminal cần daemon guest của máy ảo dùng chung (phiên root, mạng Default)",
            ));
        }
        let terminal_id = format!("term-{}", uuid::Uuid::new_v4().simple());
        let buffer = Arc::new(StdMutex::new(TerminalBuffer::new(TERMINAL_BUFFER_BYTES)));
        {
            let mut all = self
                .terminals
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let map = all.entry(session_id.to_string()).or_default();
            if map.len() >= TERMINAL_MAX_PER_SESSION {
                return Err(VmOperationError::new(
                    ErrorCode::InvalidParams,
                    format!("Mỗi phiên chỉ mở được tối đa {TERMINAL_MAX_PER_SESSION} terminal."),
                ));
            }
            map.insert(
                terminal_id.clone(),
                TerminalSlot {
                    exec_id: None,
                    buffer: Arc::clone(&buffer),
                    task: None,
                    shared_vm: Some(vm_name.to_string()),
                },
            );
        }
        let argv = vec![
            "/bin/sh".to_string(),
            "-c".to_string(),
            "if [ -x /bin/bash ]; then exec /bin/bash -l; else exec /bin/sh -l; fi".to_string(),
        ];
        let env = vec![
            ("TERM".to_string(), "xterm-256color".to_string()),
            ("LANG".to_string(), "C.UTF-8".to_string()),
        ];
        let handle = match self
            .agent_vm
            .spawn_in_session_pty(
                vm_name,
                session_id,
                &argv,
                &env,
                rows,
                cols,
                Some(TERMINAL_TAG.to_string()),
            )
            .await
        {
            Ok(handle) => handle,
            Err(error) => {
                self.take_terminal_slot(session_id, &terminal_id);
                return Err(Self::shared_terminal_error(error));
            }
        };
        let exec_id = handle.exec_id.clone();
        let mut task = Some(tokio::spawn(terminal_reader(handle, Arc::clone(&buffer))));
        let attached = {
            let mut all = self
                .terminals
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(slot) = all
                .get_mut(session_id)
                .and_then(|map| map.get_mut(&terminal_id))
            {
                slot.exec_id = Some(exec_id.clone());
                slot.task = task.take();
                true
            } else {
                false
            }
        };
        if !attached {
            if let Some(task) = task {
                task.abort();
            }
            let _ = self
                .agent_vm
                .signal_exec(vm_name, &exec_id, Signal::Term)
                .await;
            return Err(VmOperationError::new(
                ErrorCode::InvalidParams,
                "Terminal đã đóng trong lúc mở.",
            ));
        }
        Ok(terminal_id)
    }

    /// Mở terminal PTY trong guest (`/bin/bash -l`, thiếu bash thì
    /// `/bin/sh -l`, cwd `/tmp/work`, env như lệnh agent). Tối đa 4
    /// terminal/phiên; không đi qua đồng bộ work hay `exec_list` của agent.
    pub async fn terminal_open(
        &self,
        session_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<String, VmOperationError> {
        if cols == 0 || rows == 0 {
            return Err(VmOperationError::new(
                ErrorCode::InvalidParams,
                "Kích thước terminal không hợp lệ.",
            ));
        }
        if !self.guestd_connected(session_id) {
            return Err(VmOperationError::new(
                ErrorCode::InvalidParams,
                "Terminal cần daemon guest (phiên root, mạng Default)",
            ));
        }
        let gui = self
            .manager
            .record(session_id)
            .ok()
            .flatten()
            .is_some_and(|record| record.spec.gui);
        let terminal_id = format!("term-{}", uuid::Uuid::new_v4().simple());
        let request_id = format!("terminal-{}", uuid::Uuid::new_v4());
        let buffer = Arc::new(StdMutex::new(TerminalBuffer::new(TERMINAL_BUFFER_BYTES)));
        {
            let mut all = self
                .terminals
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let map = all.entry(session_id.to_string()).or_default();
            if map.len() >= TERMINAL_MAX_PER_SESSION {
                return Err(VmOperationError::new(
                    ErrorCode::InvalidParams,
                    format!("Mỗi phiên chỉ mở được tối đa {TERMINAL_MAX_PER_SESSION} terminal."),
                ));
            }
            map.insert(
                terminal_id.clone(),
                TerminalSlot {
                    exec_id: None,
                    buffer: Arc::clone(&buffer),
                    task: None,
                    shared_vm: None,
                },
            );
        }
        let request = SpawnRequest {
            request_id,
            command: "if [ -x /bin/bash ]; then exec /bin/bash -l; else exec /bin/sh -l; fi"
                .to_string(),
            cwd: "/tmp/work".to_string(),
            env: guestd_spawn_env(gui),
            stdin: true,
            pty: Some(PtySize { rows, cols }),
            timeout_ms: None,
            tag: Some(TERMINAL_TAG.to_string()),
        };
        let handle = match self.guestd.spawn(session_id, request).await {
            Ok(handle) => handle,
            Err(error) => {
                self.take_terminal_slot(session_id, &terminal_id);
                return Err(Self::terminal_guestd_error(error));
            }
        };
        let exec_id = handle.exec_id.clone();
        let mut task = Some(tokio::spawn(terminal_reader(handle, Arc::clone(&buffer))));
        let attached = {
            let mut all = self
                .terminals
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(slot) = all
                .get_mut(session_id)
                .and_then(|map| map.get_mut(&terminal_id))
            {
                slot.exec_id = Some(exec_id.clone());
                slot.task = task.take();
                true
            } else {
                false
            }
        };
        if !attached {
            if let Some(task) = task {
                task.abort();
            }
            let _ = self.guestd.signal(session_id, &exec_id, Signal::Term).await;
            return Err(VmOperationError::new(
                ErrorCode::InvalidParams,
                "Terminal đã đóng trong lúc mở.",
            ));
        }
        Ok(terminal_id)
    }

    /// Đọc tối đa 64 KiB từ bộ đệm vòng 1 MiB của terminal từ offset tuyệt đối.
    pub async fn terminal_read(
        &self,
        session_id: &str,
        terminal_id: &str,
        offset: u64,
    ) -> Result<TerminalReadChunk, VmOperationError> {
        let Some(buffer) = self.terminal_buffer(session_id, terminal_id) else {
            return Err(Self::terminal_not_found());
        };
        let guard = buffer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (data, next_offset) = guard.read(offset, 64 * 1024);
        Ok(TerminalReadChunk {
            data,
            next_offset,
            exited: guard.exited,
            exit_code: guard.exit_code,
        })
    }

    /// Gửi phím/dữ liệu vào PTY của terminal.
    pub async fn terminal_write(
        &self,
        session_id: &str,
        terminal_id: &str,
        data: &[u8],
    ) -> Result<(), VmOperationError> {
        if data.len() > MAX_GUESTD_INPUT_BYTES {
            return Err(VmOperationError::new(
                ErrorCode::InvalidParams,
                format!(
                    "Dữ liệu terminal vượt quá giới hạn {MAX_GUESTD_INPUT_BYTES} byte mỗi lần ghi."
                ),
            ));
        }
        let Some((exec_id, shared_vm)) = self.terminal_exec_and_vm(session_id, terminal_id) else {
            return Err(Self::terminal_not_found());
        };
        if let Some(vm_name) = shared_vm {
            return self
                .agent_vm
                .write_stdin(&vm_name, &exec_id, data, false)
                .await
                .map_err(Self::shared_terminal_error);
        }
        self.guestd
            .write_stdin(session_id, &exec_id, data, false)
            .await
            .map_err(Self::terminal_guestd_error)
    }

    /// Đổi kích thước PTY của terminal.
    pub async fn terminal_resize(
        &self,
        session_id: &str,
        terminal_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<(), VmOperationError> {
        if cols == 0 || rows == 0 {
            return Err(VmOperationError::new(
                ErrorCode::InvalidParams,
                "Kích thước terminal không hợp lệ.",
            ));
        }
        let Some((exec_id, shared_vm)) = self.terminal_exec_and_vm(session_id, terminal_id) else {
            return Err(Self::terminal_not_found());
        };
        if let Some(vm_name) = shared_vm {
            return self
                .agent_vm
                .resize_pty(&vm_name, &exec_id, rows, cols)
                .await
                .map_err(Self::shared_terminal_error);
        }
        self.guestd
            .resize(session_id, &exec_id, rows, cols)
            .await
            .map_err(Self::terminal_guestd_error)
    }

    /// Đóng terminal: gửi SIGTERM cho shell (sau 2 s SIGKILL), bỏ bộ đệm.
    pub async fn terminal_close(
        &self,
        session_id: &str,
        terminal_id: &str,
    ) -> Result<(), VmOperationError> {
        let Some(slot) = self.take_terminal_slot(session_id, terminal_id) else {
            return Err(Self::terminal_not_found());
        };
        self.close_terminal_slot(session_id, slot).await;
        Ok(())
    }
}
