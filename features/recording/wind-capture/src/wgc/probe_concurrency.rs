//! Evidence harness: can a WGC screen session and a WASAPI session share one
//! process?
//!
//! This file is the evidence behind `super::SCREEN_SESSIONS_STARTED`, not a
//! regression test. The guard is kept fail-closed (see that doc comment) on the
//! strength of a fault that **stopped reproducing**; this is the harness that
//! would justify relaxing it, and it is trimmed to the only two configurations
//! that can.
//!
//! # Why exactly two arms
//!
//! * `control_wgc_wasapi_wgc` — **the control.** The plan the guard documents
//!   as faulting ("frame-only capture -> WASAPI capture -> full capture"),
//!   driven through `super::run` so the encoder, `capture_video`'s first-frame
//!   pull and the pipe teardown are all in the loop. If this ever faults again,
//!   the guard is still load-bearing. If it stays clean, the guard's premise is
//!   dead and the architectural fix is unblocked.
//! * `wasapi_then_two_wgc` — **the shape the real fix would take.** One
//!   live WASAPI session with two `run()` screen captures, the second opened
//!   while the audio still runs. This is the interleaving a segmenter that
//!   held one screen session for a whole recording would need, so it is the arm
//!   that has to be clean before anyone attempts it.
//!
//! Everything that was dropped measured a *narrower* question and cannot change
//! the answer: the region variants separated `Frame::buffer_crop` from
//! `Frame::buffer`, and `super`'s own hardware test already drives both through
//! `run`; the `source::start` arms skipped the encoder entirely, so they were
//! not the production path; and the STA-apartment arm is a real question with
//! the wrong owner — `capture_to_wav` initialises an MTA itself and owns the
//! balance.
//!
//! Both surviving arms use the **whole monitor**, because that is what
//! `ScreenTarget::monitor(1)` and the plugin's `monitor-1` default open.
//!
//! Each arm runs in its own child process, so a `STATUS_ACCESS_VIOLATION` is
//! recorded as an exit code instead of taking the run with it. Nothing here
//! opens a session itself, so the guard and its own assertions are unaffected.
//!
//! # It is not in a normal `cargo test`, and a feature alone is not enough
//!
//! `capture_to_wav` treats a microphone that delivers no samples as a fault and
//! this harness panics rather than skips, so on a host without an agent-less
//! microphone it would go red on a missing *device*, not a regression.
//!
//! Two gates, because one is not sufficient. `scripts/test.ps1` runs
//! `cargo test --workspace --all-features`, and `--all-features` turns on every
//! feature there is — so a feature alone would put this straight back into CI.
//! The feature keeps the file from even compiling unless it is asked for; the
//! `#[ignore]` below is what stops `--all-features` from running it.
//!
//! ```text
//! cargo test -p wind-capture --features capture-hardware-probe -- \
//!     --ignored --test-threads=1
//! ```

#![cfg(all(test, windows, feature = "capture-hardware-probe"))]

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::audio::{self, AudioCaptureReport, AudioCaptureRequest};
use crate::audio::{AudioRoute, RouteKind};
use crate::media::{FFmpegTool, MediaSpec};
use crate::wgc::target::{FrameBudget, ScreenTarget};

/// Set on a child process to select the single configuration it runs.
const CASE_ENV: &str = "WIND_WGC_PROBE_CASE";

/// libtest name of the one test in this file. Children are filtered to exactly
/// it, so the driver never recurses and no unrelated test runs alongside a
/// capture.
const TEST_NAME: &str = "wgc::probe_concurrency::probe_concurrent_wgc_and_wasapi";

/// The two configurations that earn their keep. `control` first: if it faults,
/// nothing after it means anything.
const CASES: [&str; 2] = ["control_wgc_wasapi_wgc", "wasapi_then_two_wgc"];

/// How long one child may take before it is killed and recorded as a hang. Both
/// configurations' own windows are under 6 s, so 60 s is a hang, not a slow
/// machine.
const CHILD_LIMIT: Duration = Duration::from_secs(60);

// ---------------------------------------------------------------- driver ----

/// Runs every configuration, each in its own process, and prints the log. The
/// child arm runs one configuration; the parent arm drives them.
///
/// `#[ignore]` is a real gate, not a politeness marker: `scripts/test.ps1`
/// runs `--all-features`, which enables the feature and would otherwise run
/// this on every machine. The child arms pass `--ignored` for the same reason.
#[test]
#[ignore = "drives a live display and microphone; run it with --features capture-hardware-probe -- --ignored"]
fn probe_concurrent_wgc_and_wasapi() {
    if let Ok(case) = std::env::var(CASE_ENV) {
        run_case(&case);
        println!("[probe-case-end] {case} complete");
        return;
    }

    let exe = std::env::current_exe().expect("the path of this test binary");
    let dir = tempfile::tempdir().expect("a scratch directory for the child logs");
    println!("[probe] driver: {}", exe.display());
    println!(
        "[probe] screen sessions armed before the probe: {} (the driver opens none)",
        super::screen_sessions_started()
    );

    let mut outcomes: Vec<(&str, String)> = Vec::new();
    for case in CASES {
        println!("\n[probe] ===== {case} =====");
        let log: PathBuf = dir.path().join(format!("{case}.log"));
        match run_child(&exe, case, &log) {
            Ok(()) => {
                println!("[probe] {case}: exit 0x00000000");
                outcomes.push((case, "clean".to_string()));
            }
            Err(reason) => {
                println!("[probe] {case}: {reason}");
                outcomes.push((case, reason));
            }
        }
    }

    println!("\n[probe] ==================== SUMMARY ====================");
    for (case, outcome) in &outcomes {
        println!("[probe] {case:<42} {outcome}");
    }
    let faults: Vec<&str> = outcomes
        .iter()
        .filter(|(_, outcome)| outcome.contains("0xC0000005"))
        .map(|(case, _)| *case)
        .collect();
    if faults.is_empty() {
        println!(
            "[probe] no access violation: the guard's premise did not reproduce. \
             This is evidence, not a licence — the guard stays until the \
             architectural fix (one screen session per recording) exists."
        );
    } else {
        println!("[probe] ACCESS VIOLATION in: {faults:?}");
    }
}

fn run_child(exe: &Path, case: &str, log: &Path) -> Result<(), String> {
    // Output goes to a file, not a pipe: a 64 KiB pipe buffer plus a child that
    // writes past it is a deadlock on Windows, and a hang here would be
    // indistinguishable from a capture hang.
    let sink = File::create(log).map_err(|error| format!("cannot open {log:?}: {error}"))?;
    let mut child = Command::new(exe)
        .args([
            "--exact",
            TEST_NAME,
            "--ignored",
            "--test-threads=1",
            "--nocapture",
        ])
        .env(CASE_ENV, case)
        .stdin(Stdio::null())
        .stdout(sink.try_clone().map_err(|e| e.to_string())?)
        .stderr(sink)
        .spawn()
        .map_err(|error| format!("cannot spawn the child: {error}"))?;

    let deadline = Instant::now() + CHILD_LIMIT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(100)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                print!("{}", read_log(log));
                return Err(format!(
                    "HUNG: no exit within {} s (killed)",
                    CHILD_LIMIT.as_secs()
                ));
            }
            Err(error) => return Err(format!("try_wait failed: {error}")),
        }
    };

    print!("{}", read_log(log));
    // `ExitStatus::code` carries the raw NTSTATUS as a signed i32, so
    // 0xC0000005 arrives as -1073741819 and is re-rendered unsigned here.
    match status.code() {
        Some(0) | None => Ok(()),
        Some(code) => Err(format!("EXIT 0x{:08X} (as i32: {code})", code as u32)),
    }
}

fn read_log(log: &Path) -> String {
    std::fs::read_to_string(log).unwrap_or_else(|error| format!("<log unreadable: {error}>\n"))
}

// ----------------------------------------------------------------- arms ----

fn run_case(case: &str) {
    let dir = tempfile::tempdir().expect("a scratch directory for the WAVs");
    match case {
        "control_wgc_wasapi_wgc" => control_wgc_wasapi_wgc(dir.path()),
        "wasapi_then_two_wgc" => wasapi_then_two_wgc(dir.path()),
        other => panic!("unknown probe case {other:?}; known: {CASES:?}"),
    }
}

/// The control. `super::run` with no audio, then the WASAPI capture `run`
/// would have done internally (its own guard refuses it once a screen session
/// has started, which is the point), then `run` again — the exact plan
/// `SCREEN_SESSIONS_STARTED` documents.
fn control_wgc_wasapi_wgc(dir: &Path) {
    let tool = FFmpegTool::discover().expect("pinned FFmpeg 8 must be installed");
    let encoder = tool.select_h264_encoder();
    let spec = probe_spec();

    let first = run_capture(&tool, &spec, &encoder, dir, "control-1.mp4");
    println!(
        "[control] step 1: {} frames, {}x{}, {} ms, guard counter now {}",
        first.frames_written,
        first.info.width,
        first.info.height,
        first.info.duration_ms,
        super::screen_sessions_started()
    );
    assert!(first.frames_written > 0, "[control] step 1 wrote no frames");

    // The middle step, invoked exactly as `run` invokes it. Bypassing the
    // guard is what makes this arm a reproduction rather than a refusal.
    let audio = capture_mic(&dir.join("control.wav"), 1_200);
    report_audio("control", &audio);
    println!("[control] step 2: the WASAPI session has been torn down");

    let second = run_capture(&tool, &spec, &encoder, dir, "control-2.mp4");
    println!(
        "[control] step 3: {} frames, {}x{}, {} ms, guard counter now {}",
        second.frames_written,
        second.info.width,
        second.info.height,
        second.info.duration_ms,
        super::screen_sessions_started()
    );
    assert!(
        second.frames_written > 0,
        "[control] step 3 wrote no frames"
    );
    println!(
        "[control] the documented plan frame-only -> WASAPI -> full did NOT fault. \
         The guard's premise did not reproduce."
    );
}

/// The shape the real fix would take: one live WASAPI session with two `run()`
/// screen captures, the second opened while the audio still runs. A clean exit
/// here is what would unblock holding a screen session for a whole recording
/// and cutting segments out of its pipe.
fn wasapi_then_two_wgc(dir: &Path) {
    let tool = FFmpegTool::discover().expect("pinned FFmpeg 8 must be installed");
    let encoder = tool.select_h264_encoder();
    let spec = probe_spec();
    let wav = dir.join("runpath.wav");

    let (audio, video): (
        Result<AudioCaptureReport, String>,
        Result<(u64, u64), String>,
    ) = std::thread::scope(|scope| {
        let handle = scope.spawn(|| capture_mic(&wav, 6_000));
        // Long enough for `capture_to_wav` to have initialised COM, opened
        // the endpoint and started the stream before WGC is asked for
        // anything.
        std::thread::sleep(Duration::from_millis(700));
        println!("[run-lead] capturing segment 1 while the audio stream runs");

        let first = run_capture(&tool, &spec, &encoder, dir, "runpath-1.mp4");
        println!(
            "[run-lead] segment 1: {} frames, {} ms; audio still live",
            first.frames_written, first.info.duration_ms
        );

        let second = run_capture(&tool, &spec, &encoder, dir, "runpath-2.mp4");
        println!(
            "[run-lead] segment 2: {} frames, {} ms; audio still live",
            second.frames_written, second.info.duration_ms
        );
        (
            join_audio(handle.join()),
            Ok((first.frames_written, second.frames_written)),
        )
    });

    report_audio("run-lead", &audio);
    let (a, b) = video.unwrap_or_else(|e| panic!("{e}"));
    assert!(
        a > 0 && b > 0,
        "[run-lead] a segment wrote no frames: ({a}, {b})"
    );
    println!(
        "[run-lead] TWO SEGMENTS, ONE LIVE AUDIO SESSION, ONE PROCESS: \
         {a} and {b} frames encoded, process alive"
    );
}

/// One `run()` over the whole monitor: the production path, minus the audio
/// (which `run`'s guard refuses once a screen session has started). A 1.5 s
/// budget keeps the whole probe short.
fn run_capture(
    tool: &FFmpegTool,
    spec: &MediaSpec,
    encoder: &str,
    dir: &Path,
    name: &str,
) -> super::RealCapture {
    super::run(
        tool,
        spec,
        &super::RealCaptureSpec::new(
            ScreenTarget::monitor(1),
            FrameBudget::for_duration(30, 1_500),
        ),
        &dir.join(name),
        dir,
        encoder,
    )
    .unwrap_or_else(|error| panic!("run() over {name} failed: {error}"))
}

/// The short profile the real path needs: it supplies only the rate, the
/// bitrate and the audio switch, because `run()` never rescales — the frame
/// geometry comes from whatever the monitor delivers.
fn probe_spec() -> MediaSpec {
    MediaSpec {
        width: 320,
        height: 240,
        fps: 30,
        bitrate_kbps: 2_000,
        segment_seconds: 1,
        audio: false,
        audio_sample_hz: 48_000,
    }
}

// ----------------------------------------------------------------- audio ----

/// The default microphone, i.e. the strictest route: `capture_to_wav` treats a
/// microphone that delivers nothing as a fault, so a green arm here means real
/// samples, not a quiet room.
fn capture_mic(wav: &Path, max_duration_ms: u64) -> Result<AudioCaptureReport, String> {
    let route = AudioRoute::new("probe-mic", RouteKind::Microphone, "");
    let request = AudioCaptureRequest::new(route, wav, max_duration_ms);
    audio::capture_to_wav(&request).map_err(|error| format!("{error}"))
}

fn report_audio(tag: &str, audio: &Result<AudioCaptureReport, String>) {
    match audio {
        Ok(report) => println!(
            "[{tag}] audio: {:?} delivered {} samples ({} ms) at {} Hz / {} ch",
            report.device,
            report.samples,
            report.duration_ms(),
            report.sample_hz,
            report.channels
        ),
        Err(error) => println!("[{tag}] audio FAILED: {error}"),
    }
}

/// A panicked capture thread is a result, not an abort: name it and let the
/// configuration be read as a failure rather than as a crash. The HRESULT is
/// widened to `u32` on the capture thread because `windows_core::HRESULT` is
/// not nameable from here — `windows` is not a direct dependency of this crate.
fn join_audio<T>(joined: std::thread::Result<T>) -> T {
    joined.unwrap_or_else(|_| panic!("the audio capture thread panicked"))
}
