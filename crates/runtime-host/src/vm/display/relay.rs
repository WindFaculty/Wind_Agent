use super::*;

#[derive(Deserialize)]
pub(super) struct WsQuery {
    pub(super) token: Option<String>,
}

pub(super) async fn ws_route(
    ws: WebSocketUpgrade,
    State(session): State<Arc<DisplaySession>>,
    Query(query): Query<WsQuery>,
) -> Response {
    let Some(provided) = query.token.as_deref() else {
        return StatusCode::FORBIDDEN.into_response();
    };
    if !session.consume_ticket(provided) {
        return StatusCode::FORBIDDEN.into_response();
    }
    ws.on_upgrade(move |socket| run_viewer(socket, session))
}

pub(super) async fn run_viewer(mut socket: WebSocket, session: Arc<DisplaySession>) {
    let viewer_id = session.next_viewer_id.fetch_add(1, Ordering::Relaxed) + 1;
    session.viewer_id.store(viewer_id, Ordering::Release);
    let _guard = ConnGuard {
        session: Arc::clone(&session),
        kind: ConnKind::Viewer,
        id: viewer_id,
    };
    let cancel = CancellationToken::new();
    let mut wait_rx: Option<oneshot::Receiver<GuestConn>> = None;
    let (old_viewer, direct_guest) = {
        let mut inner = session.lock();
        let old = inner.viewer.replace(ViewerSlot {
            id: viewer_id,
            cancel: cancel.clone(),
            guest_tx: None,
        });
        let guest = inner.pending_guest.take();
        if guest.is_none() {
            let (tx, rx) = oneshot::channel();
            if let Some(slot) = inner.viewer.as_mut()
                && slot.id == viewer_id
            {
                slot.guest_tx = Some(tx);
            }
            wait_rx = Some(rx);
        }
        (old, guest)
    };
    if let Some(old) = old_viewer {
        old.cancel.cancel();
    }
    let guest = match direct_guest {
        Some(guest) => guest,
        None => {
            let rx = wait_rx.expect("viewer chờ guest phải có kênh oneshot");
            let received = tokio::select! {
                () = cancel.cancelled() => None,
                result = tokio::time::timeout(session.wait_guest_timeout, rx) => match result {
                    Ok(Ok(guest)) => Some(guest),
                    _ => None,
                },
            };
            let Some(guest) = received else {
                let reason = if cancel.is_cancelled() {
                    REASON_REPLACED
                } else {
                    REASON_TIMEOUT
                };
                close_with_reason(&mut socket, close_code::AGAIN, reason).await;
                session.clear_viewer_slot(viewer_id);
                return;
            };
            guest
        }
    };
    let end = bridge(&mut socket, guest, &cancel, &session).await;
    match end {
        BridgeEnd::ViewerClosed => {}
        BridgeEnd::Replaced => {
            close_with_reason(&mut socket, close_code::AWAY, REASON_REPLACED).await;
        }
        BridgeEnd::GuestGone => {
            close_with_reason(&mut socket, close_code::AWAY, REASON_GUEST_GONE).await;
        }
    }
    session.clear_viewer_slot(viewer_id);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BridgeEnd {
    ViewerClosed,
    Replaced,
    GuestGone,
}

pub(super) async fn bridge(
    socket: &mut WebSocket,
    guest: GuestConn,
    cancel: &CancellationToken,
    session: &DisplaySession,
) -> BridgeEnd {
    let GuestConn { stream, _guard } = guest;
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (mut tcp_read, mut tcp_write) = stream.into_split();
    let mut buffer = vec![0u8; IO_BUFFER_BYTES];
    let mut filter = RfbClientFilter::default();
    let end = tokio::select! {
        () = cancel.cancelled() => BridgeEnd::Replaced,
        result = async {
            loop {
                match tcp_read.read(&mut buffer).await {
                    Ok(0) | Err(_) => return BridgeEnd::GuestGone,
                    Ok(n) => {
                        let frame = Message::Binary(buffer[..n].to_vec().into());
                        if ws_tx.send(frame).await.is_err() {
                            return BridgeEnd::ViewerClosed;
                        }
                    }
                }
            }
        } => result,
        result = async {
            loop {
                match ws_rx.next().await {
                    Some(Ok(Message::Binary(bytes))) => {
                        let allow_input = session.lease() == DisplayLeaseHolder::Human;
                        match filter.push(&bytes, allow_input) {
                            Ok(filtered) => {
                                if !filtered.is_empty()
                                    && tcp_write.write_all(&filtered).await.is_err()
                                {
                                    return BridgeEnd::GuestGone;
                                }
                            }
                            // Dòng RFB hỏng/không nhận dạng được: đóng cả hai phía
                            // thay vì chuyển tiếp byte không kiểm soát.
                            Err(()) => return BridgeEnd::ViewerClosed,
                        }
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => {
                        return BridgeEnd::ViewerClosed;
                    }
                    Some(Ok(Message::Text(_) | Message::Ping(_) | Message::Pong(_))) => {}
                }
            }
        } => result,
    };
    end
}

/// Bộ lọc luồng RFB client→server: kiểm nội dung 14 byte bắt tay
/// (12 byte ProtocolVersion phải là `RFB 003.008\n` hoặc `RFB 003.007\n`,
/// byte 13 phải chọn security None (`1`), byte 14 là ClientInit shared flag),
/// sai bất kỳ byte nào thì đóng kết nối bất kể lease; sau đó phân tích thông
/// điệp theo loại (0, 2, 3, 4, 5, 6) kể cả khi bị cắt giữa các frame
/// WebSocket. Khi agent giữ quyền điều khiển, bỏ KeyEvent (4), PointerEvent
/// (5), ClientCutText (6); vẫn chuyển SetPixelFormat (0), SetEncodings (2),
/// FramebufferUpdateRequest (3). Khi người dùng giữ quyền, mọi thông điệp
/// được chuyển nguyên vẹn (trừ bắt tay hỏng vẫn bị từ chối).
#[derive(Debug, Clone)]
pub(super) struct RfbClientFilter {
    pub(super) handshake: Vec<u8>,
    pub(super) header: Vec<u8>,
    pub(super) body_left: usize,
    pub(super) forward_body: bool,
    pub(super) desynced: bool,
}

impl Default for RfbClientFilter {
    fn default() -> Self {
        Self {
            handshake: Vec::new(),
            header: Vec::new(),
            body_left: 0,
            forward_body: true,
            desynced: false,
        }
    }
}

impl RfbClientFilter {
    pub(super) fn push(&mut self, bytes: &[u8], allow_input: bool) -> Result<Vec<u8>, ()> {
        let mut out = Vec::with_capacity(bytes.len());
        let mut index = 0;
        while index < bytes.len() {
            if self.handshake.len() < RFB_HANDSHAKE_BYTES {
                let position = self.handshake.len();
                let byte = bytes[index];
                let valid = match position {
                    0..12 => RFB_PROTOCOL_VERSIONS
                        .iter()
                        .any(|version| version[position] == byte),
                    12 => byte == RFB_SECURITY_NONE,
                    // Byte 14 là ClientInit (shared flag): chuyển tiếp nguyên vẹn.
                    _ => true,
                };
                if !valid {
                    return Err(());
                }
                // Bắt tay RFB là tương tác (client gửi version rồi chờ server
                // trả danh sách security): chuyển tiếp ngay từng byte đã kiểm,
                // không gom đủ 14 byte. Byte sai bị từ chối trước khi đi tiếp.
                self.handshake.push(byte);
                out.push(byte);
                index += 1;
                continue;
            }
            if self.desynced {
                if allow_input {
                    out.extend_from_slice(&bytes[index..]);
                    return Ok(out);
                }
                // Ở chế độ chỉ xem không thể biết ranh giới thông điệp lạ:
                // đóng kết nối (fail closed) thay vì để lọt input.
                return Err(());
            }
            if self.body_left > 0 {
                let take = self.body_left.min(bytes.len() - index);
                if self.forward_body {
                    out.extend_from_slice(&bytes[index..index + take]);
                }
                index += take;
                self.body_left -= take;
                continue;
            }
            if self.header.is_empty() {
                let msg_type = bytes[index];
                if !matches!(msg_type, 0 | 2 | 3 | 4 | 5 | 6) {
                    if allow_input {
                        out.extend_from_slice(&bytes[index..]);
                        self.desynced = true;
                        return Ok(out);
                    }
                    return Err(());
                }
            }
            let expected_header = match self.header.first() {
                None => match bytes[index] {
                    0 => 20,
                    2 => 4,
                    3 => 10,
                    4 => 8,
                    5 => 6,
                    6 => 8,
                    _ => return Err(()),
                },
                Some(0) => 20,
                Some(2) => 4,
                Some(3) => 10,
                Some(4) => 8,
                Some(5) => 6,
                Some(6) => 8,
                Some(_) => return Err(()),
            };
            let take = (expected_header - self.header.len()).min(bytes.len() - index);
            self.header.extend_from_slice(&bytes[index..index + take]);
            index += take;
            if self.header.len() < expected_header {
                continue;
            }
            let msg_type = self.header[0];
            self.forward_body = match msg_type {
                0 | 2 | 3 => true,
                4..=6 => allow_input,
                _ => return Err(()),
            };
            let body_len = match msg_type {
                2 => {
                    let count = u16::from_be_bytes([
                        *self.header.get(2).ok_or(())?,
                        *self.header.get(3).ok_or(())?,
                    ]);
                    usize::from(count) * 4
                }
                6 => {
                    let bytes = [
                        *self.header.get(4).ok_or(())?,
                        *self.header.get(5).ok_or(())?,
                        *self.header.get(6).ok_or(())?,
                        *self.header.get(7).ok_or(())?,
                    ];
                    usize::try_from(u32::from_be_bytes(bytes)).map_err(|_| ())?
                }
                _ => 0,
            };
            if self.forward_body {
                out.extend_from_slice(&self.header);
            }
            self.header.clear();
            self.body_left = body_len;
        }
        Ok(out)
    }
}

pub(super) async fn close_with_reason(socket: &mut WebSocket, code: u16, reason: &str) {
    let frame = CloseFrame {
        code,
        reason: reason.to_string().into(),
    };
    let _ = socket.send(Message::Close(Some(frame))).await;
    let _ = socket.flush().await;
}

/// Token 32 byte ngẫu nhiên dạng hex thường (64 ký tự).
pub(crate) fn random_token() -> Result<String, getrandom::Error> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)?;
    let mut token = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        token.push(HEX[usize::from(byte >> 4)] as char);
        token.push(HEX[usize::from(byte & 0x0f)] as char);
    }
    Ok(token)
}

/// So sánh hằng thời gian cho token độ dài cố định (64 hex).
pub(crate) fn token_matches(expected: &str, provided: &str) -> bool {
    let expected = expected.as_bytes();
    let provided = provided.as_bytes();
    if expected.len() != provided.len() {
        return false;
    }
    let mut diff = 0u8;
    for (left, right) in expected.iter().zip(provided) {
        diff |= left ^ right;
    }
    diff == 0
}
