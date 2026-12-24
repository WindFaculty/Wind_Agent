use super::relay::RfbClientFilter;
use super::*;
use tokio::time::timeout;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Error as WsError;
use tokio_tungstenite::tungstenite::Message as WsMessage;

mod rfb;

fn token_from_url(url: &str) -> &str {
    url.split("token=").nth(1).expect("token trong ws_url")
}

fn ws_port(url: &str) -> &str {
    url.trim_start_matches("ws://127.0.0.1:")
        .split('/')
        .next()
        .expect("cổng ws")
}

async fn connect_guest(port: u16, token: &str) -> TcpStream {
    let mut guest = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .expect("guest nối listener màn hình");
    guest
        .write_all(format!("WAVNC1 {token}\n").as_bytes())
        .await
        .expect("guest gửi preface");
    guest
}

async fn wait_status<F>(hub: &DisplayHub, session_id: &str, check: F)
where
    F: Fn(DisplayStatus) -> bool,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        if check(hub.status(session_id)) {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "trạng thái relay không đạt: {:?}",
            hub.status(session_id)
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn rfb_handshake() -> Vec<u8> {
    let mut bytes = b"RFB 003.008\n".to_vec();
    bytes.push(1); // chọn security None
    bytes.push(1); // ClientInit shared
    bytes
}

fn set_pixel_format() -> Vec<u8> {
    let mut msg = vec![0u8; 20];
    msg[4] = 32;
    msg
}

fn set_encodings(encodings: &[u32]) -> Vec<u8> {
    let mut msg = vec![2u8, 0];
    msg.extend_from_slice(&u16::try_from(encodings.len()).expect("count").to_be_bytes());
    for encoding in encodings {
        msg.extend_from_slice(&encoding.to_be_bytes());
    }
    msg
}

fn framebuffer_request() -> Vec<u8> {
    vec![3, 0, 0, 0, 0, 0, 0x05, 0x00, 0x02, 0xd0]
}

fn key_event() -> Vec<u8> {
    vec![4, 0, 0, 0, 0, 0, 0, 0x61]
}

fn pointer_event() -> Vec<u8> {
    vec![5, 0, 10, 20, 0, 0]
}

fn client_cut_text(text: &[u8]) -> Vec<u8> {
    let mut msg = vec![6, 0, 0, 0];
    msg.extend_from_slice(&u32::try_from(text.len()).expect("len").to_be_bytes());
    msg.extend_from_slice(text);
    msg
}

fn concat(parts: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for part in parts {
        out.extend_from_slice(part);
    }
    out
}

#[test]
fn script_guest_kiem_tra_root_cai_goi_va_tunnel_reverse() {
    let script = display_guest_script(1024, 768, 45678, false);
    assert!(script.contains("id -u"), "{script}");
    assert!(script.contains(&format!("exit {DISPLAY_SCRIPT_EXIT_NOT_ROOT}")));
    assert!(script.contains("command -v Xvfb"));
    assert!(script.contains("command -v x11vnc"));
    assert!(script.contains("command -v openbox"));
    assert!(script.contains("apt-get -o APT::Sandbox::User=root -q update || true"));
    assert!(
        script.contains("install -y --no-install-recommends xvfb openbox x11vnc xterm xdotool")
    );
    assert!(script.contains("Xvfb :1 -screen 0 1024x768x24 -listen tcp"));
    assert!(script.contains("export DISPLAY=:1"));
    assert!(script.contains("openbox"));
    assert!(script.contains("while :; do"));
    assert!(
        script.contains("x11vnc -display :1 -localhost -rfbport 5900 -nopw -forever -shared"),
        "{script}"
    );
    assert!(
        script.contains("\"$GUESTD\" tunnel --connect 10.0.0.1:45678 --target 127.0.0.1:5900"),
        "{script}"
    );
    assert!(
        script.contains("/work/.windagent/bin/windagent-guestd"),
        "{script}"
    );
    assert!(script.contains(&format!("exit {DISPLAY_SCRIPT_EXIT_GUESTD}")));
    assert!(script.contains("sleep 1"));
    assert!(script.contains(&format!("exit {DISPLAY_SCRIPT_EXIT_PACKAGES}")));
}

#[test]
fn script_dung_chung_x_cua_phien_gui_khong_dung_xvfb_hay_cai_goi() {
    let script = display_guest_script(1024, 768, 45678, true);
    assert!(script.contains("xdpyinfo -display :1"), "{script}");
    assert!(script.contains("export DISPLAY=:1"), "{script}");
    assert!(
        script.contains(
            "x11vnc -display :1 -localhost -rfbport 5900 -nopw -forever -shared -o /tmp/x11vnc.log"
        ),
        "{script}"
    );
    assert!(
        script.contains("\"$GUESTD\" tunnel --connect 10.0.0.1:45678 --target 127.0.0.1:5900"),
        "{script}"
    );
    assert!(!script.contains("apt-get"), "{script}");
    assert!(!script.contains("Xvfb :1"), "{script}");
    assert!(!script.contains("openbox >"), "{script}");
    assert!(!script.contains(&format!("exit {DISPLAY_SCRIPT_EXIT_NOT_ROOT}")));
}

#[test]
fn script_man_hinh_dung_chung_dung_display_cong_vnc_va_inlet_rieng() {
    let script = display_guest_script_shared(1024, 768, ":5", 5905, 45678, "sess-a", false);
    for expected in [
        "mkdir -p /agents/sess-a/run",
        "echo $$ > /agents/sess-a/run/display.pid",
        "exec >> /agents/sess-a/run/display.log 2>&1",
        "export DISPLAY=:5",
        "Xvfb :5 -screen 0 1024x768x24 -listen tcp",
        "x11vnc -display :5 -localhost -rfbport 5905",
        "\"$GUESTD\" tunnel --connect 10.0.0.1:45678 --target 127.0.0.1:5905",
    ] {
        assert!(
            script.contains(expected),
            "script thiếu {expected}: {script}"
        );
    }
    let existing = display_guest_script_shared(1024, 768, ":5", 5905, 45678, "sess-a", true);
    assert!(existing.contains("wait_x"), "{existing}");
}

#[tokio::test]
async fn inlet_dinh_tuyen_preface_token_toi_dung_listener_cua_phien() {
    let hub = Arc::new(DisplayHub::new());
    hub.bind_session("s1", None, true).await.expect("bind s1");
    hub.bind_session("s2", None, true).await.expect("bind s2");
    let opened1 = hub.open("s1").await.expect("open s1");
    let opened2 = hub.open("s2").await.expect("open s2");
    let inlet = DisplayInlet::bind(Arc::clone(&hub), None)
        .await
        .expect("bind inlet");

    let mut wrong = TcpStream::connect((Ipv4Addr::LOCALHOST, inlet.port()))
        .await
        .expect("connect inlet");
    wrong
        .write_all(b"WAVNC1 token-sai\n")
        .await
        .expect("write wrong preface");
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(!hub.status("s1").guest_connected);
    assert!(!hub.status("s2").guest_connected);

    let mut guest = TcpStream::connect((Ipv4Addr::LOCALHOST, inlet.port()))
        .await
        .expect("connect inlet");
    guest
        .write_all(format!("WAVNC1 {}\n", opened1.guest_token).as_bytes())
        .await
        .expect("write preface s1");
    wait_status(&hub, "s1", |status| status.guest_connected).await;
    assert!(!hub.status("s2").guest_connected);
    assert_eq!(opened2.guest_token.len(), 64);
    drop(inlet);
}

#[test]
fn token_so_sanh_dung_va_khac_deu_tu_choi() {
    let token = random_token().expect("token");
    assert_eq!(token.len(), 64);
    assert!(token.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert!(token_matches(&token, &token));
    let mut wrong = token.clone();
    wrong.replace_range(63..64, if token.ends_with('0') { "1" } else { "0" });
    assert!(!token_matches(&token, &wrong));
    assert!(!token_matches(&token, "ngắn"));
    assert!(!token_matches(&token, ""));
}

#[tokio::test]
async fn relay_chuyen_byte_rfb_qua_websocket_va_tu_choi_ve_sai() {
    let hub = DisplayHub::new();
    let screen_port = hub.bind_session("s1", None, true).await.expect("bind");
    let opened = hub.open("s1").await.expect("open");
    assert!(
        opened.ws_url.starts_with("ws://127.0.0.1:") && opened.ws_url.contains("/?token="),
        "{}",
        opened.ws_url
    );
    assert_eq!(token_from_url(&opened.ws_url).len(), 64);
    assert_eq!(opened.guest_token.len(), 64);

    let port = ws_port(&opened.ws_url);
    let bad_url = format!("ws://127.0.0.1:{port}/?token=deadbeef");
    let rejected = connect_async(&bad_url)
        .await
        .expect_err("vé sai phải bị từ chối");
    match rejected {
        WsError::Http(response) => assert_eq!(response.status().as_u16(), 403),
        other => panic!("mong đợi HTTP 403, nhận {other:?}"),
    }

    let mut guest = connect_guest(screen_port, &opened.guest_token).await;
    guest
        .write_all(b"RFB 003.008\n")
        .await
        .expect("guest gửi bản chào");
    wait_status(&hub, "s1", |status| status.guest_connected).await;

    let (mut ws, _) = connect_async(&opened.ws_url).await.expect("ws viewer");
    let first = timeout(Duration::from_secs(3), ws.next())
        .await
        .expect("hạn nhận RFB")
        .expect("ws cần message")
        .expect("message hợp lệ");
    match first {
        WsMessage::Binary(bytes) => assert_eq!(bytes.as_ref(), b"RFB 003.008\n"),
        other => panic!("mong đợi binary, nhận {other:?}"),
    }
    wait_status(&hub, "s1", |status| status.viewer_connected).await;

    // Người dùng giữ quyền điều khiển: luồng RFB hợp lệ đi nguyên vẹn.
    hub.set_lease("s1", DisplayLeaseHolder::Human)
        .await
        .expect("lease human");
    let payload = concat(&[&rfb_handshake(), &key_event()]);
    ws.send(WsMessage::Binary(payload.clone().into()))
        .await
        .expect("ws gửi ngược");
    let mut reply = vec![0u8; payload.len()];
    timeout(Duration::from_secs(3), guest.read_exact(&mut reply))
        .await
        .expect("hạn nhận phản hồi")
        .expect("guest đọc phản hồi");
    assert_eq!(reply, payload);

    hub.close("s1").await;
    assert_eq!(hub.status("s1"), DisplayStatus::default());
    hub.unregister_session("s1").await;
}

#[tokio::test]
async fn viewer_thu_hai_thay_viewer_cu_va_guest_noi_lai_duoc() {
    let hub = DisplayHub::new();
    let screen_port = hub.bind_session("s1", None, true).await.expect("bind");
    let opened = hub.open("s1").await.expect("open");

    let mut guest1 = connect_guest(screen_port, &opened.guest_token).await;
    guest1.write_all(b"RFB-1\n").await.expect("gửi 1");
    let (mut ws1, _) = connect_async(&opened.ws_url).await.expect("ws 1");
    let first = timeout(Duration::from_secs(3), ws1.next())
        .await
        .expect("hạn 1")
        .expect("msg 1")
        .expect("ok 1");
    assert!(matches!(first, WsMessage::Binary(bytes) if bytes.as_ref() == b"RFB-1\n"));

    let second_url = hub.ticket("s1").await.expect("vé mới");
    let (mut ws2, _) = connect_async(&second_url).await.expect("ws 2");
    // Viewer cũ phải bị đóng (Close hoặc hết stream).
    let closed = timeout(Duration::from_secs(3), async {
        loop {
            match ws1.next().await {
                None | Some(Err(_)) => break,
                Some(Ok(WsMessage::Close(_))) => break,
                Some(Ok(_)) => continue,
            }
        }
    })
    .await;
    assert!(
        closed.is_ok(),
        "viewer cũ phải được đóng khi viewer mới vào"
    );
    wait_status(&hub, "s1", |status| !status.guest_connected).await;

    let mut guest2 = connect_guest(screen_port, &opened.guest_token).await;
    guest2.write_all(b"RFB-2\n").await.expect("gửi 2");
    let second = timeout(Duration::from_secs(3), ws2.next())
        .await
        .expect("hạn 2")
        .expect("msg 2")
        .expect("ok 2");
    assert!(matches!(second, WsMessage::Binary(bytes) if bytes.as_ref() == b"RFB-2\n"));

    // Guest ngắt: viewer bị đóng kèm lý do, relay về trạng thái rỗng.
    drop(guest2);
    let close = timeout(Duration::from_secs(3), ws2.next())
        .await
        .expect("hạn đóng")
        .expect("có close");
    match close {
        Ok(WsMessage::Close(Some(frame))) => {
            assert_eq!(u16::from(frame.code), close_code::AWAY);
            assert_eq!(frame.reason.as_str(), REASON_GUEST_GONE);
        }
        other => panic!("mong đợi Close có lý do, nhận {other:?}"),
    }
    wait_status(&hub, "s1", |status| {
        !status.guest_connected && !status.viewer_connected
    })
    .await;

    hub.unregister_session("s1").await;
}

#[tokio::test]
async fn viewer_cho_guest_qua_han_thi_dong_voi_ly_do() {
    let hub = DisplayHub::with_wait_timeout(Duration::from_millis(80));
    hub.bind_session("s1", None, true).await.expect("bind");
    let opened = hub.open("s1").await.expect("open");
    let (mut ws, _) = connect_async(&opened.ws_url).await.expect("ws");
    let close = timeout(Duration::from_secs(3), ws.next())
        .await
        .expect("hạn chờ close")
        .expect("có close");
    match close {
        Ok(WsMessage::Close(Some(frame))) => {
            assert_eq!(u16::from(frame.code), close_code::AGAIN);
            assert_eq!(frame.reason.as_str(), REASON_TIMEOUT);
        }
        other => panic!("mong đợi Close có lý do, nhận {other:?}"),
    }
    hub.unregister_session("s1").await;
}

#[tokio::test]
async fn preface_sai_hoac_cham_bi_dong_con_preface_dung_duoc_nhan() {
    let hub = DisplayHub::with_limits(
        Duration::from_secs(1),
        DISPLAY_TICKET_TTL,
        Duration::from_millis(100),
    );
    let screen_port = hub.bind_session("s1", None, true).await.expect("bind");
    let opened = hub.open("s1").await.expect("open");

    let mut wrong = TcpStream::connect((Ipv4Addr::LOCALHOST, screen_port))
        .await
        .expect("kết nối sai");
    wrong
        .write_all(b"WAVNC1 sai-token\n")
        .await
        .expect("gửi preface sai");
    let mut byte = [0u8; 1];
    let read = timeout(Duration::from_secs(2), wrong.read(&mut byte))
        .await
        .expect("hạn đọc")
        .expect("đọc được");
    assert_eq!(read, 0, "preface sai phải bị đóng");
    wait_status(&hub, "s1", |status| !status.guest_connected).await;

    // Peer chậm: không gửi preface trong hạn thì bị đóng.
    let mut slow = TcpStream::connect((Ipv4Addr::LOCALHOST, screen_port))
        .await
        .expect("kết nối chậm");
    let read = timeout(Duration::from_secs(2), slow.read(&mut byte))
        .await
        .expect("hạn đọc slow")
        .expect("đọc slow");
    assert_eq!(read, 0, "peer chậm phải bị đóng");
    wait_status(&hub, "s1", |status| !status.guest_connected).await;

    // Sau hai peer lỗi, preface đúng vẫn được nhận.
    let _guest = connect_guest(screen_port, &opened.guest_token).await;
    wait_status(&hub, "s1", |status| status.guest_connected).await;
    hub.unregister_session("s1").await;
}

#[tokio::test]
async fn peer_guest_thu_hai_bi_tu_choi_cho_toi_khi_peer_dau_ngat() {
    let hub = DisplayHub::new();
    let screen_port = hub.bind_session("s1", None, true).await.expect("bind");
    let opened = hub.open("s1").await.expect("open");
    let (mut ws, _) = connect_async(&opened.ws_url).await.expect("ws");
    wait_status(&hub, "s1", |status| status.viewer_connected).await;
    let guest1 = connect_guest(screen_port, &opened.guest_token).await;
    wait_status(&hub, "s1", |status| status.guest_connected).await;

    let mut guest2 = connect_guest(screen_port, &opened.guest_token).await;
    let mut byte = [0u8; 1];
    let read = timeout(Duration::from_secs(2), guest2.read(&mut byte))
        .await
        .expect("hạn đọc peer 2");
    match read {
        Ok(0) | Err(_) => {}
        Ok(n) => panic!("peer guest thứ hai phải bị đóng, nhận {n} byte"),
    }
    assert!(hub.status("s1").guest_connected, "peer đầu vẫn giữ kết nối");

    drop(guest1);
    wait_status(&hub, "s1", |status| !status.guest_connected).await;
    let _guest3 = connect_guest(screen_port, &opened.guest_token).await;
    wait_status(&hub, "s1", |status| status.guest_connected).await;
    let _ = ws.close(None).await;
    hub.unregister_session("s1").await;
}

#[tokio::test]
async fn peer_guest_thu_hai_bi_tu_choi_ke_ca_khi_peer_dau_chua_gan_viewer() {
    let hub = DisplayHub::new();
    let screen_port = hub.bind_session("s1", None, true).await.expect("bind");
    let opened = hub.open("s1").await.expect("open");
    let _guest1 = connect_guest(screen_port, &opened.guest_token).await;
    wait_status(&hub, "s1", |status| status.guest_connected).await;

    let mut guest2 = connect_guest(screen_port, &opened.guest_token).await;
    let mut byte = [0u8; 1];
    let read = timeout(Duration::from_secs(2), guest2.read(&mut byte))
        .await
        .expect("hạn đọc peer 2");
    match read {
        Ok(0) | Err(_) => {}
        Ok(n) => panic!("peer guest thứ hai phải bị đóng, nhận {n} byte"),
    }
    assert!(hub.status("s1").guest_connected, "peer đầu vẫn giữ kết nối");
    hub.unregister_session("s1").await;
}

#[tokio::test]
async fn ve_chi_dung_mot_lan_het_han_va_xin_ve_moi_qua_ticket() {
    let hub = DisplayHub::with_limits(
        Duration::from_secs(1),
        Duration::from_millis(120),
        DISPLAY_GUEST_PREFACE_TIMEOUT,
    );
    hub.bind_session("s1", None, true).await.expect("bind");
    let opened = hub.open("s1").await.expect("open");

    let (mut ws, _) = connect_async(&opened.ws_url)
        .await
        .expect("vé đầu dùng được");
    let _ = ws.close(None).await;
    // Vé đã dùng: nối lại bằng URL cũ bị từ chối 403.
    let reused = connect_async(&opened.ws_url).await.expect_err("vé một lần");
    match reused {
        WsError::Http(response) => assert_eq!(response.status().as_u16(), 403),
        other => panic!("mong đợi 403, nhận {other:?}"),
    }
    // Xin vé mới qua RPC tương ứng: dùng được một lần.
    let fresh = hub.ticket("s1").await.expect("ticket");
    assert_ne!(fresh, opened.ws_url);
    let (mut ws2, _) = connect_async(&fresh).await.expect("vé mới dùng được");
    let _ = ws2.close(None).await;
    // Vé hết hạn: bị từ chối.
    let expiring = hub.ticket("s1").await.expect("ticket 2");
    tokio::time::sleep(Duration::from_millis(160)).await;
    let expired = connect_async(&expiring).await.expect_err("vé hết hạn");
    match expired {
        WsError::Http(response) => assert_eq!(response.status().as_u16(), 403),
        other => panic!("mong đợi 403, nhận {other:?}"),
    }
    hub.unregister_session("s1").await;
}
