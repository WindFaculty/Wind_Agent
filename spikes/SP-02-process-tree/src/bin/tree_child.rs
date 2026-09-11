use std::env;
use std::process::Command;
use std::time::Duration;

fn main() {
    let args: Vec<String> = env::args().collect();
    let depth: u32 = args
        .get(1)
        .and_then(|value| value.parse().ok())
        .unwrap_or(1);
    let role = args.get(2).cloned().unwrap_or_else(|| "child".to_string());

    println!(
        "NODE pid={} parent={} role={} depth={}",
        std::process::id(),
        parent_pid(),
        role,
        depth
    );

    if depth > 0 {
        let exe = env::current_exe().unwrap();
        let mut child = Command::new(exe)
            .arg((depth - 1).to_string())
            .arg(format!("{role}-{}", depth))
            .spawn()
            .expect("spawn child");
        std::thread::sleep(Duration::from_millis(300));
        let _ = child.wait();
    } else {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

#[cfg(windows)]
fn parent_pid() -> u32 {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot.is_null() {
            return 0;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let self_pid = std::process::id();
        if Process32FirstW(snapshot, &mut entry) != 0 {
            loop {
                if entry.th32ProcessID == self_pid {
                    let parent = entry.th32ParentProcessID;
                    windows_sys::Win32::Foundation::CloseHandle(snapshot);
                    return parent;
                }
                if Process32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }
        windows_sys::Win32::Foundation::CloseHandle(snapshot);
        self_pid
    }
}

#[cfg(not(windows))]
fn parent_pid() -> u32 {
    std::process::id()
}
