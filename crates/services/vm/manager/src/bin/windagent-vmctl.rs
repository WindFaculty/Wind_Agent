//! Harness CLI cho kiểm thử tay của `windagent-vm` (thay `vmctl` PoC):
//! `windagent-vmctl --data-root DIR --session ID <up|exec|status|stop|kill|delete|quota> [opts] [-- args...]`

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use windagent_vm::{ShareSpec, VmManager, VmRoot, VmSpec, saved::GUEST_WORK_TARGET};

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("windagent-vmctl: LỖI: {e}");
            ExitCode::from(1)
        }
    }
}

fn opt(args: &[String], key: &str) -> Option<String> {
    if let Some(i) = args.iter().position(|a| a == key)
        && let Some(v) = args.get(i + 1)
    {
        return Some(v.clone());
    }
    let prefix = format!("{key}=");
    args.iter()
        .find_map(|a| a.strip_prefix(&prefix))
        .map(str::to_string)
}

fn has_flag(args: &[String], key: &str) -> bool {
    args.iter().any(|a| a == key)
}

fn run() -> Result<u8, Box<dyn std::error::Error>> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let split = argv.iter().position(|a| a == "--").unwrap_or(argv.len());
    let (head, _tail) = argv.split_at(split);
    let guest_args: Vec<String> = if split < argv.len() {
        argv[split + 1..].to_vec()
    } else {
        Vec::new()
    };
    let cmd = head
        .iter()
        .find(|a| !a.starts_with('-'))
        .cloned()
        .unwrap_or_default();
    if cmd.is_empty() {
        return usage();
    }
    let data_root: PathBuf = opt(head, "--data-root")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("WINDAGENT_VM_DATA_ROOT").map(PathBuf::from))
        .ok_or("--data-root DIR (hoặc biến môi trường WINDAGENT_VM_DATA_ROOT) là bắt buộc")?;
    let session_id = opt(head, "--session").unwrap_or_else(|| "s1".to_string());
    let root = VmRoot::new(data_root);
    let manager = VmManager::new(root);
    let mut spec = VmSpec::default();
    if let Some(v) = opt(head, "--processors").and_then(|s| s.parse().ok()) {
        spec.processors = v;
    }
    if let Some(v) = opt(head, "--memory-mib").and_then(|s| s.parse().ok()) {
        spec.memory_mib = v;
    }
    if let Some(v) = opt(head, "--scratch-gib").and_then(|s| s.parse().ok()) {
        spec.scratch_gib = v;
    }
    if let Some(v) = opt(head, "--gateway-port").and_then(|s| s.parse().ok()) {
        spec.gateway_port = Some(v);
    }
    if let Some(v) = opt(head, "--proxy-port").and_then(|s| s.parse().ok()) {
        spec.proxy_port = Some(v);
    }
    if has_flag(head, "--root-workload") {
        spec.root_workload = true;
    }
    if let Some(p) = opt(head, "--network") {
        spec.network = windagent_vm::VmNetworkPreset::parse(&p)
            .ok_or_else(|| format!("--network phải là default|proxy_only|offline, được {p:?}"))?;
    }
    let paths = manager.paths(&session_id)?;
    let shares = vec![ShareSpec::new(paths.work_dir(), GUEST_WORK_TARGET)];
    match cmd.as_str() {
        "up" => {
            std::fs::create_dir_all(paths.work_dir())?;
            let st = manager.ensure_vm(&session_id, &spec, &shares)?;
            println!(
                "UP state={} pid={:?} preset={} root={}",
                st.state.as_str(),
                st.pid,
                st.preset.as_str(),
                st.root
            );
            Ok(0)
        }
        "exec" => {
            if guest_args.is_empty() {
                return Err("exec cần lệnh sau -- (ví dụ: exec -- id)".into());
            }
            let timeout_s: u64 = opt(head, "--timeout-secs")
                .and_then(|s| s.parse().ok())
                .unwrap_or(120);
            let cwd = opt(head, "--cwd").unwrap_or_else(|| "/tmp/work".to_string());
            let outcome = manager.exec(
                &session_id,
                &guest_args.join(" "),
                &cwd,
                Duration::from_secs(timeout_s.max(1)),
                &|| false,
            )?;
            use std::io::Write;
            std::io::stdout().write_all(&outcome.stdout)?;
            std::io::stderr().write_all(&outcome.stderr)?;
            eprintln!(
                "[vmctl] exit={:?} timed_out={} rejected={} elapsed_ms={}",
                outcome.exit_code,
                outcome.timed_out,
                outcome.rejected,
                outcome.duration.as_millis()
            );
            Ok(outcome.exit_code.unwrap_or(1).clamp(0, 255) as u8)
        }
        "status" => {
            let st = manager.status(&session_id)?;
            println!(
                "STATUS state={} pid={:?} cpu%={:?} ram={:?} work_bytes={:?} msg={:?}",
                st.state.as_str(),
                st.pid,
                st.cpu_percent,
                st.ram_bytes,
                st.work_used_bytes,
                st.message
            );
            Ok(if st.state == windagent_vm::VmState::Running {
                0
            } else {
                1
            })
        }
        "stop" => {
            let st = manager.stop(&session_id, Duration::from_secs(120))?;
            println!("STOPPED state={}", st.state.as_str());
            Ok(0)
        }
        "kill" => {
            let st = manager.kill(&session_id)?;
            println!("KILLED state={}", st.state.as_str());
            Ok(0)
        }
        "delete" => {
            let delete_data = has_flag(head, "--delete-data");
            let st = manager.delete(&session_id, delete_data)?;
            println!(
                "DELETED state={} delete_data={delete_data}",
                st.state.as_str()
            );
            Ok(0)
        }
        "quota" => {
            let max_mb: u64 = opt(head, "--max-mb")
                .and_then(|s| s.parse().ok())
                .ok_or("--max-mb N là bắt buộc")?;
            let used = windagent_vm::dir_size_bytes(&paths.work_dir());
            let decision = windagent_vm::quota_decision(used, max_mb * 1024 * 1024);
            println!(
                "QUOTA used_mb={:.1} decision={decision:?}",
                used as f64 / 1048576.0
            );
            if has_flag(head, "--watch") {
                match decision {
                    windagent_vm::QuotaDecision::Exceeded(_) => {
                        manager.kill(&session_id)?;
                        println!("QUOTA_KILLED");
                        return Ok(3);
                    }
                    _ => return Ok(0),
                }
            }
            Ok(0)
        }
        other => {
            eprintln!("lệnh không biết: {other}; dùng up|exec|status|stop|kill|delete|quota");
            Ok(2)
        }
    }
}

fn usage() -> Result<u8, Box<dyn std::error::Error>> {
    eprintln!(
        "cách dùng: windagent-vmctl --data-root DIR --session ID <up|exec|status|stop|kill|delete|quota> [tùy chọn] [-- lệnh guest...]"
    );
    Ok(2)
}
