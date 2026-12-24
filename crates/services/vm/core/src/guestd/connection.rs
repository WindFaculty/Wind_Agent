use super::*;

pub(super) async fn accept_loop(
    session: Arc<Session>,
    listener: TcpListener,
    cancel: CancellationToken,
) {
    loop {
        let accepted = tokio::select! {
            () = cancel.cancelled() => break,
            result = listener.accept() => result,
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
        let task_session = Arc::clone(&session);
        tokio::spawn(async move {
            run_guest_connection(task_session, stream).await;
        });
    }
}

pub(super) async fn run_guest_connection(session: Arc<Session>, stream: TcpStream) {
    let Some((stream, decoder, hello)) = handshake(&session, stream).await else {
        return;
    };
    let (read_half, write_half) = stream.into_split();
    let (write_tx, write_rx) = mpsc::channel::<Vec<u8>>(WRITE_QUEUE_FRAMES);
    let conn_id = {
        let mut state = session.lock_state();
        state.next_conn_id = state.next_conn_id.wrapping_add(1);
        state.next_conn_id
    };
    let conn = Arc::new(Conn {
        id: conn_id,
        write_tx,
        pending: StdMutex::new(HashMap::new()),
        cancel: session.cancel.child_token(),
    });
    tokio::spawn(run_writer(
        Arc::clone(&session),
        Arc::clone(&conn),
        write_half,
        write_rx,
    ));
    let outcome = install_connection(&session, &conn, &hello);
    if let Some(old) = outcome.old_conn {
        old.cancel.cancel();
        old.fail_pending(GuestdError::Disconnected);
    }
    for entry in outcome.lost_entries {
        if !entry.exited {
            let _ = entry.tx.send(ExecEvent::Lost {
                reason: REASON_GUEST_REBOOT.to_string(),
            });
        }
    }
    for item in outcome.reattach {
        spawn_reattach(&session, &conn, item);
    }
    if outcome.cleanup_orphan_terminals {
        spawn_orphan_terminal_cleanup(Arc::clone(&session), Arc::clone(&conn));
    }
    run_connection_reader(session, conn, read_half, decoder).await;
}

pub(super) async fn handshake(
    session: &Session,
    mut stream: TcpStream,
) -> Option<(TcpStream, FrameDecoder, Hello)> {
    let deadline = Instant::now() + session.hello_timeout;
    let mut decoder = FrameDecoder::new();
    let mut buf = vec![0u8; HANDSHAKE_READ_BUFFER];
    let first = loop {
        match decoder.next_frame() {
            Ok(Some((frame, _payload))) => break frame,
            Ok(None) => {}
            Err(_) => return None,
        }
        let remaining = match deadline.checked_duration_since(Instant::now()) {
            Some(remaining) if !remaining.is_zero() => remaining,
            _ => {
                if !session.cancel.is_cancelled() {
                    session.set_last_error(REASON_HELLO_TIMEOUT.to_string());
                    let _ = send_hello_ack(&mut stream, false, Some(REASON_HELLO_TIMEOUT)).await;
                }
                return None;
            }
        };
        let read = tokio::select! {
            () = session.cancel.cancelled() => return None,
            result = tokio::time::timeout(remaining, stream.read(&mut buf)) => result,
        };
        match read {
            Err(_) => {
                if !session.cancel.is_cancelled() {
                    session.set_last_error(REASON_HELLO_TIMEOUT.to_string());
                    let _ = send_hello_ack(&mut stream, false, Some(REASON_HELLO_TIMEOUT)).await;
                }
                return None;
            }
            Ok(Err(_)) => return None,
            Ok(Ok(0)) => return None,
            Ok(Ok(n)) => decoder.push(&buf[..n]),
        }
    };
    let Frame::Hello(hello) = first else {
        session.set_last_error(REASON_FIRST_NOT_HELLO.to_string());
        let _ = send_hello_ack(&mut stream, false, Some(REASON_FIRST_NOT_HELLO)).await;
        return None;
    };
    if hello.proto_version != PROTO_VERSION {
        session.set_last_error(REASON_BAD_VERSION.to_string());
        let _ = send_hello_ack(&mut stream, false, Some(REASON_BAD_VERSION)).await;
        return None;
    }
    if !token_matches(&session.token, &hello.token) {
        session.set_last_error(REASON_BAD_TOKEN.to_string());
        let _ = send_hello_ack(&mut stream, false, Some(REASON_BAD_TOKEN)).await;
        return None;
    }
    if hello.session_id != session.session_id {
        session.set_last_error(REASON_BAD_SESSION.to_string());
        let _ = send_hello_ack(&mut stream, false, Some(REASON_BAD_SESSION)).await;
        return None;
    }
    if send_hello_ack(&mut stream, true, None).await.is_err() {
        return None;
    }
    Some((stream, decoder, hello))
}

pub(super) async fn send_hello_ack(
    stream: &mut TcpStream,
    accepted: bool,
    reason: Option<&str>,
) -> std::io::Result<()> {
    let frame = Frame::HelloAck(HelloAck {
        accepted,
        reason: reason.map(str::to_string),
    });
    let bytes = encode_frame(&frame, &[])
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error.to_string()))?;
    stream.write_all(&bytes).await?;
    stream.flush().await
}

pub(super) async fn run_writer(
    session: Arc<Session>,
    conn: Arc<Conn>,
    mut write_half: OwnedWriteHalf,
    mut rx: mpsc::Receiver<Vec<u8>>,
) {
    loop {
        let message = tokio::select! {
            () = conn.cancel.cancelled() => break,
            message = rx.recv() => match message {
                Some(message) => message,
                None => break,
            },
        };
        if write_half.write_all(&message).await.is_err() {
            session.set_last_error("lỗi ghi kết nối guestd".to_string());
            conn.cancel.cancel();
            break;
        }
    }
    let _ = write_half.shutdown().await;
}

pub(super) async fn run_connection_reader(
    session: Arc<Session>,
    conn: Arc<Conn>,
    mut read_half: OwnedReadHalf,
    mut decoder: FrameDecoder,
) {
    let mut buf = vec![0u8; READ_BUFFER_BYTES];
    let mut protocol_error: Option<String> = None;
    'outer: loop {
        let read = tokio::select! {
            () = conn.cancel.cancelled() => break,
            result = read_half.read(&mut buf) => result,
        };
        let n = match read {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) => {
                protocol_error = Some(format!("lỗi đọc kết nối guestd: {error}"));
                break;
            }
        };
        decoder.push(&buf[..n]);
        loop {
            match decoder.next_frame() {
                Ok(Some((frame, payload))) => {
                    if !handle_incoming(&session, &conn, frame, payload) {
                        protocol_error = Some("guest gửi khung không hợp lệ".to_string());
                        conn.cancel.cancel();
                        break 'outer;
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    protocol_error = Some(format!("lỗi giao thức guestd: {error}"));
                    conn.cancel.cancel();
                    break 'outer;
                }
            }
        }
    }
    conn.cancel.cancel();
    conn.fail_pending(GuestdError::Disconnected);
    detach_connection(&session, conn.id, protocol_error);
}
