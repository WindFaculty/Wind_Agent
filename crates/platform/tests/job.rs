#![cfg(windows)]

use std::{thread, time::Duration};

use windagent_platform::job::{self, CommandSpec, Job, JobLimits};

fn sandbox_limits() -> JobLimits {
    JobLimits {
        kill_on_close: true,
        active_process_limit: Some(64),
        job_memory_limit_bytes: Some(4 * 1024 * 1024 * 1024),
        ui_restrictions: true,
    }
}

#[test]
fn job_accepts_process_memory_and_ui_limits() {
    let job = Job::create(sandbox_limits()).expect("create sandboxed job");
    assert_eq!(job.active_processes().expect("query"), 0);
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
