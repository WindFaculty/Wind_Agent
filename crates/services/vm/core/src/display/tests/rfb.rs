use super::*;

#[tokio::test]
async fn loc_rfb_theo_lease_bo_nhap_khi_agent_giu_va_cho_qua_khi_nguoi_giu() {
    let hub = DisplayHub::new();
    let screen_port = hub.bind_session("s1", None, true).await.expect("bind");
    let opened = hub.open("s1").await.expect("open");
    let mut guest = connect_guest(screen_port, &opened.guest_token).await;
    guest.write_all(b"RFB 003.008\n").await.expect("banner");
    wait_status(&hub, "s1", |status| status.guest_connected).await;
    let (mut ws, _) = connect_async(&opened.ws_url).await.expect("ws");
    let _ = timeout(Duration::from_secs(2), ws.next())
        .await
        .expect("hạn banner")
        .expect("banner");
    wait_status(&hub, "s1", |status| status.viewer_connected).await;

    let handshake = rfb_handshake();
    let allowed = concat(&[
        &handshake,
        &set_pixel_format(),
        &set_encodings(&[0, 1]),
        &framebuffer_request(),
    ]);
    let key = key_event();
    let pointer = pointer_event();
    let cut = client_cut_text(b"hello");
    let mut stream = allowed.clone();
    stream.extend_from_slice(&key);
    stream.extend_from_slice(&pointer);
    stream.extend_from_slice(&cut);
    // Gửi mép đầu thông điệp bị cắt giữa hai frame WS.
    let mid = allowed.len() + 3;
    ws.send(WsMessage::Binary(stream[..mid].to_vec().into()))
        .await
        .expect("ws nửa đầu");
    ws.send(WsMessage::Binary(stream[mid..].to_vec().into()))
        .await
        .expect("ws nửa sau");

    let mut got = vec![0u8; allowed.len()];
    timeout(Duration::from_secs(2), guest.read_exact(&mut got))
        .await
        .expect("hạn nhận allowed")
        .expect("guest nhận allowed");
    assert_eq!(
        got, allowed,
        "chỉ SetPixelFormat/Encodings/FBUR/Handshake đi qua"
    );
    let mut leak = [0u8; 1];
    assert!(
        timeout(Duration::from_millis(120), guest.read(&mut leak))
            .await
            .is_err(),
        "KeyEvent/Pointer/CutText phải bị bỏ khi agent giữ quyền"
    );

    // Đổi sang người dùng giữ quyền: KeyEvent đi qua (kể cả cắt giữa frame).
    hub.set_lease("s1", DisplayLeaseHolder::Human)
        .await
        .expect("human");
    ws.send(WsMessage::Binary(key[..4].to_vec().into()))
        .await
        .expect("ws key nửa đầu");
    ws.send(WsMessage::Binary(key[4..].to_vec().into()))
        .await
        .expect("ws key nửa sau");
    let mut got_key = vec![0u8; key.len()];
    timeout(Duration::from_secs(2), guest.read_exact(&mut got_key))
        .await
        .expect("hạn nhận key")
        .expect("guest nhận key");
    assert_eq!(got_key, key);
    hub.unregister_session("s1").await;
}

#[test]
fn rfb_filter_xu_ly_tung_phan_va_ca_hai_che_do_quyen() {
    let handshake = rfb_handshake();
    let allowed = concat(&[
        &handshake,
        &set_pixel_format(),
        &set_encodings(&[0, 1]),
        &framebuffer_request(),
    ]);
    let key = key_event();
    let pointer = pointer_event();
    let cut = client_cut_text(b"abc");
    let mut all = allowed.clone();
    all.extend_from_slice(&key);
    all.extend_from_slice(&pointer);
    all.extend_from_slice(&cut);

    // Agent giữ quyền: chỉ nhóm cho phép; cắt vụn mọi vị trí.
    let mut filter = RfbClientFilter::default();
    let mut out = Vec::new();
    for chunk in all.chunks(3) {
        out.extend_from_slice(&filter.push(chunk, false).expect("hợp lệ"));
    }
    assert_eq!(out, allowed);

    // Người dùng giữ quyền: toàn bộ luồng đi nguyên vẹn.
    let mut filter = RfbClientFilter::default();
    let mut out = Vec::new();
    for chunk in all.chunks(5) {
        out.extend_from_slice(&filter.push(chunk, true).expect("hợp lệ"));
    }
    assert_eq!(out, all);

    // Loại thông điệp lạ: agent giữ quyền fail closed; người dùng vẫn qua.
    let mut filter = RfbClientFilter::default();
    let out = filter.push(&handshake, false).expect("handshake hợp lệ");
    assert_eq!(out, handshake);
    assert!(filter.push(&[99, 0], false).is_err());
    let mut filter = RfbClientFilter::default();
    let enable = [handshake.as_slice(), &[150, 0, 0, 0]].concat();
    let out = filter.push(&enable, true).expect("người dùng giữ quyền");
    assert_eq!(out, enable);
}

#[tokio::test]
async fn lease_agent_mac_dinh_va_ve_agent_khi_dong_hoac_go_phien() {
    let hub = DisplayHub::new();
    hub.bind_session("s1", None, true).await.expect("bind");
    assert_eq!(
        hub.network("s1"),
        Some(windagent_vm::VmNetworkPreset::Default)
    );
    hub.set_network("s1", windagent_vm::VmNetworkPreset::Offline);
    assert_eq!(
        hub.network("s1"),
        Some(windagent_vm::VmNetworkPreset::Offline)
    );
    assert_eq!(hub.lease("s1"), DisplayLeaseHolder::Agent);
    // Màn hình chưa mở: giành quyền bị từ chối, trả quyền về agent vẫn Ok.
    assert_eq!(
        hub.set_lease("s1", DisplayLeaseHolder::Human)
            .await
            .expect_err("màn hình chưa mở"),
        "Màn hình máy ảo chưa mở."
    );
    assert_eq!(
        hub.set_lease("s1", DisplayLeaseHolder::Agent)
            .await
            .expect("agent idempotent"),
        DisplayLeaseHolder::Agent
    );
    hub.open("s1").await.expect("open");
    assert_eq!(
        hub.set_lease("s1", DisplayLeaseHolder::Human)
            .await
            .expect("set"),
        DisplayLeaseHolder::Human
    );
    assert_eq!(hub.lease("s1"), DisplayLeaseHolder::Human);
    hub.close("s1").await;
    assert_eq!(hub.lease("s1"), DisplayLeaseHolder::Agent);
    assert!(
        hub.set_lease("s1", DisplayLeaseHolder::Human)
            .await
            .is_err(),
        "đã đóng màn hình thì không giành quyền được"
    );
    assert_eq!(
        hub.set_lease("s1", DisplayLeaseHolder::Agent)
            .await
            .expect("trả quyền khi đã đóng vẫn Ok"),
        DisplayLeaseHolder::Agent
    );

    hub.open("s1").await.expect("open 2");
    hub.set_lease("s1", DisplayLeaseHolder::Human)
        .await
        .expect("set 2");
    hub.unregister_session("s1").await;
    assert_eq!(hub.lease("s1"), DisplayLeaseHolder::Agent);
    assert!(
        hub.set_lease("s1", DisplayLeaseHolder::Human)
            .await
            .is_err()
    );
    assert!(
        hub.set_lease("s1", DisplayLeaseHolder::Agent)
            .await
            .is_err()
    );
    assert!(hub.ticket("s1").await.is_err());
}

#[test]
fn rfb_filter_kiem_noi_dung_bat_tay_va_tu_choi_cai_khong_hop_le() {
    // Bắt tay tương tác: 12 byte version phải đi ngay, không chờ đủ 14 byte.
    let mut interactive = RfbClientFilter::default();
    assert_eq!(
        interactive.push(b"RFB 003.008\n", false).expect("version"),
        b"RFB 003.008\n".to_vec()
    );
    assert_eq!(interactive.push(&[1], false).expect("security"), vec![1]);
    assert_eq!(interactive.push(&[1], false).expect("client init"), vec![1]);
    // 3.8 hợp lệ cắt từng byte; 3.007 cũng chấp nhận.
    for version in [b"RFB 003.008\n".as_slice(), b"RFB 003.007\n".as_slice()] {
        let mut stream = version.to_vec();
        stream.push(1); // security None
        stream.push(1); // ClientInit shared
        stream.extend_from_slice(&framebuffer_request());
        let mut filter = RfbClientFilter::default();
        let mut out = Vec::new();
        for byte in &stream {
            out.extend_from_slice(
                &filter
                    .push(std::slice::from_ref(byte), false)
                    .expect("bắt tay hợp lệ"),
            );
        }
        assert_eq!(out, stream);
    }

    // Security type khác None (2 = VNC auth) bị từ chối bất kể lease.
    let mut wrong_security = rfb_handshake();
    wrong_security[12] = 2;
    for allow_input in [false, true] {
        assert!(
            RfbClientFilter::default()
                .push(&wrong_security, allow_input)
                .is_err(),
            "security 2 phải bị từ chối (allow_input={allow_input})"
        );
    }

    // Phiên bản rác / không hỗ trợ bị từ chối.
    let mut wrong_version = rfb_handshake();
    wrong_version[..12].copy_from_slice(b"RFB 003.003\n");
    assert!(
        RfbClientFilter::default()
            .push(&wrong_version, true)
            .is_err()
    );
    let mut garbage = b"KHONG-PHAI-RFB".to_vec();
    garbage.push(1);
    garbage.push(1);
    assert!(RfbClientFilter::default().push(&garbage, false).is_err());

    // Lỗi giữa chừng khi bắt tay bị cắt nhiều frame.
    let mut filter = RfbClientFilter::default();
    assert!(filter.push(b"RFB 003.008\n", true).is_ok());
    assert!(filter.push(&[2, 1], true).is_err());
}

#[tokio::test]
async fn dong_relay_hoi_song_roi_mo_lai_doi_token_guest() {
    assert!(!display_needs_reopen(false, false, false));
    assert!(display_needs_reopen(true, false, false));
    assert!(!display_needs_reopen(true, true, false));
    assert!(!display_needs_reopen(true, false, true));

    let hub = DisplayHub::new();
    let screen_port = hub.bind_session("s1", None, true).await.expect("bind");
    let first = hub.open("s1").await.expect("open");
    assert!(hub.is_open("s1"));
    hub.close("s1").await;
    assert!(!hub.is_open("s1"));
    let second = hub.open("s1").await.expect("open lại");
    assert!(hub.is_open("s1"));
    assert_ne!(
        second.guest_token, first.guest_token,
        "mở lại phải sinh token guest mới"
    );

    // Token guest cũ không còn dùng được.
    let mut old = TcpStream::connect((Ipv4Addr::LOCALHOST, screen_port))
        .await
        .expect("kết nối token cũ");
    old.write_all(format!("WAVNC1 {}\n", first.guest_token).as_bytes())
        .await
        .expect("gửi preface cũ");
    let mut byte = [0u8; 1];
    let read = timeout(Duration::from_secs(2), old.read(&mut byte))
        .await
        .expect("hạn đọc");
    match read {
        Ok(0) | Err(_) => {}
        Ok(n) => panic!("preface với token cũ phải bị đóng, nhận {n} byte"),
    }
    wait_status(&hub, "s1", |status| !status.guest_connected).await;

    let _guest = connect_guest(screen_port, &second.guest_token).await;
    wait_status(&hub, "s1", |status| status.guest_connected).await;
    hub.unregister_session("s1").await;
}

#[tokio::test]
async fn peer_im_lang_khong_chan_tunnel_that_gui_preface_dung_ngay_sau() {
    let hub = DisplayHub::new();
    let screen_port = hub.bind_session("s1", None, true).await.expect("bind");
    let opened = hub.open("s1").await.expect("open");

    let silent = TcpStream::connect((Ipv4Addr::LOCALHOST, screen_port))
        .await
        .expect("peer im lặng");
    tokio::time::sleep(Duration::from_millis(50)).await;

    let _guest = connect_guest(screen_port, &opened.guest_token).await;
    wait_status(&hub, "s1", |status| status.guest_connected).await;
    drop(silent);
    hub.unregister_session("s1").await;
}

#[tokio::test]
async fn qua_gioi_han_peer_cho_xac_thuc_thi_bi_dong_ngay() {
    let hub = DisplayHub::new();
    let screen_port = hub.bind_session("s1", None, true).await.expect("bind");
    let _opened = hub.open("s1").await.expect("open");
    let mut silent = Vec::new();
    for _ in 0..MAX_GUEST_AUTH_PENDING {
        silent.push(
            TcpStream::connect((Ipv4Addr::LOCALHOST, screen_port))
                .await
                .expect("peer chờ"),
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let mut extra = TcpStream::connect((Ipv4Addr::LOCALHOST, screen_port))
        .await
        .expect("peer thứ chín");
    let mut byte = [0u8; 1];
    let read = timeout(Duration::from_secs(2), extra.read(&mut byte))
        .await
        .expect("hạn đọc peer thứ chín");
    match read {
        Ok(0) | Err(_) => {}
        Ok(n) => panic!("peer quá giới hạn phải bị đóng, nhận {n} byte"),
    }
    drop(silent);
    hub.unregister_session("s1").await;
}

#[tokio::test]
async fn bind_session_cho_khoa_thao_tac_cua_phien() {
    let hub = Arc::new(DisplayHub::new());
    let guard = hub.lock_ops("s1").await;
    let hub2 = Arc::clone(&hub);
    let mut task = tokio::spawn(async move { hub2.bind_session("s1", None, true).await });
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(
        !task.is_finished(),
        "bind_session phải chờ lock_ops của phiên"
    );
    drop(guard);
    let port = timeout(Duration::from_secs(2), &mut task)
        .await
        .expect("hạn bind")
        .expect("join")
        .expect("bind");
    assert_ne!(port, 0);
    hub.unregister_session("s1").await;
}

#[tokio::test]
async fn mo_hai_lan_song_song_khong_ro_ri_va_tra_cung_relay() {
    let hub = Arc::new(DisplayHub::new());
    let screen_port = hub.bind_session("s1", None, true).await.expect("bind");
    let h1 = Arc::clone(&hub);
    let h2 = Arc::clone(&hub);
    let (first, second) = tokio::join!(
        tokio::spawn(async move { h1.open("s1").await }),
        tokio::spawn(async move { h2.open("s1").await }),
    );
    let first = first.expect("join 1").expect("open 1");
    let second = second.expect("join 2").expect("open 2");
    assert_eq!(ws_port(&first.ws_url), ws_port(&second.ws_url));
    assert_eq!(first.ws_url, second.ws_url, "relay đang mở dùng chung vé");
    assert_eq!(first.guest_token, second.guest_token);

    let _guest = connect_guest(screen_port, &first.guest_token).await;
    wait_status(&hub, "s1", |status| status.guest_connected).await;
    let (ws, _) = connect_async(&first.ws_url).await.expect("ws");
    // Đóng và mở song song không được để lại relay/task mồ côi.
    let h3 = Arc::clone(&hub);
    let h4 = Arc::clone(&hub);
    let _ = tokio::join!(
        tokio::spawn(async move { h3.close("s1").await }),
        tokio::spawn(async move { h4.open("s1").await }),
    );
    drop(ws);
    hub.close("s1").await;
    assert_eq!(hub.status("s1"), DisplayStatus::default());
    assert_eq!(hub.lease("s1"), DisplayLeaseHolder::Agent);
    hub.unregister_session("s1").await;
}
