#[allow(dead_code)]
#[path = "../src/sidecar.rs"]
mod sidecar;

#[path = "../src/probe.rs"]
mod probe;

use probe::RuntimeProbe;
use std::{
    fs,
    io::{self, Read, Write},
    time::{Duration, Instant},
};
use uuid::Uuid;
use windagent_protocol::{
    ErrorCode, Handshake, JSON_RPC, MAX_FRAME_BYTES, Method, PROBE_VERSION, PROTOCOL_VERSION,
    ProbeHealth, ProbeStatus, Request, Response,
};

fn main() {
    let executable = std::env::current_exe().unwrap();
    if let Some(mode) = executable
        .file_stem()
        .unwrap()
        .to_str()
        .unwrap()
        .strip_prefix("fixture-")
    {
        run_fixture(mode);
        return;
    }
    // cargo-nextest asks every test binary which tests it holds.
    if std::env::args().any(|arg| arg == "--list") {
        if !std::env::args().any(|arg| arg == "--ignored") {
            println!("probe_faults: test");
        }
        return;
    }
    tauri::async_runtime::block_on(async {
        let directory = std::env::temp_dir().join(format!("windagent-g0-{}", Uuid::new_v4()));
        fs::create_dir(&directory).unwrap();
        for (mode, expected) in [
            ("missing", Some(ErrorCode::ProbeMissing)),
            ("timeout", Some(ErrorCode::ProbeTimeout)),
            ("malformed", Some(ErrorCode::InvalidResponse)),
            ("oversized", Some(ErrorCode::InvalidResponse)),
            ("mismatched-id", Some(ErrorCode::InvalidResponse)),
            ("version", Some(ErrorCode::VersionMismatch)),
            ("disconnected", Some(ErrorCode::ProbeDisconnected)),
            ("healthy", None),
        ] {
            let binary = directory.join(format!("fixture-{mode}.exe"));
            if mode != "missing" {
                fs::copy(&executable, &binary).unwrap();
            }
            let probe = RuntimeProbe::new(binary, Duration::from_secs(2));
            let start = Instant::now();
            let health = probe.health().await;
            assert!(
                start.elapsed() < Duration::from_secs(4),
                "{mode} exceeded deadline"
            );
            assert_eq!(health.error_code, expected, "{mode}");
            assert!(health.correlation_id.is_some());
            if expected.is_some() {
                assert_eq!(health.status, ProbeStatus::Degraded);
                assert!(health.probe_version.is_none());
                assert!(health.handshake_ms.is_none());
            } else {
                assert_eq!(health.status, ProbeStatus::Ready);
                assert_eq!(health.probe_version.as_deref(), Some(PROBE_VERSION));
                assert!(health.handshake_ms.is_some());
                probe.stop().await;
            }
            println!("PASS {mode} ({:?})", start.elapsed());
        }
        // Windows can take a moment to release the exited fixture's image file.
        for _ in 0..20 {
            if fs::remove_dir_all(&directory).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("fixture directory was still in use");
    });
}

fn run_fixture(mode: &str) {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    loop {
        let mut length = [0; 4];
        if input.read_exact(&mut length).is_err() {
            return;
        }
        let mut bytes = vec![0; u32::from_le_bytes(length) as usize];
        input.read_exact(&mut bytes).unwrap();
        let request: Request = serde_json::from_slice(&bytes).unwrap();
        let bytes = match mode {
            "timeout" => {
                std::thread::sleep(Duration::from_secs(15));
                return;
            }
            "disconnected" => return,
            "malformed" => b"{".to_vec(),
            "oversized" => {
                output
                    .write_all(&(MAX_FRAME_BYTES as u32 + 1).to_le_bytes())
                    .unwrap();
                output.flush().unwrap();
                return;
            }
            _ => {
                let result = match request.method {
                    Method::Handshake => serde_json::to_value(Handshake {
                        protocol_version: if mode == "version" {
                            2
                        } else {
                            PROTOCOL_VERSION
                        },
                        probe_version: PROBE_VERSION.into(),
                        capabilities: None,
                        negotiated_max_frame_bytes: None,
                        recovered_interrupted_tasks: None,
                    })
                    .unwrap(),
                    method => serde_json::to_value(ProbeHealth {
                        status: if method == Method::Shutdown {
                            ProbeStatus::Stopped
                        } else {
                            ProbeStatus::Ready
                        },
                    })
                    .unwrap(),
                };
                serde_json::to_vec(&Response {
                    jsonrpc: JSON_RPC.into(),
                    id: if mode == "mismatched-id" {
                        request.id + 1
                    } else {
                        request.id
                    },
                    result,
                })
                .unwrap()
            }
        };
        output
            .write_all(&(bytes.len() as u32).to_le_bytes())
            .unwrap();
        output.write_all(&bytes).unwrap();
        output.flush().unwrap();
        if request.method == Method::Shutdown {
            return;
        }
    }
}
