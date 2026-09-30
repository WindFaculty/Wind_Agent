//! Install the in-app bridge, wait for it to be armed, and report what this
//! Resolve install can actually do.
//!
//! The arm step is a human click, so the tool says so plainly instead of
//! hanging. Run it twice: once to install, once after the click to collect the
//! matrix.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use serde_json::Value;
use wind_integration_resolve::capability::{Capabilities, CapabilityReport, CapabilitySummary};
use wind_integration_resolve::inapp::{self, await_arm, BridgeClient, Command, Installer};
use wind_integration_resolve::interchange::{Clip, FrameRate, HandoffTimeline, Track};
use wind_integration_resolve::ResolveError;

fn main() -> ExitCode {
    let mut arm_seconds: u64 = 300;
    let mut include_write = true;
    let mut media: Option<PathBuf> = None;
    let mut exports: Option<PathBuf> = None;
    let mut do_install = true;
    let mut handoff: Option<PathBuf> = None;

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--arm-seconds" => {
                arm_seconds = args
                    .get(index + 1)
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(300);
                index += 2;
            }
            "--read-only" => {
                include_write = false;
                index += 1;
            }
            "--no-install" => {
                do_install = false;
                index += 1;
            }
            "--media" => {
                media = args.get(index + 1).map(PathBuf::from);
                index += 2;
            }
            "--export-dir" => {
                exports = args.get(index + 1).map(PathBuf::from);
                index += 2;
            }
            "--round-trip" => {
                handoff = args.get(index + 1).map(PathBuf::from);
                index += 2;
            }
            other => {
                eprintln!("unknown argument: {other}");
                return ExitCode::from(2);
            }
        }
    }

    if do_install {
        let installer = Installer::new();
        match installer.install() {
            Ok(install) => {
                println!("script : {}", install.path.display());
                println!("sha256 : {}", install.sha256);
                if install.needs_restart() {
                    println!(
                        "\nResolve enumerates scripts at startup, so it must be RESTARTED \
                         for this file to appear."
                    );
                } else {
                    println!("(script already current; no restart needed)");
                }
            }
            Err(error) => {
                eprintln!("install failed [{}]: {error}", error.code());
                return ExitCode::FAILURE;
            }
        }
    }

    println!(
        "\nArm it once: in Resolve, Workspace > Scripts > {} > wind_resolve_bridge",
        inapp::SCRIPT_SUBFOLDER
    );
    println!("Waiting up to {arm_seconds}s for the handshake...\n");

    let port = match await_arm(Duration::from_secs(arm_seconds)) {
        Ok(port) => port,
        Err(error) => {
            eprintln!("not armed: {error}");
            return ExitCode::FAILURE;
        }
    };
    println!("armed on 127.0.0.1:{port}");

    let client = match BridgeClient::connect(port, Duration::from_secs(10)) {
        Ok(client) => client,
        Err(error) => {
            eprintln!("connect failed [{}]: {error}", error.code());
            return ExitCode::FAILURE;
        }
    };

    match client.handshake() {
        Ok(page) => println!("page   : {page}"),
        Err(error) => {
            eprintln!("handshake failed [{}]: {error}", error.code());
            return ExitCode::FAILURE;
        }
    }

    if let Ok(data) = client.call_ok(&Command::version()) {
        println!("version: {} ({})", data["version"], data["product"]);
    }
    if let Ok(data) = client.call_ok(&Command::project()) {
        println!(
            "project: {} @ {}",
            data["name"].as_str().unwrap_or("-"),
            data["frame_rate"]
        );
    }

    if let Some(path) = handoff {
        return match round_trip(&client, &path) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("round trip failed [{}]: {error}", error.code());
                ExitCode::FAILURE
            }
        };
    }

    let command = Command::capabilities(include_write, media.as_deref(), exports.as_deref());
    let matrix: Capabilities = match client.capabilities(&command) {
        Ok(matrix) => matrix,
        Err(error) => {
            eprintln!("capability probe failed [{}]: {error}", error.code());
            return ExitCode::FAILURE;
        }
    };

    let summary: CapabilitySummary = matrix.summarise();
    report("read", &summary.read);
    if include_write {
        report("write", &summary.write);
    }
    report("studio-only suspects", &summary.studio_suspects);

    ExitCode::SUCCESS
}

/// Read the current timeline out of Resolve, write it as an EDL, load it back,
/// and compare.
///
/// This is the trim lane, and it exists because the Resolve API has no way to
/// write clip extents: `GetLeftOffset`/`GetRightOffset` are read-only and there
/// is no transition call at all (`README.txt:477-478`). A cut is therefore
/// expressed as a document and imported. EDL is the format that works —
/// measured, `ImportTimelineFromFile` accepts `edl` and `drt` and refuses
/// `otio`, `aaf`, `fcpxml`, `csv` and `ale` on this build.
///
/// The comparison is the point. A round trip that is not checked proves only
/// that two calls returned.
fn round_trip(client: &BridgeClient, path: &std::path::Path) -> Result<(), ResolveError> {
    let before = client.call_ok(&Command::with_args("items", serde_json::json!({})))?;
    let items = before["items"].as_array().cloned().unwrap_or_default();
    // Resolve reports absolute frames, so the document's record positions are
    // relative to the first item. Without the shift every clip claims frame 0
    // and the crate's own overlap check refuses the document.
    let origin = items
        .iter()
        .filter_map(|item| item["start"].as_i64())
        .min()
        .unwrap_or(0);
    let mut clips: Vec<Clip> = Vec::new();
    for item in &items {
        let (Some(media), Some(start), Some(source), Some(duration)) = (
            item["media"].as_str(),
            item["start"].as_i64(),
            item["source_start"].as_i64(),
            item["duration"].as_i64(),
        ) else {
            continue;
        };
        // The item's own duration, not its source extent: that is what the
        // timeline actually shows, so it is what the document has to carry.
        clips.push(
            Clip::new(
                item["name"].as_str().unwrap_or("clip"),
                media,
                source,
                source + duration,
            )
            .at(start - origin),
        );
    }
    if clips.is_empty() {
        return Err(ResolveError::ProbeUnusable(
            "no resolvable clips to hand off; import media and append first".into(),
        ));
    }
    let name = items[0]["name"].as_str().unwrap_or("timeline").to_string();
    let document = HandoffTimeline::new(
        "wind_handoff",
        FrameRate {
            rate: 24.0,
            drop_frame: false,
        },
        (1920, 1080),
    )
    .with_track(Track::new(&name, clips));
    let receipt = document.write_edl(path)?;
    println!(
        "wrote   {} ({} bytes, {} clips, sha256 {})",
        receipt.path.display(),
        receipt.bytes,
        receipt.clip_count,
        &receipt.sha256[..16]
    );
    receipt.verify()?;

    client.call_ok(&Command::with_args(
        "timeline_import",
        serde_json::json!({ "path": path.display().to_string(), "name": "wind_round_trip" }),
    ))?;
    let after = client.call_ok(&Command::with_args("items", serde_json::json!({})))?;

    let count = |payload: &Value| payload["items"].as_array().map(|a| a.len()).unwrap_or(0);
    let frames = |payload: &Value| -> i64 {
        payload["items"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item["duration"].as_i64())
                    .sum()
            })
            .unwrap_or(0)
    };
    println!(
        "before  {} clips / {} frames",
        count(&before),
        frames(&before)
    );
    println!(
        "after   {} clips / {} frames",
        count(&after),
        frames(&after)
    );
    if count(&before) == count(&after) && frames(&before) == frames(&after) {
        println!("ROUND TRIP OK: the interchange document reproduces the timeline");
        Ok(())
    } else {
        Err(ResolveError::ProbeUnusable(format!(
            "round trip lost content: {} clips/{} frames in, {} clips/{} frames out",
            count(&before),
            frames(&before),
            count(&after),
            frames(&after)
        )))
    }
}

fn report(group: &str, report: &CapabilityReport) {
    println!("\n== {group} ==");
    if report.works.is_empty() {
        println!("  (none work)");
    } else {
        for op in &report.works {
            println!("  works   {op}");
        }
    }
    if !report.gated.is_empty() {
        println!("  -- reached but returned nothing (likely edition-gated):");
        for op in &report.gated {
            println!("  gated   {op}");
        }
    }
    if !report.failed.is_empty() {
        println!("  -- raised:");
        for op in &report.failed {
            match report.errors.get(op) {
                // The reason is the whole point: "raised" on its own cannot
                // tell a gated call from a mistake in the probe.
                Some(reason) => println!("  FAILED  {op}: {reason}"),
                None => println!("  FAILED  {op}"),
            }
        }
    }
}
