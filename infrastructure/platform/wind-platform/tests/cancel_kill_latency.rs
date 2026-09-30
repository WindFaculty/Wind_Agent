//! P0.4c: how long does cancelling an owned process take to actually stop it?
//!
//! This is the other half of the number P2.1b's grace constant has to cover.
//! P0.4b measured the *model* side — how long an in-flight turn takes to unwind
//! once the flag is up. The turn's other way of occupying a thread is a tool
//! call, and a tool call is an owned child process. If a cancel does not stop
//! `cargo test`, the turn is not stopping at all, and no grace constant on the
//! model side fixes that.
//!
//! The bound under test already exists in the code and is currently a guess:
//!
//! ```text
//! infrastructure/platform/wind-platform/src/os/windows/launcher.rs:159
//!     let cleanup_deadline = Instant::now() + Duration::from_secs(5);
//! ```
//!
//! with `// Wait for the tree to actually stop (bounded)` above it. Five seconds
//! is a *safety* bound, not a measurement — it was chosen so a stubborn process
//! cannot hang the runtime, and it is the number P2.1b is supposed to replace
//! with something read off a measurement. This file is that measurement.
//!
//! One span is measured, because it is the one a grace constant has to cover:
//! *dead* — `token.cancel()` to `run` returning with the tree confirmed gone.
//!
//! The other half of the story is **not measured, deliberately**. *notice* — the
//! flag going up to `TerminateJobObject` being called — happens entirely inside
//! `os/windows/launcher.rs`, and nothing outside that file can observe it: the
//! cleanup path installs no observer (`set_start_observer` fires at spawn,
//! `process/managed.rs:70-71`), and the nearest signal visible from out here is
//! the process actually dying, which is *dead* again. So *notice* is *derived*
//! by reading the poll constant, not measured, and the two must not be added
//! together off these numbers — *dead* already contains it. What the derivation
//! gives: the flag is read only at the top of the wait loop
//! (`launcher.rs:129`), after a `WaitForSingleObject(self.process, 50)` at
//! `launcher.rs:137`, so *notice* is bounded by 50 ms and averages half of it
//! unless the phase is jittered. On top of that, *dead* adds the kernel's
//! job-termination time and the cleanup loop's own 50 ms poll at
//! `launcher.rs:161`.
//!
//! As in P0.4b there is deliberately **no assertion on the distribution** — a
//! latency gate is a flake generator on a shared CI box, and the value of this
//! test is the numbers it prints. The assertion is that the tree really died
//! and that it died inside the current bound, which is the thing that would
//! break if the kill path regressed.
//!
//! Run with `--nocapture --test-threads=1`.

#![cfg(windows)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use wind_kernel::CancellationToken;
use wind_platform::process::{
    sanitized_environment, ProcessManager, ProcessSandbox, ProcessSpec, ProcessState, StartObserver,
};

/// Enough that p95 is more than the worst of three. Every sample is a local
/// `ping`, so the whole run costs about a second.
const SAMPLES: usize = 20;
/// The bound the code actually uses today (`launcher.rs:159`). A sample that
/// reaches it means the cleanup loop gave up, which is a real failure and not a
/// slow machine — hence the same number, rather than a looser one.
const CURRENT_CLEANUP_BOUND: Duration = Duration::from_secs(5);

/// How long the child is allowed to live. Far longer than any sample takes, so
/// a kill is never confused with a process that finished on its own.
const CHILD_LIFETIME_MS: u64 = 30_000;

/// `ping -n <n>` against the loopback: a real console process that stays alive
/// for ~1 s per iteration and produces no output, so the measurement is not
/// racing an output cap. `cmd /C` around it makes it a *grandchild*, so the
/// kill has to go through the Job Object rather than killing one pid.
fn spec() -> ProcessSpec {
    ProcessSpec {
        executable: "cmd.exe".to_string(),
        args: vec![
            "/C".to_string(),
            format!("ping -n {} 127.0.0.1 >NUL", CHILD_LIFETIME_MS / 1_000 + 10),
        ],
        cwd: std::env::temp_dir(),
        env: sanitized_environment(&BTreeMap::new()),
        stdin: None,
        timeout_ms: Some(CHILD_LIFETIME_MS),
        output_cap_bytes: Some(4_096),
        sandbox: ProcessSandbox::None,
    }
}

/// One sample: spawn the child, let it settle, cancel from another thread, and
/// time the *dead* span. Only one span exists here — see the module doc for why
/// the *notice* half is derived rather than measured.
///
/// The cancel is issued from a second thread because that is the only shape the
/// runtime ever sees — `ExecutionCancels::signal` and the runner polling the
/// durable flag are both on a different thread from the one blocked in
/// `wait`. Cancelling from the waiting thread would measure nothing.
fn sample(index: usize) -> Duration {
    let manager = Arc::new(ProcessManager::new(format!("p04c_{index}")));
    let token = CancellationToken::new();
    let pids: Arc<Mutex<Vec<u32>>> = Arc::new(Mutex::new(Vec::new()));

    let runner = {
        let manager = Arc::clone(&manager);
        let token = token.clone();
        let pids = Arc::clone(&pids);
        std::thread::spawn(move || {
            let observer = {
                let pids = Arc::clone(&pids);
                Arc::new(move |_id: &str, pid: u32| {
                    if let Ok(mut slot) = pids.lock() {
                        slot.push(pid);
                    }
                }) as StartObserver
            };
            manager.set_start_observer(Some(observer));
            manager.run(&spec(), &token).unwrap()
        })
    };

    // Let the child actually exist. The observer fires after `spawn` returns,
    // so waiting on the pid is a real "the process is running" signal rather
    // than a sleep that is too short on a loaded box.
    let deadline = Instant::now() + Duration::from_secs(5);
    while pids.lock().map(|slot| slot.is_empty()).unwrap_or(true) {
        assert!(Instant::now() < deadline, "the child never started");
        std::thread::sleep(Duration::from_millis(5));
    }
    // And let it get far enough in that a kill is meaningful.
    std::thread::sleep(Duration::from_millis(100));
    // Then jitter where inside the 50 ms poll cycle the cancel lands.
    //
    // This is not decoration. The waiter only reads the flag at the top of its
    // loop (`launcher.rs:129`), after a `WaitForSingleObject(..., 50)` at
    // `launcher.rs:137`, so the notice cost is exactly "time until the current
    // 50 ms wait expires". The spawn + observer + settle path takes a near
    // constant ~30 ms, which parks every sample at the *same* phase — the first
    // run of this file reported p50 19.12 ms with max 21.69 ms over 20 samples,
    // which is impossible for a quantity that can reach 50 ms, and was the
    // measurement lying rather than the code being fast. Spreading the cancel
    // over more than one full cycle is what turns a phase into a distribution.
    // 3 ms apart over 20 samples spans 0..57 ms: past the 50 ms cycle, and fine
    // enough to show its shape.
    std::thread::sleep(Duration::from_millis((index as u64) * 3));

    let issued = Instant::now();
    token.cancel();
    let outcome = runner.join().expect("the runner joins");
    let dead = Instant::now();

    assert_eq!(
        outcome.state,
        ProcessState::Cancelled,
        "a cancel inside the timeout must report Cancelled"
    );
    assert!(
        outcome.tree_terminated,
        "the job kill must complete inside its own bound, not be abandoned"
    );
    let pid = pids.lock().expect("pid lock")[0];
    assert!(
        !process_alive(pid),
        "the root process must not survive a cancel that reported success"
    );
    assert!(dead.duration_since(issued) < CURRENT_CLEANUP_BOUND);
    dead.duration_since(issued)
}

/// Percentiles in nearest-rank order, so every reported figure is a sample that
/// actually happened rather than an interpolation between two.
fn report(label: &str, mut samples: Vec<Duration>) {
    samples.sort_unstable();
    let at = |q: f64| -> Duration {
        let rank = (q * samples.len() as f64).ceil() as usize;
        samples[rank.saturating_sub(1).min(samples.len() - 1)]
    };
    let total: Duration = samples.iter().sum();
    println!(
        "{label}: n={} p50={:?} p95={:?} p99={:?} max={:?} mean={:?}",
        samples.len(),
        at(0.50),
        at(0.95),
        at(0.99),
        samples.last().copied().expect("samples exist"),
        total / samples.len() as u32,
    );
}

#[test]
fn p04c_cancel_kill_latency_is_measured_end_to_end() {
    let mut dead = Vec::new();
    for index in 0..SAMPLES {
        dead.push(sample(index));
    }
    report("process tree dead (cancel -> run returns)", dead);
}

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
        // 259 is STILL_ACTIVE; anything else means the process has exited.
        ok != 0 && code == 259
    }
}
