use super::*;

/// How much of the latest output a running command shows.
pub(super) const TAIL_BYTES: usize = 32 * 1024;
pub(super) const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);

/// Takes the readable text out of `pending` and keeps a character whose last
/// bytes have not arrived yet, so chunk borders never break one.
pub(super) fn take_text(pending: &mut Vec<u8>) -> String {
    let keep = match std::str::from_utf8(pending) {
        Err(error) if error.error_len().is_none() => pending.len() - error.valid_up_to(),
        Err(_) => (1..=3.min(pending.len()))
            .find(|len| {
                std::str::from_utf8(&pending[pending.len() - len..])
                    .is_err_and(|error| error.valid_up_to() == 0 && error.error_len().is_none())
            })
            .unwrap_or(0),
        Ok(_) => 0,
    };
    let rest = pending.split_off(pending.len() - keep);
    let text = String::from_utf8_lossy(pending).into_owned();
    *pending = rest;
    text
}

/// Đuôi output gần nhất cho preview trực tiếp.
pub(super) struct LiveTail {
    tail: VecDeque<u8>,
    total_bytes: u64,
    next_emit: Instant,
}

impl LiveTail {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            tail: VecDeque::with_capacity(TAIL_BYTES),
            total_bytes: 0,
            next_emit: now + PROGRESS_INTERVAL,
        }
    }

    pub(super) fn push(&mut self, bytes: &[u8]) {
        self.total_bytes = self.total_bytes.saturating_add(bytes.len() as u64);
        for byte in bytes {
            if self.tail.len() == TAIL_BYTES {
                self.tail.pop_front();
            }
            self.tail.push_back(*byte);
        }
    }

    pub(super) fn tick(&mut self, now: Instant) -> Option<OutputTail> {
        if now < self.next_emit {
            return None;
        }
        self.next_emit = now + PROGRESS_INTERVAL;
        let bytes: Vec<u8> = self.tail.iter().copied().collect();
        Some(OutputTail {
            tail: String::from_utf8_lossy(&bytes).into_owned(),
            total_bytes: self.total_bytes,
        })
    }
}

impl VmService {
    /// Đuôi output của một lệnh guestd (stdout + stderr theo thứ tự tới),
    /// tối đa `max_bytes` byte. Lệnh đang có người theo dõi thì đọc phần cuối
    /// host đã giữ; còn lại dùng `Attach` từ offset gần cuối của mỗi luồng để
    /// không phát lại cả ring.
    pub async fn exec_output(
        &self,
        owner_session_id: &str,
        exec_id: &str,
        max_bytes: usize,
    ) -> Result<VmExecOutputResult, VmOperationError> {
        if !self.guestd_connected(owner_session_id) {
            return Err(VmOperationError::new(
                ErrorCode::InvalidParams,
                "Daemon guest chưa kết nối.",
            ));
        }
        let records = self
            .guestd_list_execs(owner_session_id)
            .await
            .map_err(|error| {
                VmOperationError::new(
                    ErrorCode::Internal,
                    format!("Không lấy được danh sách lệnh trong máy ảo: {error}"),
                )
            })?;
        let Some(record) = records.into_iter().find(|record| record.exec_id == exec_id) else {
            return Err(VmOperationError::new(
                ErrorCode::NotFound,
                "Không tìm thấy lệnh trong máy ảo.",
            ));
        };
        let (state, exit_code) = match record.state {
            ExecState::Running => (VmExecState::Running, None),
            ExecState::Exited(exit) => (VmExecState::Exited, exit.code),
        };
        let max_bytes_u64 = u64::try_from(max_bytes).unwrap_or(u64::MAX);
        let stdout_start = record.stdout_len.saturating_sub(max_bytes_u64);
        let stderr_start = record.stderr_len.saturating_sub(max_bytes_u64);
        let whole = record.stdout_len.saturating_add(record.stderr_len);
        let from_tail = |bytes: Vec<u8>| VmExecOutputResult {
            truncated: whole > bytes.len() as u64,
            text: String::from_utf8_lossy(&bytes).into_owned(),
            state,
            exit_code,
        };
        let _turn = self.output_reads.lock().await;
        if let Some(bytes) = self.guestd.tail(owner_session_id, exec_id, max_bytes) {
            return Ok(from_tail(bytes));
        }
        let mut handle = self
            .guestd
            .attach_from(owner_session_id, exec_id, stdout_start, stderr_start)
            .await
            .map_err(|error| match error {
                GuestdError::Rejected(op) if op.code == GuestdErrorCode::NotFound => {
                    VmOperationError::new(ErrorCode::NotFound, "Không tìm thấy lệnh trong máy ảo.")
                }
                GuestdError::Rejected(op) => VmOperationError::new(
                    ErrorCode::InvalidParams,
                    format!("Không đọc được output lệnh: {}", op.message),
                ),
                other => VmOperationError::new(
                    ErrorCode::Internal,
                    format!("Không đọc được output lệnh trong máy ảo: {other}"),
                ),
            })?;
        let mut ring = TerminalBuffer::new(max_bytes);
        let deadline = Instant::now() + EXEC_OUTPUT_LIMIT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let wait = remaining.min(EXEC_OUTPUT_QUIET);
            match tokio::time::timeout(wait, handle.next_event()).await {
                Ok(Some(ExecEvent::Output { data, .. })) => ring.push(&data),
                Ok(Some(ExecEvent::Exit(_))) | Ok(Some(ExecEvent::Lost { .. })) | Ok(None) => {
                    break;
                }
                Err(_) => break,
            }
        }
        let (bytes, _) = ring.read(0, max_bytes);
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let truncated = whole > max_bytes_u64 || ring.start > 0;
        Ok(VmExecOutputResult {
            text,
            truncated,
            state,
            exit_code,
        })
    }
}
