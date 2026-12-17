//! `windagent-guestd` — daemon chạy trong guest microVM Linux.
//!
//! Đọc `WINDAGENT_GUESTD_ADDR`, `WINDAGENT_GUESTD_TOKEN`,
//! `WINDAGENT_GUESTD_SESSION` rồi nối TCP ngược về host, chạy mãi mãi.
//! Log ngắn gọn ra stderr (dịch vụ nền nvx giữ ring log 1 MiB).

fn main() {
    if std::env::args().skip(1).any(|a| a == "--version") {
        println!("windagent-guestd {}", env!("CARGO_PKG_VERSION"));
        return;
    }

    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    if raw_args.first().map(String::as_str) == Some("tunnel") {
        match windagent_guestd::tunnel::parse_args(&raw_args[1..]) {
            Ok(parsed) => {
                let token =
                    std::env::var(windagent_guestd::tunnel::DISPLAY_TOKEN_ENV).unwrap_or_default();
                if let Err(error) =
                    windagent_guestd::tunnel::run(&parsed.connect, &parsed.target, &token)
                {
                    eprintln!("windagent-guestd tunnel: {error}");
                    std::process::exit(1);
                }
            }
            Err(error) => {
                eprintln!("windagent-guestd tunnel: {error}");
                std::process::exit(2);
            }
        }
        return;
    }

    #[cfg(not(target_os = "linux"))]
    {
        eprintln!("windagent-guestd chỉ chạy trong guest Linux");
        std::process::exit(2);
    }

    #[cfg(target_os = "linux")]
    {
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;

        use windagent_guestd::backend::Backend;
        use windagent_guestd::conn::{ClientConfig, run_client};
        use windagent_guestd::core::Core;
        use windagent_guestd::linux::LinuxBackend;
        use windagent_guestd_proto::{ENV_ADDR, ENV_SESSION, ENV_TOKEN};

        let mut missing = Vec::new();
        let mut read_env = |name: &'static str| -> String {
            match std::env::var(name) {
                Ok(v) if !v.trim().is_empty() => v,
                _ => {
                    missing.push(name);
                    String::new()
                }
            }
        };
        let addr = read_env(ENV_ADDR);
        let token = read_env(ENV_TOKEN);
        let session_id = read_env(ENV_SESSION);
        if !missing.is_empty() {
            eprintln!(
                "windagent-guestd: thiếu biến môi trường bắt buộc: {}",
                missing.join(", ")
            );
            std::process::exit(2);
        }

        let config = ClientConfig::new(addr, token, session_id);
        let core = Arc::new(Core::new());
        let backend: Arc<dyn Backend> = Arc::new(LinuxBackend::new());
        let stop = Arc::new(AtomicBool::new(false));
        let code = run_client(&config, backend, core, stop);
        std::process::exit(code as i32);
    }
}
