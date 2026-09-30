//! P0.4: how fast can a cross-process cancel actually reach a running turn?
//!
//! The gate for P2.1 is a *measured* grace constant, not a chosen one, so this
//! measures the two costs a cancel channel can have on a real Windows box:
//!
//! 1. **Steady state** — one connection, N round-trips. This is the floor for a
//!    long-lived cancel channel: the run process holds the connection open and a
//!    cancel is one `send` away.
//! 2. **Cold** — a fresh connection per cancel, connect included. This is what
//!    a CLI pays if `wind cancel` opens its own pipe each time.
//!
//! Both are measured on the named pipe this repo already ships, with the same
//! DACL and framing the control surface uses, because a number from a loopback
//! TCP socket would say nothing about the transport the runtime actually has.
//!
//! There is deliberately **no assertion on the timing**. A latency gate is a
//! flake generator on a shared CI box, and the value of this test is the
//! distribution it prints, which is what the grace constant is derived from by
//! hand. Run with `--nocapture`.
#![cfg(windows)]

use std::time::{Duration, Instant};

use wind_platform::ipc::{
    control_pipe_name, NamedPipeClient, NamedPipeListener, PeerPolicy, PipeOptions,
};

/// Enough samples for a p95 that is not just the third-worst of three. The
/// steady-state loop is microseconds per iteration, so this costs milliseconds.
const STEADY_ITERATIONS: usize = 500;
/// Connections are milliseconds each, so this one is deliberately small.
const COLD_ITERATIONS: usize = 40;

/// A pipe name nothing else can collide with: the pid separates two test
/// binaries running at once, the label separates the tests inside one.
fn channel(label: &str) -> String {
    format!("p04-{label}-{}", std::process::id())
}

fn options() -> PipeOptions {
    PipeOptions::default().with_client_timeout(Duration::from_secs(5))
}

/// Percentiles, in the order the grace constant is read off them.
///
/// `nearest-rank` on a sorted copy: no interpolation, so every reported figure
/// is a measurement that actually happened.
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
        samples.last().copied().expect("a non-empty run"),
        total / samples.len() as u32,
    );
}

/// The cost a long-lived channel pays per cancel.
#[test]
fn steady_state_roundtrip_is_the_floor_for_a_cancel_channel() {
    let name = channel("steady");
    let listener = NamedPipeListener::bind(&name, options()).expect("bind");
    let server = std::thread::spawn(move || {
        let mut connection = listener
            .accept(&PeerPolicy::current_user_only())
            .expect("accept");
        // Echo until the client hangs up. `recv` returning `None` or an error is
        // the loop's exit condition, not a failure: the client closing the pipe
        // is how this ends.
        while let Ok(Some(_)) = connection.recv() {
            if connection.send(b"ack").is_err() {
                break;
            }
        }
    });

    let mut client = NamedPipeClient::connect(&name, &options()).expect("connect");
    let mut samples = Vec::with_capacity(STEADY_ITERATIONS);
    for index in 0..STEADY_ITERATIONS {
        let payload = format!("cancel:{index}");
        let started = Instant::now();
        client.send(payload.as_bytes()).expect("send");
        let ack = client.recv().expect("recv").expect("a frame");
        samples.push(started.elapsed());
        assert_eq!(ack, b"ack", "the echo must come back intact");
    }
    report("steady-state roundtrip", samples);
    drop(client);
    let _ = server.join();
}

/// The cost `wind cancel` pays when it opens its own connection per command.
///
/// The listener is parked in `accept` *before* each client connects, so the
/// listener is genuinely available and this measures the transport rather than
/// the harness's scheduling. It is also what makes the number interpretable:
/// unsynchronised, this same loop came out bimodal (p50 41 µs, p95 10.3 ms)
/// because a connection was sometimes already up. Synchronised it is flat at
/// ~10.5 ms across every percentile — a *fixed* cost, not contention.
///
/// That floor is `NamedPipeClient::connect` backing off on
/// `ERROR_FILE_NOT_FOUND` with `sleep(10ms)` (`ipc/pipe.rs:474-479`) before
/// retrying. Every one-shot control command pays it, and it sits three orders of
/// magnitude above the steady-state round-trip the sibling test prints. Note
/// which of the two numbers to trust: the cold one is flat to a few hundred
/// microseconds across runs because it is a `sleep`, while the steady-state p50
/// is a measurement of real work and has moved between 8.7 µs and 16.4 µs on
/// this machine across consecutive runs. The connection setup, not the pipe, is
/// what a cold cancel costs.
#[test]
fn cold_connect_roundtrip_is_what_a_one_shot_cli_pays() {
    let name = channel("cold");
    let listener = NamedPipeListener::bind(&name, options()).expect("bind");
    // One token per iteration: the client takes one, the server returns it from
    // inside `accept`, which only completes once the client has connected.
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<()>();
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        for _ in 0..COLD_ITERATIONS {
            ready_rx.recv().expect("client asked for a connection");
            let Ok(mut connection) = listener.accept(&PeerPolicy::current_user_only()) else {
                return;
            };
            // One request per connection, which is the whole shape of this cost.
            if connection.recv().is_err() || connection.send(b"ack").is_err() {
                return;
            }
            done_tx.send(()).expect("client collected its sample");
        }
    });

    let mut samples = Vec::with_capacity(COLD_ITERATIONS);
    for _ in 0..COLD_ITERATIONS {
        ready_tx.send(()).expect("server is listening");
        let started = Instant::now();
        let mut client = NamedPipeClient::connect(&name, &options()).expect("connect");
        client.send(b"cancel").expect("send");
        let ack = client.recv().expect("recv").expect("a frame");
        samples.push(started.elapsed());
        assert_eq!(ack, b"ack");
        done_rx.recv().expect("server finished this connection");
    }
    report("cold connect+roundtrip", samples);
    let _ = server.join();
}

/// Names the surface these numbers describe, so the report cannot be read as a
/// claim about some other channel.
#[test]
fn the_measured_channel_is_the_control_surface() {
    assert_eq!(control_pipe_name("abc"), r"\\.\pipe\wind-agent-abc");
    println!("measured transport: {}", control_pipe_name("<run-id>"));
}
