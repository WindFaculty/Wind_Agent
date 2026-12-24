use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use tempfile::tempdir;
use windagent_session_store::read_log;

#[test]
fn a_process_killed_mid_append_leaves_only_complete_batches() {
    let dir = tempdir().unwrap();
    let log = dir.path().join("crash.jsonl");
    let ready = dir.path().join("ready");

    let mut child = Command::new(env!("CARGO_BIN_EXE_crash_writer"))
        .arg(&log)
        .arg("3")
        .arg("4")
        .arg(&ready)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn crash writer");

    let deadline = Instant::now() + Duration::from_secs(20);
    while !ready.exists() {
        if let Some(status) = child.try_wait().unwrap() {
            panic!("crash writer exited before it was killed: {status}");
        }
        assert!(
            Instant::now() < deadline,
            "crash writer did not become ready"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    child.kill().unwrap();
    child.wait().unwrap();

    let read = read_log(&log).unwrap();
    assert_eq!(read.events.len(), 12);
    assert_eq!(read.events.last().unwrap().seq, 12);
    assert_eq!(read.discarded_lines, 4);
    assert!(
        read.warning.is_none(),
        "a torn tail is a crash, not corruption: {:?}",
        read.warning
    );
}
