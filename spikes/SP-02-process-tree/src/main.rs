use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::json;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, STILL_ACTIVE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
    TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, SetInformationJobObject, TerminateJobObject,
    JobObjectExtendedLimitInformation, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, GetExitCodeProcess, OpenProcess, ResumeThread, CREATE_NO_WINDOW,
    CREATE_SUSPENDED, PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, STARTUPINFOW,
};

struct Check {
    id: &'static str,
    name: &'static str,
    passed: bool,
    detail: String,
    measurement: serde_json::Value,
}

struct ProcessEntry {
    pid: u32,
    parent_pid: u32,
    name: String,
}

fn main() {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let root = std::env::temp_dir().join(format!("windagent-sp02-{}-{}", std::process::id(), stamp));
    fs::create_dir_all(&root).unwrap();
    println!("SP-02 process tree spike");
    println!("root = {}", root.display());

    let mut checks = Vec::new();
    checks.push(check_job_terminate());
    checks.push(check_kill_on_close_host_crash());
    checks.push(check_two_runs_isolated());
    checks.push(check_timeout_kill());
    checks.push(check_no_survivors());

    let passed = checks.iter().filter(|check| check.passed).count();
    let total = checks.len();
    println!("\n== RESULT {passed}/{total} passed ==");
    for check in &checks {
        println!(
            "[{}] {} — {}",
            if check.passed { "PASS" } else { "FAIL" },
            check.id,
            check.detail
        );
    }

    let report = json!({
        "spike": "SP-02",
        "timestamp_unix": stamp,
        "host": "Windows 11 25H2 10.0.26200, non-admin",
        "checks": checks.iter().map(|check| json!({
            "id": check.id, "name": check.name, "passed": check.passed,
            "detail": check.detail, "measurement": check.measurement,
        })).collect::<Vec<_>>(),
        "passed": passed,
        "total": total,
    });
    let evidence_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("evidence");
    fs::create_dir_all(&evidence_dir).unwrap();
    let out = evidence_dir.join("run.json");
    fs::write(&out, serde_json::to_string_pretty(&report).unwrap()).unwrap();
    println!("\nevidence: {}", out.display());
    if passed != total {
        std::process::exit(1);
    }
}

fn child_exe() -> PathBuf {
    std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .join("sp02-tree-child.exe")
}

unsafe fn create_job() -> HANDLE {
    let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
    assert!(!job.is_null(), "CreateJobObjectW failed");
    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let ok = SetInformationJobObject(
        job,
        JobObjectExtendedLimitInformation,
        &info as *const _ as *const core::ffi::c_void,
        std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
    );
    assert!(ok != 0, "SetInformationJobObject failed");
    job
}

unsafe fn spawn_suspended(job: HANDLE, depth: u32) -> (HANDLE, u32) {
    let exe = child_exe();
    let command = format!("\"{}\" {}", exe.display(), depth);
    let mut command_buffer: Vec<u16> = command.encode_utf16().chain(std::iter::once(0)).collect();
    let application: Vec<u16> = exe
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    let mut startup: STARTUPINFOW = std::mem::zeroed();
    startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    let mut process_info: PROCESS_INFORMATION = std::mem::zeroed();

    let ok = CreateProcessW(
        application.as_ptr(),
        command_buffer.as_mut_ptr(),
        std::ptr::null(),
        std::ptr::null(),
        1,
        CREATE_SUSPENDED | CREATE_NO_WINDOW,
        std::ptr::null(),
        std::ptr::null(),
        &startup,
        &mut process_info,
    );
    assert!(ok != 0, "CreateProcessW failed");
    let assigned = AssignProcessToJobObject(job, process_info.hProcess);
    assert!(assigned != 0, "AssignProcessToJobObject failed");
    ResumeThread(process_info.hThread);
    CloseHandle(process_info.hThread);
    (process_info.hProcess, process_info.dwProcessId)
}

unsafe fn terminate_job(job: HANDLE) {
    TerminateJobObject(job, 1);
}

fn snapshot_processes() -> Vec<ProcessEntry> {
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot.is_null() {
            return Vec::new();
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut processes = Vec::new();
        if Process32FirstW(snapshot, &mut entry) != 0 {
            loop {
                let name_end = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..name_end]);
                processes.push(ProcessEntry {
                    pid: entry.th32ProcessID,
                    parent_pid: entry.th32ParentProcessID,
                    name,
                });
                if Process32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snapshot);
        processes
    }
}

fn descendants(root_pid: u32, processes: &[ProcessEntry]) -> Vec<u32> {
    let mut result = vec![root_pid];
    let mut index = 0;
    while index < result.len() {
        let parent = result[index];
        for process in processes {
            if process.parent_pid == parent && !result.contains(&process.pid) {
                result.push(process.pid);
            }
        }
        index += 1;
    }
    result
}

fn is_alive(pid: u32) -> bool {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok != 0 && code == STILL_ACTIVE as u32
    }
}

fn wait_for_descendants(root_pid: u32, minimum: usize, timeout: Duration) -> Vec<u32> {
    let start = Instant::now();
    loop {
        let processes = snapshot_processes();
        let tree = descendants(root_pid, &processes);
        if tree.len() >= minimum + 1 || start.elapsed() > timeout {
            return tree;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}

fn wait_until_dead(pids: &[u32], timeout: Duration) -> (bool, u64) {
    let start = Instant::now();
    loop {
        let alive: Vec<u32> = pids.iter().copied().filter(|pid| is_alive(*pid)).collect();
        if alive.is_empty() {
            return (true, start.elapsed().as_millis() as u64);
        }
        if start.elapsed() > timeout {
            return (false, start.elapsed().as_millis() as u64);
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn check_job_terminate() -> Check {
    unsafe {
        let job = create_job();
        let (process, pid) = spawn_suspended(job, 3);
        let tree = wait_for_descendants(pid, 3, Duration::from_secs(10));
        terminate_job(job);
        let (all_dead, elapsed_ms) = wait_until_dead(&tree, Duration::from_secs(5));
        CloseHandle(process);
        CloseHandle(job);
        let passed = tree.len() >= 4 && all_dead && elapsed_ms <= 5000;
        Check {
            id: "T1_JOB_TERMINATE",
            name: "TerminateJobObject dừng toàn bộ cây (con/cháu/chắt)",
            passed,
            detail: format!("tree_size={} all_dead={all_dead} cleanup_ms={elapsed_ms}", tree.len()),
            measurement: json!({"pids": tree, "tree_size": tree.len(), "all_dead": all_dead, "cleanup_ms": elapsed_ms}),
        }
    }
}

fn check_kill_on_close_host_crash() -> Check {
    unsafe {
        let job = create_job();
        let (process, pid) = spawn_suspended(job, 3);
        let tree = wait_for_descendants(pid, 3, Duration::from_secs(10));
        CloseHandle(job);
        let (all_dead, elapsed_ms) = wait_until_dead(&tree, Duration::from_secs(5));
        CloseHandle(process);
        let passed = tree.len() >= 4 && all_dead && elapsed_ms <= 5000;
        Check {
            id: "T2_KILL_ON_JOB_CLOSE",
            name: "Đóng handle job (mô phỏng host crash) tự dừng cây nhờ KILL_ON_JOB_CLOSE",
            passed,
            detail: format!("tree_size={} all_dead={all_dead} cleanup_ms={elapsed_ms}", tree.len()),
            measurement: json!({"pids": tree, "tree_size": tree.len(), "all_dead": all_dead, "cleanup_ms": elapsed_ms}),
        }
    }
}

fn check_two_runs_isolated() -> Check {
    unsafe {
        let job_a = create_job();
        let job_b = create_job();
        let (process_a, pid_a) = spawn_suspended(job_a, 2);
        let (process_b, pid_b) = spawn_suspended(job_b, 2);
        let tree_a = wait_for_descendants(pid_a, 2, Duration::from_secs(10));
        let tree_b = wait_for_descendants(pid_b, 2, Duration::from_secs(10));

        terminate_job(job_a);
        let (a_dead, _) = wait_until_dead(&tree_a, Duration::from_secs(5));
        let b_alive_before = tree_b.iter().filter(|pid| is_alive(**pid)).count();

        terminate_job(job_b);
        let (b_dead, _) = wait_until_dead(&tree_b, Duration::from_secs(5));
        CloseHandle(process_a);
        CloseHandle(process_b);
        CloseHandle(job_a);
        CloseHandle(job_b);

        let passed = tree_a.len() >= 3 && tree_b.len() >= 3 && a_dead && b_alive_before >= 1 && b_dead;
        Check {
            id: "T3_TWO_RUNS_ISOLATED",
            name: "Hai run hai job độc lập: hủy run A không ảnh hưởng run B",
            passed,
            detail: format!(
                "tree_a={} tree_b={} a_dead={a_dead} b_alive_after_a_kill={b_alive_before} b_dead={b_dead}",
                tree_a.len(),
                tree_b.len()
            ),
            measurement: json!({
                "tree_a": tree_a, "tree_b": tree_b, "a_dead": a_dead,
                "b_alive_after_a_kill": b_alive_before, "b_dead": b_dead
            }),
        }
    }
}

fn check_timeout_kill() -> Check {
    unsafe {
        let job = create_job();
        let (process, pid) = spawn_suspended(job, 3);
        let tree = wait_for_descendants(pid, 3, Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(1500));
        let before = tree.iter().filter(|pid| is_alive(**pid)).count();
        let start = Instant::now();
        terminate_job(job);
        let (all_dead, _) = wait_until_dead(&tree, Duration::from_secs(5));
        let elapsed_ms = start.elapsed().as_millis() as u64;
        CloseHandle(process);
        CloseHandle(job);
        let passed = before == tree.len() && all_dead && elapsed_ms <= 5000;
        Check {
            id: "T4_TIMEOUT_KILL",
            name: "Sau timeout, kill run dừng cây trong SLA 5 giây",
            passed,
            detail: format!(
                "tree_size={} alive_before_kill={before} all_dead={all_dead} kill_ms={elapsed_ms}",
                tree.len()
            ),
            measurement: json!({
                "tree_size": tree.len(), "alive_before_kill": before,
                "all_dead": all_dead, "kill_ms": elapsed_ms
            }),
        }
    }
}

fn check_no_survivors() -> Check {
    std::thread::sleep(Duration::from_millis(500));
    let processes = snapshot_processes();
    let survivors: Vec<u32> = processes
        .iter()
        .filter(|process| process.name.eq_ignore_ascii_case("sp02-tree-child.exe"))
        .map(|process| process.pid)
        .collect();
    let passed = survivors.is_empty();
    Check {
        id: "T5_NO_SURVIVORS",
        name: "Không còn process tree-child nào sống sau các case",
        passed,
        detail: format!("survivors={survivors:?}"),
        measurement: json!({"survivors": survivors}),
    }
}
