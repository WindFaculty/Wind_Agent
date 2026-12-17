//! `windagent-guestd tunnel` — kênh xác thực cho màn hình máy ảo (P7).
//!
//! x11vnc trong guest chỉ nghe `127.0.0.1:5900`; tiến trình này nối tới
//! listener loopback của host, gửi một dòng preface `WAVNC1 <token>\n`
//! (token lấy từ biến môi trường dịch vụ), rồi nối tới x11vnc và bơm byte hai
//! chiều tới khi một phía đóng. Thuần standard library để chạy trên mọi nền
//! tảng (guest Linux và test host).

use std::io::{self, Write};
use std::net::{Shutdown, TcpStream};
use std::thread;

/// Biến môi trường chứa token xác thực preface (host đặt khi start dịch vụ).
pub const DISPLAY_TOKEN_ENV: &str = "WINDAGENT_DISPLAY_TOKEN";
/// Tiền tố một dòng preface gửi sau khi nối tới listener màn hình của host.
pub const TUNNEL_PREFACE_PREFIX: &str = "WAVNC1 ";

/// Cách dùng lệnh con `tunnel`.
pub const TUNNEL_USAGE: &str =
    "dùng: windagent-guestd tunnel --connect <host:port> --target <host:port>";

/// Tham số đã phân tích của lệnh con `tunnel`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TunnelArgs {
    /// Địa chỉ listener màn hình của host (vd. `10.0.0.1:<screen_port>`).
    pub connect: String,
    /// Địa chỉ x11vnc trong guest (vd. `127.0.0.1:5900`).
    pub target: String,
}

/// Phân tích tham số CLI sau `tunnel`.
///
/// # Errors
/// Thiếu tham số bắt buộc hoặc có tham số lạ.
pub fn parse_args(args: &[String]) -> Result<TunnelArgs, String> {
    let mut connect = None;
    let mut target = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--connect" => {
                connect = Some(
                    iter.next()
                        .cloned()
                        .ok_or_else(|| format!("thiếu giá trị cho --connect; {TUNNEL_USAGE}"))?,
                );
            }
            "--target" => {
                target = Some(
                    iter.next()
                        .cloned()
                        .ok_or_else(|| format!("thiếu giá trị cho --target; {TUNNEL_USAGE}"))?,
                );
            }
            other => return Err(format!("tham số lạ `{other}`; {TUNNEL_USAGE}")),
        }
    }
    Ok(TunnelArgs {
        connect: connect.ok_or_else(|| format!("thiếu --connect; {TUNNEL_USAGE}"))?,
        target: target.ok_or_else(|| format!("thiếu --target; {TUNNEL_USAGE}"))?,
    })
}

/// Dựng dòng preface `WAVNC1 <token>\n`; từ chối token rỗng/ký tự xuống dòng.
///
/// # Errors
/// Token rỗng hoặc chứa khoảng trắng/xuống dòng.
pub fn tunnel_line(token: &str) -> Result<String, String> {
    if token.is_empty() {
        return Err(format!(
            "thiếu {DISPLAY_TOKEN_ENV} (token xác thực màn hình)"
        ));
    }
    if token.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!(
            "{DISPLAY_TOKEN_ENV} chứa ký tự không hợp lệ cho một dòng preface"
        ));
    }
    Ok(format!("{TUNNEL_PREFACE_PREFIX}{token}\n"))
}

/// Nối tới `connect`, gửi preface, nối tới `target` rồi bơm hai chiều.
///
/// # Errors
/// Không nối được, không gửi được preface hoặc token không hợp lệ.
pub fn run(connect: &str, target: &str, token: &str) -> Result<(), String> {
    let preface = tunnel_line(token)?;
    let mut upstream =
        TcpStream::connect(connect).map_err(|e| format!("không nối được host {connect}: {e}"))?;
    let _ = upstream.set_nodelay(true);
    upstream
        .write_all(preface.as_bytes())
        .map_err(|e| format!("không gửi được preface tới host {connect}: {e}"))?;
    let _ = upstream.flush();
    let target_stream =
        TcpStream::connect(target).map_err(|e| format!("không nối được x11vnc {target}: {e}"))?;
    let _ = target_stream.set_nodelay(true);
    pump(upstream, target_stream);
    Ok(())
}

/// Bơm byte hai chiều giữa host và x11vnc; một phía đóng thì đóng cả hai.
fn pump(upstream: TcpStream, target: TcpStream) {
    let Ok(mut from_upstream) = upstream.try_clone() else {
        return;
    };
    let Ok(mut from_target) = target.try_clone() else {
        return;
    };
    let mut to_upstream = upstream;
    let mut to_target = target;
    let forward = thread::spawn(move || {
        let _ = io::copy(&mut from_upstream, &mut to_target);
        let _ = to_target.shutdown(Shutdown::Both);
    });
    let _ = io::copy(&mut from_target, &mut to_upstream);
    let _ = to_upstream.shutdown(Shutdown::Both);
    let _ = forward.join();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::time::Duration;

    const WAIT: Duration = Duration::from_secs(5);

    #[test]
    fn parse_args_doi_hoac_thieu_tham_so_bao_loi() {
        let ok = parse_args(&[
            "--connect".to_string(),
            "10.0.0.1:4567".to_string(),
            "--target".to_string(),
            "127.0.0.1:5900".to_string(),
        ])
        .expect("hợp lệ");
        assert_eq!(ok.connect, "10.0.0.1:4567");
        assert_eq!(ok.target, "127.0.0.1:5900");
        assert!(parse_args(&["--connect".to_string()]).is_err());
        assert!(parse_args(&["--connect".into(), "a:1".into()]).is_err());
        assert!(
            parse_args(&[
                "--connect".into(),
                "a:1".into(),
                "--target".into(),
                "b:2".into(),
                "--other".into()
            ])
            .is_err()
        );
    }

    #[test]
    fn tunnel_line_chan_token_rong_hoac_nhieu_dong() {
        assert_eq!(tunnel_line("abc123").expect("token"), "WAVNC1 abc123\n");
        assert!(tunnel_line("").is_err());
        assert!(tunnel_line("a\nb").is_err());
        assert!(tunnel_line("a b").is_err());
    }

    #[test]
    fn tunnel_gui_preface_va_bom_byte_hai_chieu() {
        let host = TcpListener::bind(("127.0.0.1", 0)).expect("host bind");
        let target = TcpListener::bind(("127.0.0.1", 0)).expect("target bind");
        let host_addr = host.local_addr().expect("host addr");
        let target_addr = target.local_addr().expect("target addr");
        let (ready_tx, ready_rx) = mpsc::channel();

        let host_thread = thread::spawn(move || {
            let (stream, _) = host.accept().expect("host accept");
            let _ = stream.set_read_timeout(Some(WAIT));
            let _ = stream.set_write_timeout(Some(WAIT));
            let mut reader = stream.try_clone().expect("host clone");
            let mut line = Vec::new();
            loop {
                let mut byte = [0u8; 1];
                reader.read_exact(&mut byte).expect("host đọc preface");
                line.push(byte[0]);
                if byte[0] == b'\n' {
                    break;
                }
            }
            ready_tx
                .send(String::from_utf8(line).expect("preface UTF-8"))
                .expect("gửi preface");
            let mut writer = stream.try_clone().expect("host writer clone");
            writer.write_all(b"PING").expect("host gửi PING");
            let mut banner = [0u8; 6];
            reader.read_exact(&mut banner).expect("host đọc BANNER");
            assert_eq!(&banner, b"BANNER");
        });

        let target_thread = thread::spawn(move || {
            let (stream, _) = target.accept().expect("target accept");
            let _ = stream.set_read_timeout(Some(WAIT));
            let _ = stream.set_write_timeout(Some(WAIT));
            let mut writer = stream.try_clone().expect("target writer clone");
            writer.write_all(b"BANNER").expect("target gửi BANNER");
            let mut ping = [0u8; 4];
            let mut reader = stream;
            reader.read_exact(&mut ping).expect("target đọc PING");
            assert_eq!(&ping, b"PING");
        });

        let connect = host_addr.to_string();
        let target_str = target_addr.to_string();
        let tunnel_thread = thread::spawn(move || {
            run(&connect, &target_str, "token-abc").expect("tunnel chạy");
        });

        let line = ready_rx.recv_timeout(WAIT).expect("nhận preface từ tunnel");
        assert_eq!(line, "WAVNC1 token-abc\n");
        tunnel_thread.join().expect("tunnel join");
        host_thread.join().expect("host join");
        target_thread.join().expect("target join");
    }

    #[test]
    fn tunnel_thieu_token_khong_noi_tcp() {
        let error = run("127.0.0.1:1", "127.0.0.1:2", "").expect_err("phải báo lỗi");
        assert!(error.contains(DISPLAY_TOKEN_ENV), "{error}");
    }
}
