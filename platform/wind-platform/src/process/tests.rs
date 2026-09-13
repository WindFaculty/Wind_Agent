//! Managed-process behavior: exit codes, output caps, timeouts, cancel and
//! the sanitized environment.

use crate::process::{
    sanitized_environment, ProcessManager, ProcessSandbox, ProcessSpec, ProcessState, StartObserver,
};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use wind_kernel::CancellationToken;

fn cmd(script: &str) -> ProcessSpec {
    ProcessSpec {
        executable: "cmd.exe".to_string(),
        args: vec!["/C".to_string(), script.to_string()],
        cwd: std::env::temp_dir(),
        env: sanitized_environment(&BTreeMap::new()),
        stdin: None,
        timeout_ms: Some(10_000),
        output_cap_bytes: Some(4_096),
        sandbox: ProcessSandbox::None,
    }
}

#[test]
fn exit_codes_are_captured() {
    let manager = ProcessManager::new("test");
    let cancel = CancellationToken::new();
    let ok = manager.run(&cmd("exit 0"), &cancel).unwrap();
    assert_eq!(ok.exit_code, Some(0));
    assert_eq!(ok.state, ProcessState::Exited);
    let failed = manager.run(&cmd("exit 7"), &cancel).unwrap();
    assert_eq!(failed.exit_code, Some(7));
    assert_eq!(failed.state, ProcessState::Exited);
}

#[test]
fn stdout_is_capped_and_flagged() {
    if !cfg!(windows) {
        return;
    }
    let manager = ProcessManager::new("test");
    let cancel = CancellationToken::new();
    let spec = ProcessSpec {
        output_cap_bytes: Some(1_024),
        ..cmd("for /L %i in (1,1,500) do @echo 0123456789012345678901234567890123456789")
    };
    let outcome = manager.run(&spec, &cancel).unwrap();
    assert!(outcome.stdout.truncated);
    assert!(outcome.stdout.text.len() <= 1_024 + 4);
    assert!(outcome.stdout.total_bytes > 1_024);
}

#[test]
fn timeout_and_cancel_terminate_the_tree() {
    if !cfg!(windows) {
        return;
    }
    let manager = ProcessManager::new("test");
    let cancel = CancellationToken::new();
    let spec = ProcessSpec {
        timeout_ms: Some(300),
        ..cmd("ping -n 30 127.0.0.1 >NUL")
    };
    let outcome = manager.run(&spec, &cancel).unwrap();
    assert_eq!(outcome.state, ProcessState::TimedOut);
    assert!(outcome.tree_terminated);

    // Cancellation from another thread.
    let manager = Arc::new(ProcessManager::new("test"));
    let token = CancellationToken::new();
    let runner = {
        let manager = Arc::clone(&manager);
        let token = token.clone();
        std::thread::spawn(move || {
            let spec = ProcessSpec {
                timeout_ms: Some(30_000),
                ..cmd("ping -n 30 127.0.0.1 >NUL")
            };
            manager.run(&spec, &token).unwrap()
        })
    };
    std::thread::sleep(Duration::from_millis(400));
    token.cancel();
    let outcome = runner.join().unwrap();
    assert_eq!(outcome.state, ProcessState::Cancelled);
    assert!(outcome.tree_terminated);
}

#[test]
fn stdin_is_delivered() {
    if !cfg!(windows) {
        return;
    }
    let manager = ProcessManager::new("test");
    let cancel = CancellationToken::new();
    let spec = ProcessSpec {
        stdin: Some(b"hello-stdin\r\n".to_vec()),
        ..cmd("more")
    };
    let outcome = manager.run(&spec, &cancel).unwrap();
    assert_eq!(outcome.exit_code, Some(0));
    assert!(outcome.stdout.text.contains("hello-stdin"));
}

#[test]
fn grandchild_tree_is_terminated_on_cancel() {
    if !cfg!(windows) {
        return;
    }
    let manager = Arc::new(ProcessManager::new("test"));
    let token = CancellationToken::new();
    let pid_slot: Arc<Mutex<Vec<u32>>> = Arc::new(Mutex::new(Vec::new()));
    let runner = {
        let manager = Arc::clone(&manager);
        let token = token.clone();
        let pid_slot = Arc::clone(&pid_slot);
        std::thread::spawn(move || {
            let spec = ProcessSpec {
                timeout_ms: Some(30_000),
                ..cmd("cmd /C ping -n 30 127.0.0.1 >NUL")
            };
            let started = {
                let pid_slot = Arc::clone(&pid_slot);
                Arc::new(move |_id: &str, pid: u32| {
                    if let Ok(mut slot) = pid_slot.lock() {
                        slot.push(pid);
                    }
                }) as StartObserver
            };
            manager.set_start_observer(Some(started));
            manager.run(&spec, &token).unwrap()
        })
    };
    std::thread::sleep(Duration::from_millis(800));
    token.cancel();
    let outcome = runner.join().unwrap();
    assert_eq!(outcome.state, ProcessState::Cancelled);
    let pid = pid_slot.lock().unwrap()[0];
    // Give the job kill a moment, then confirm the root pid is gone.
    std::thread::sleep(Duration::from_millis(200));
    assert!(!process_alive(pid), "owned process must not survive cancel");
}

#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code: u32 = 0;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok != 0 && code == 259
    }
}

#[test]
fn sanitized_environment_drops_secrets() {
    let mut overrides = BTreeMap::new();
    overrides.insert("WIND_TEST".to_string(), "1".to_string());
    let env = sanitized_environment(&overrides);
    assert_eq!(env.get("WIND_TEST").map(String::as_str), Some("1"));
    assert!(!env.contains_key("OPENAI_API_KEY"));
    assert!(!env.contains_key("ANTHROPIC_API_KEY"));
}

#[test]
fn sanitized_environment_keeps_toolchain_discovery_locations() {
    let env = sanitized_environment(&BTreeMap::new());
    // `ProgramData` is required for rustc to find the MSVC linker on
    // Windows; dropping it makes rustc fall back to whatever `link.exe`
    // happens to be first on PATH (for example Cygwin's GNU link).
    if let Ok(program_data) = std::env::var("ProgramData") {
        assert!(
            env.iter()
                .any(|(key, value)| key.eq_ignore_ascii_case("ProgramData")
                    && *value == program_data),
            "ProgramData must survive environment sanitization"
        );
    }
}
