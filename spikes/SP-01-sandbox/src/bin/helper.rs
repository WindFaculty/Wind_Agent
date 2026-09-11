use std::fs;
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

use serde_json::json;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut out_path: Option<PathBuf> = None;
    let mut positional: Vec<String> = Vec::new();
    let mut index = 1;
    while index < args.len() {
        if args[index] == "--out" {
            out_path = args.get(index + 1).map(PathBuf::from);
            index += 2;
        } else {
            positional.push(args[index].clone());
            index += 1;
        }
    }

    let mode = positional.first().map(String::as_str).unwrap_or("identify");
    let result = match mode {
        "identify" => json!({
            "ok": true,
            "mode": "identify",
            "pid": std::process::id(),
            "appcontainer": is_app_container(),
            "cwd": std::env::current_dir().ok().map(|p| p.display().to_string()),
        }),
        "read" => {
            let path = positional.get(1).cloned().unwrap_or_default();
            match fs::read(&path) {
                Ok(bytes) => json!({"ok": true, "mode": "read", "path": path, "bytes": bytes.len()}),
                Err(error) => json!({
                    "ok": false, "mode": "read", "path": path,
                    "error": error.kind().to_string(), "raw_os_error": error.raw_os_error()
                }),
            }
        }
        "write" => {
            let path = positional.get(1).cloned().unwrap_or_default();
            let content = positional.get(2).cloned().unwrap_or_default();
            match fs::write(&path, content.as_bytes()) {
                Ok(()) => json!({"ok": true, "mode": "write", "path": path, "bytes": content.len()}),
                Err(error) => json!({
                    "ok": false, "mode": "write", "path": path,
                    "error": error.kind().to_string(), "raw_os_error": error.raw_os_error()
                }),
            }
        }
        "net" => {
            let host = positional.get(1).cloned().unwrap_or_default();
            let port: u16 = positional
                .get(2)
                .and_then(|value| value.parse().ok())
                .unwrap_or(443);
            let timeout_ms: u64 = positional
                .get(3)
                .and_then(|value| value.parse().ok())
                .unwrap_or(3000);
            let address: Option<SocketAddr> = format!("{host}:{port}").parse().ok();
            match address {
                Some(address) => {
                    match TcpStream::connect_timeout(&address, Duration::from_millis(timeout_ms)) {
                        Ok(_) => json!({"ok": true, "mode": "net", "peer": address.to_string()}),
                        Err(error) => json!({
                            "ok": false, "mode": "net", "peer": address.to_string(),
                            "error": error.kind().to_string(), "raw_os_error": error.raw_os_error()
                        }),
                    }
                }
                None => json!({"ok": false, "mode": "net", "error": "BAD_ADDRESS"}),
            }
        }
        other => json!({"ok": false, "error": format!("unknown mode {other}")}),
    };

    let text = serde_json::to_string_pretty(&result).unwrap();
    if let Some(path) = out_path {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        fs::write(path, &text).unwrap();
    }
    println!("{text}");
}

#[cfg(windows)]
fn is_app_container() -> bool {
    use windows_sys::Win32::Security::{GetTokenInformation, TokenIsAppContainer, TOKEN_QUERY};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut is_app_container: u32 = 0;
        let mut returned: u32 = 0;
        let ok = GetTokenInformation(
            token,
            TokenIsAppContainer,
            &mut is_app_container as *mut u32 as *mut core::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
            &mut returned,
        );
        windows_sys::Win32::Foundation::CloseHandle(token);
        ok != 0 && is_app_container != 0
    }
}

#[cfg(not(windows))]
fn is_app_container() -> bool {
    false
}
