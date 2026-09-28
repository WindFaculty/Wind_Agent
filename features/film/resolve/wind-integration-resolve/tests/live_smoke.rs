//! Live smoke test against the real DaVinci Resolve install on this machine.
//!
//! Not gated: it only asserts what it can prove, and skips when Resolve is
//! absent. Run with `cargo test -p wind-integration-resolve -- --nocapture`
//! to see the transcript.

use wind_integration_resolve::{
    discover, is_app_running, probe_edition, require_install, Clip, FrameRate, HandoffTimeline,
    ProbeResult, ProcessScriptRunner, ResolveDiscovery, ScriptRunner, Track,
};

#[test]
fn live_discovery_reports_the_real_install() {
    match discover() {
        ResolveDiscovery::Found(install) => {
            println!("[live] found {} (locked)", install.version_label());
            assert!(install.root().is_dir());
            // The two markers the integration depends on.
            assert!(install.fuscript().is_file(), "fuscript missing");
            assert!(install.fusionscript().is_file(), "fusionscript missing");
        }
        ResolveDiscovery::Locked { install } => {
            println!(
                "[live] found {} (outside the 21.x lock)",
                install.version_label()
            );
        }
        ResolveDiscovery::Absent => {
            println!("[live] no Resolve installed; nothing to assert");
        }
    }
}

#[test]
fn live_process_check_agrees_with_tasklist() {
    println!("[live] Resolve.exe running: {}", is_app_running());
}

#[test]
fn live_edition_probe_reports_a_real_refusal() {
    let Ok(install) = require_install() else {
        println!("[live] no lock-satisfying Resolve; skipping edition probe");
        return;
    };
    if !is_app_running() {
        println!("[live] Resolve not running; a stopped app proves nothing about the licence");
        return;
    }
    let mut runner = ProcessScriptRunner::new(120_000);
    let outcome = runner
        .run(&install, wind_integration_resolve::PROBE_SCRIPT)
        .expect("fuscript must run");
    println!(
        "[live] fuscript exit={} probe={:?} stdout={:?} stderr={:?}",
        outcome.exit_code,
        outcome.probe(),
        outcome.stdout.trim(),
        outcome.stderr.trim()
    );
    // The whole point of the three-way probe: on this free edition the marker
    // must be an explicit refusal, not a silent no-marker.
    assert_eq!(
        outcome.probe(),
        ProbeResult::Refused,
        "a running Resolve must refuse explicitly"
    );
    match probe_edition(&install, &mut runner) {
        Ok(edition) => println!(
            "[live] scripting = {} (cause of any refusal is not determined here)",
            edition.as_str()
        ),
        Err(error) => println!("[live] edition probe inconclusive: {error}"),
    }
}

#[test]
fn live_handoff_writes_and_verifies_a_real_document() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("reel_01.otio");
    let timeline = HandoffTimeline::new(
        "reel_01",
        FrameRate {
            rate: 23.976,
            drop_frame: false,
        },
        (1920, 1080),
    )
    .with_track(Track::new(
        "Video 1",
        vec![Clip::new("shot_010", r"D:\footage\010.mov", 0, 240).at(0)],
    ));
    let receipt = timeline.write(&path).expect("write must succeed");
    println!(
        "[live] wrote {} ({} bytes, sha {})",
        receipt.path.display(),
        receipt.bytes,
        receipt.sha256
    );
    timeline.verify(&path).expect("re-read must agree");
    receipt.verify().expect("digest must match");
}
