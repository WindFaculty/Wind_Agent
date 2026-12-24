use super::*;

#[derive(Debug, Clone)]
pub(super) struct RpcCallError {
    pub(super) code: i64,
    pub(super) message: String,
}

impl std::fmt::Display for RpcCallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "RPC lỗi ({}): {}", self.code, self.message)
    }
}

pub(super) type PendingRpcMap =
    StdMutex<HashMap<u64, oneshot::Sender<Result<Value, RpcCallError>>>>;

/// Nhả một tiến trình chỉ là việc trong host, không chờ guest.
const RELEASE_TIMEOUT: Duration = Duration::from_secs(2);

pub(super) struct ActiveRpcClient {
    pub(super) exec_id: String,
    pub(super) writer: Arc<dyn GuestStreamWriter>,
    pub(super) write_lock: Mutex<()>,
    pub(super) next_id: AtomicU64,
    pub(super) pending: Arc<PendingRpcMap>,
    pub(super) reader_task: StdMutex<Option<JoinHandle<()>>>,
    released: StdMutex<Option<JoinHandle<()>>>,
}

impl ActiveRpcClient {
    pub(super) fn start(
        conn: GuestConnection,
        on_notify: Arc<dyn Fn(String, Value) -> BoxFuture<'static, ()> + Send + Sync>,
        on_lost: BoxFuture<'static, ()>,
    ) -> Arc<Self> {
        let pending: Arc<PendingRpcMap> = Arc::new(StdMutex::new(HashMap::new()));
        let pending_bg = Arc::clone(&pending);
        let skip_partial_first = conn.existing;
        let mut events = conn.events;
        let reader_task = tokio::spawn(async move {
            let mut buf = Vec::<u8>::new();
            let mut first_line = skip_partial_first;
            while let Some(event) = events.recv().await {
                match event {
                    TransportEvent::Stdout(chunk) => {
                        buf.extend_from_slice(&chunk);
                        if buf.len() > MAX_RPC_LINE_BYTES {
                            fail_all_pending(
                                &pending_bg,
                                "Dòng JSON-RPC từ guest vượt giới hạn 32 MiB",
                            );
                            break;
                        }
                        while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                            let line_bytes: Vec<u8> = buf.drain(..=pos).collect();
                            let line = String::from_utf8_lossy(&line_bytes);
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            let parsed: Value = match serde_json::from_str(trimmed) {
                                Ok(v) => {
                                    first_line = false;
                                    v
                                }
                                Err(error) => {
                                    if first_line {
                                        // Khi vừa gắn lại giữa chừng một dòng cũ của stdout,
                                        // bỏ phần mảnh đầu tiên; `events/since` sẽ bù đủ sự kiện.
                                        first_line = false;
                                        continue;
                                    }
                                    eprintln!(
                                        "windagent-runtime-host: bỏ dòng không phải JSON từ guest-runtime ({error})"
                                    );
                                    continue;
                                }
                            };
                            if let Some(id) = parsed.get("id").and_then(Value::as_u64) {
                                let waiter = pending_bg
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                                    .remove(&id);
                                if let Some(tx) = waiter {
                                    if let Some(err) = parsed.get("error") {
                                        let code = err
                                            .get("code")
                                            .and_then(Value::as_i64)
                                            .unwrap_or(-32603);
                                        let message = err
                                            .get("message")
                                            .and_then(Value::as_str)
                                            .unwrap_or("lỗi không xác định từ guest-runtime")
                                            .to_string();
                                        let _ = tx.send(Err(RpcCallError { code, message }));
                                    } else {
                                        let result =
                                            parsed.get("result").cloned().unwrap_or(Value::Null);
                                        let _ = tx.send(Ok(result));
                                    }
                                }
                            } else if let Some(method) =
                                parsed.get("method").and_then(Value::as_str)
                            {
                                let params = parsed.get("params").cloned().unwrap_or(Value::Null);
                                on_notify(method.to_string(), params).await;
                            }
                        }
                    }
                    TransportEvent::Stderr(data) => {
                        let text = String::from_utf8_lossy(&data);
                        let trimmed = text.trim();
                        if !trimmed.is_empty() {
                            eprintln!("windagent-guest-runtime[stderr]: {trimmed}");
                        }
                    }
                    TransportEvent::Exit { code, signal } => {
                        fail_all_pending(
                            &pending_bg,
                            &format!(
                                "Tiến trình guest-runtime đã thoát (code={code:?}, signal={signal:?})"
                            ),
                        );
                        break;
                    }
                    TransportEvent::Lost(reason) => {
                        fail_all_pending(
                            &pending_bg,
                            &format!("Mất kết nối tới guest-runtime: {reason}"),
                        );
                        break;
                    }
                }
            }
            fail_all_pending(&pending_bg, "Kênh đọc guest-runtime đã đóng");
            on_lost.await;
        });

        Arc::new(Self {
            exec_id: conn.exec_id,
            writer: conn.writer,
            write_lock: Mutex::new(()),
            next_id: AtomicU64::new(1),
            pending,
            reader_task: StdMutex::new(Some(reader_task)),
            released: StdMutex::new(conn.released),
        })
    }

    pub(super) async fn call<P: Serialize, R: for<'de> Deserialize<'de>>(
        &self,
        method: &str,
        params: &P,
        timeout: Duration,
    ) -> Result<R, String> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let params_val = serde_json::to_value(params)
            .map_err(|error| format!("Lỗi tuần tự hóa tham số RPC {method}: {error}"))?;
        let mut line = serde_json::to_string(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params_val,
        }))
        .map_err(|error| format!("Lỗi mã hóa khung RPC {method}: {error}"))?;
        line.push('\n');

        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id, tx);

        let write_result = {
            let _guard = self.write_lock.lock().await;
            self.writer.write(line.as_bytes(), false).await
        };
        if let Err(error) = write_result {
            self.pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&id);
            return Err(format!("Gửi lệnh RPC {method} tới guest thất bại: {error}"));
        }

        let response = match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => res.map_err(|err| format!("Lệnh RPC {method} thất bại: {err}"))?,
            Ok(Err(_)) => {
                return Err(format!(
                    "Kênh RPC {method} đóng trước khi nhận phản hồi từ guest-runtime"
                ));
            }
            Err(_) => {
                self.pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&id);
                return Err(format!(
                    "Quá hạn {} giây chờ phản hồi RPC {method} từ guest-runtime",
                    timeout.as_secs()
                ));
            }
        };

        serde_json::from_value(response)
            .map_err(|error| format!("Phản hồi RPC {method} sai định dạng: {error}"))
    }

    /// Tiến trình ở đầu kia không còn (máy ảo đã tắt, tiến trình đã thoát) và
    /// phía host đã dọn xong phần của nó.
    pub(super) fn is_gone(&self) -> bool {
        self.reader_task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_none_or(JoinHandle::is_finished)
    }

    /// Ngắt kết nối và chờ tới khi tiến trình được nhả ra, để có thể gắn lại ngay.
    pub(super) async fn disconnect(&self) {
        self.abort_reader();
        let released = self
            .released
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(released) = released {
            let _ = tokio::time::timeout(RELEASE_TIMEOUT, released).await;
        }
    }

    pub(super) fn abort_reader(&self) {
        if let Some(task) = self
            .reader_task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            task.abort();
        }
        fail_all_pending(&self.pending, "Proxy đã ngắt kết nối phía host");
    }
}

impl Drop for ActiveRpcClient {
    fn drop(&mut self) {
        self.abort_reader();
    }
}

pub(super) fn fail_all_pending(
    pending: &StdMutex<HashMap<u64, oneshot::Sender<Result<Value, RpcCallError>>>>,
    reason: &str,
) {
    let waiters: Vec<_> = pending
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .drain()
        .map(|(_, tx)| tx)
        .collect();
    for tx in waiters {
        let _ = tx.send(Err(RpcCallError {
            code: -32000,
            message: reason.to_string(),
        }));
    }
}

pub(super) struct IngestGate {
    pub(super) buffering: bool,
    pub(super) buffered: Vec<GuestJournalEvent>,
}

impl IngestGate {
    pub(super) fn live() -> Self {
        Self {
            buffering: false,
            buffered: Vec::new(),
        }
    }

    pub(super) fn buffering() -> Self {
        Self {
            buffering: true,
            buffered: Vec::new(),
        }
    }
}
