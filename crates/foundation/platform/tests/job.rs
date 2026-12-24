#![cfg(windows)]

use std::{ffi::OsString, io::Read, thread, time::Duration};

use windagent_platform::job::{self, CommandSpec, Job, JobLimits};

fn sandbox_limits() -> JobLimits {
    JobLimits {
        kill_on_close: true,
        active_process_limit: Some(64),
        job_memory_limit_bytes: Some(4 * 1024 * 1024 * 1024),
        ui_restrictions: true,
        ..JobLimits::default()
    }
}

#[test]
fn job_accepts_process_memory_and_ui_limits() {
    let job = Job::create(sandbox_limits()).expect("create sandboxed job");
    assert_eq!(job.active_processes().expect("query"), 0);
}

fn read_to_string(mut file: std::fs::File) -> String {
    let mut output = String::new();
    file.read_to_string(&mut output).expect("read pipe");
    output
}

#[test]
fn piped_spawn_captures_stdout_stderr_and_uses_the_given_environment() {
    let job = Job::create(sandbox_limits()).expect("create sandboxed job");
    let cmd = std::env::var_os("COMSPEC").unwrap_or_else(|| r"C:\Windows\System32\cmd.exe".into());
    let spec = CommandSpec::new(cmd).raw_args(
        r#"/d /s /c "echo out & echo err 1>&2 & if defined ONLY_VAR (echo VAR:%ONLY_VAR%) & if defined SystemRoot (echo SR-DEFINED) else (echo SR-UNDEFINED)""#,
    );
    let environment = [(OsString::from("ONLY_VAR"), OsString::from("visible-value"))];
    let mut child = job::spawn_in_job_piped(&spec, &job, Some(&environment)).expect("spawn piped");
    let stdout = read_to_string(child.take_stdout().expect("stdout"));
    let stderr = read_to_string(child.take_stderr().expect("stderr"));
    assert!(stdout.contains("out"), "{stdout}");
    assert!(stdout.contains("VAR:visible-value"), "{stdout}");
    assert!(stdout.contains("SR-UNDEFINED"), "{stdout}");
    assert!(stderr.contains("err"), "{stderr}");

    let mut exit = None;
    for _ in 0..200 {
        exit = child.try_wait().expect("try_wait");
        if exit.is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(exit, Some(0));
}

#[test]
fn piped_child_is_killed_with_the_job() {
    let job = Job::create(sandbox_limits()).expect("create sandboxed job");
    let cmd = std::env::var_os("COMSPEC").unwrap_or_else(|| r"C:\Windows\System32\cmd.exe".into());
    let spec = CommandSpec::new(cmd).raw_args(r#"/d /s /c "ping -n 30 127.0.0.1""#);
    let child = job::spawn_in_job_piped(&spec, &job, None).expect("spawn piped");
    assert!(job::is_process_alive(child.pid), "child did not start");
    job.terminate(1).expect("terminate job");
    for _ in 0..100 {
        if !job::is_process_alive(child.pid) {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !job::is_process_alive(child.pid),
        "piped child survived the job"
    );
}

#[test]
fn terminating_the_job_kills_the_command_and_its_children() {
    let job = Job::create(sandbox_limits()).expect("create sandboxed job");
    let cmd = std::env::var_os("COMSPEC").unwrap_or_else(|| r"C:\Windows\System32\cmd.exe".into());
    let pid = job::spawn_in_job(&CommandSpec::new(cmd).arg("ping -n 30 127.0.0.1"), &job)
        .expect("spawn cmd inside job");

    let mut active = 0;
    for _ in 0..100 {
        active = job.active_processes().expect("query");
        if active >= 2 {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        active >= 2,
        "expected cmd and its ping child to be in the job, saw {active}"
    );
    assert!(job::is_process_alive(pid));

    job.terminate(1).expect("terminate job");

    let mut emptied = false;
    for _ in 0..100 {
        if job.active_processes().expect("query") == 0 {
            emptied = true;
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        emptied,
        "job still reported active processes after termination"
    );
    assert!(!job::is_process_alive(pid), "cmd survived job termination");
}

fn sleeper() -> (CommandSpec, Vec<(OsString, OsString)>) {
    let root = std::env::var_os("SystemRoot").expect("SystemRoot");
    let ping = std::path::Path::new(&root).join(r"System32\PING.EXE");
    let spec = CommandSpec::new(ping).args(["-n", "60", "127.0.0.1"]);
    (spec, vec![("SystemRoot".into(), root)])
}

#[test]
fn a_process_started_outside_the_jobs_is_found_again_by_its_program() {
    let (spec, environment) = sleeper();
    let (process, _) = job::spawn_outside_jobs(&spec, &environment).expect("spawn");
    let found = job::SpawnedProcess::open(process.pid, &spec.program).expect("same program");
    assert_eq!(found.pid, process.pid);
    let other = std::path::Path::new(r"C:\other.exe");
    assert!(job::SpawnedProcess::open(process.pid, other).is_none());
    found.terminate(3).expect("terminate");
    assert_eq!(process.wait_timeout(5000).expect("wait"), Some(3));
    assert!(job::SpawnedProcess::open(process.pid, &spec.program).is_none());
}
