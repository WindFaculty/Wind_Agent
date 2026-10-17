//! `wind-unreal-plugin` — the production Unreal integration plugin process.
//!
//! The host launches this executable under a digest-pinned `PluginLaunchSpec`,
//! exchanges the handshake line and drives every operation over the framed RPC
//! contract. The plugin owns the Unreal mechanics: it discovers the locked
//! 5.8.x engine (`UnrealEditor-Cmd.exe` + `Engine/Build/Build.version`), runs
//! Movie Render Queue headlessly through [`ProcessHeadlessRunner`], and proves
//! the result by scanning the frames the engine actually wrote — never by
//! trusting the commandlet's exit code. Reconcile re-reads that durable frame
//! evidence; it never re-runs a render.
//!
//! The `--synthetic` arm is test-only: it writes deterministic placeholder
//! frames through [`FixtureFrameRenderer`] and never spawns a process, so the
//! dispatch path can be exercised on a machine with no engine. Production is
//! always `Arm::Real`.
//!
//! Fault injection (`WIND_UNREAL_FAULT_POINT`) is inert unless a test harness
//! sets it, exactly like the host's fault points.

use std::io::{Read, Write};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use wind_integration_sdk::{
    decode_message, encode_message, now_utc, safe_diagnostic, AdapterCall, AdapterObservation,
    AdapterOutcome, ArtifactRef, Health, RpcError, RpcMessage, RpcReply, VerificationResult,
    MAX_RPC_PAYLOAD_BYTES, PROTOCOL_VERSION,
};
use wind_integration_unreal::{
    discover, resume_shot_render, tool, FixtureFrameRenderer, HeadlessRunner, ShotRenderArgs,
    ShotRenderPlan, UnrealDiscovery, UnrealError, UnrealInstall, MRQ_COMMANDLET,
    UNREAL_RENDER_TOOL_NAME,
};

/// Plugin-side fault vocabulary (test harness only).
const FAULT_ENV: &str = "WIND_UNREAL_FAULT_POINT";
const FAULT_PIDFILE_ENV: &str = "WIND_UNREAL_FAULT_PIDFILE";
/// Maximum accepted inbound frame payload.
const MAX_FRAME_BYTES: usize = MAX_RPC_PAYLOAD_BYTES + 64 * 1024;
/// The engine command deadline for one render (30 minutes). The host's call
/// timeout is configured to the same order in `config/integrations.toml`.
const RENDER_TIMEOUT_MS: u64 = 1_800_000;

/// Which arm this process renders with. The production plugin is `Real`; unit
/// and control-plane tests pass `--synthetic` so no editor is ever spawned.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Arm {
    Real,
    Synthetic,
}

impl Arm {
    fn from_args(args: &[String]) -> Self {
        if args.iter().any(|arg| arg == "--synthetic") {
            Self::Synthetic
        } else {
            Self::Real
        }
    }
}

/// The engine verdict, measured once at startup. Handshake, health and every
/// call answer from this one measurement.
struct EngineGate {
    discovery: UnrealDiscovery,
    detail: String,
}

impl EngineGate {
    /// Discover the locked engine on this machine.
    fn probe() -> Self {
        Self::from_discovery(discover())
    }

    fn from_discovery(discovery: UnrealDiscovery) -> Self {
        let detail = match &discovery {
            UnrealDiscovery::Found(install) => format!(
                "unreal {} at {}",
                install.version_label(),
                install.executable().display()
            ),
            UnrealDiscovery::Locked { install } => format!(
                "unreal {} at {} is outside the locked 5.8 series",
                install.version_label(),
                install.executable().display()
            ),
            UnrealDiscovery::Absent => {
                "no Unreal Engine 5.8 installation was found: no UnrealEditor-Cmd.exe with a \
                 matching Engine/Build/Build.version under C:\\Program Files\\Epic Games, \
                 UNREAL_ENGINE_PATH or PATH"
                    .to_string()
            }
        };
        Self { discovery, detail }
    }

    fn health(&self) -> Health {
        if self.discovery.is_available() {
            Health::Healthy
        } else {
            Health::Unavailable
        }
    }

    fn application_version(&self) -> Option<String> {
        self.discovery
            .install()
            .map(|install| install.version_label())
    }

    /// The install a render needs, or the typed reason it cannot run.
    fn install(&self) -> Result<&UnrealInstall, RpcError> {
        match &self.discovery {
            UnrealDiscovery::Found(install) => Ok(install),
            UnrealDiscovery::Locked { .. } | UnrealDiscovery::Absent => Err(RpcError::new(
                "CAPABILITY_UNAVAILABLE",
                safe_diagnostic(&self.detail, 512),
            )),
        }
    }
}

struct Plugin {
    identity: String,
    engine: EngineGate,
    arm: Arm,
    fault: Option<String>,
}

impl Plugin {
    fn new(identity: String, arm: Arm) -> Self {
        let fault = std::env::var(FAULT_ENV)
            .ok()
            .filter(|value| !value.is_empty());
        Self {
            identity,
            engine: EngineGate::probe(),
            arm,
            fault,
        }
    }

    #[cfg(test)]
    fn with_gate(identity: String, arm: Arm, engine: EngineGate, fault: Option<String>) -> Self {
        Self {
            identity,
            engine,
            arm,
            fault,
        }
    }

    fn handle(&self, message: RpcMessage) -> RpcReply {
        let correlation = message.correlation_id();
        match message {
            RpcMessage::Describe { .. } => self.describe(correlation),
            RpcMessage::Health { .. } => RpcReply::health(
                correlation,
                self.engine.health(),
                self.engine.detail.clone(),
            ),
            RpcMessage::Invoke { call, .. } => self.invoke(correlation, &call),
            RpcMessage::Reconcile { call, .. } => self.reconcile(correlation, &call),
            RpcMessage::Shutdown { .. } => RpcReply::ack(correlation),
        }
    }

    /// The advertised handshake reflects the real machine: a box without the
    /// locked engine reports `UNAVAILABLE` so the host fails negotiation
    /// instead of registering a renderer that cannot render.
    fn describe(&self, correlation: u64) -> RpcReply {
        let mut handshake = tool::handshake(self.identity.clone());
        handshake.health = self.engine.health();
        handshake.application_version = self.engine.application_version();
        RpcReply::description(correlation, handshake, tool::tool_definitions())
    }

    fn invoke(&self, correlation: u64, call: &AdapterCall) -> RpcReply {
        if let Some(fault) = self.fault.as_deref() {
            if fault == "hang" {
                self.hang(correlation);
            }
            if fault == "exit_before_effect" {
                eprintln!("wind-unreal-plugin: exiting before the effect");
                std::process::exit(9);
            }
            if fault == "slow_effect" {
                std::thread::sleep(Duration::from_secs(3));
            }
        }
        let result = match call.tool.as_str() {
            UNREAL_RENDER_TOOL_NAME => self.render(call),
            other => Err(PluginFailure::new(
                "UNSUPPORTED",
                format!("tool {other} is not served by this plugin"),
            )),
        };
        match result {
            Ok((outcome, verification)) => RpcReply::outcome(correlation, outcome, verification),
            Err(failure) => RpcReply::error(
                correlation,
                RpcError::new(
                    failure.code,
                    wind_integration_sdk::safe_diagnostic(&failure.message, 512),
                ),
            ),
        }
    }

    fn render(
        &self,
        call: &AdapterCall,
    ) -> Result<(AdapterOutcome, VerificationResult), PluginFailure> {
        let args = parse_args(call)?;
        let plan = args.to_plan().map_err(PluginFailure::from)?;

        match self.arm {
            Arm::Synthetic => {
                // Deterministic frames, no process: the same plan the real arm
                // would run, rendered by the CI frame renderer.
                let mut renderer = FixtureFrameRenderer::new();
                resume_shot_render(&plan, &mut renderer).map_err(PluginFailure::from)?;
            }
            Arm::Real => {
                let install = match self.engine.install() {
                    Ok(install) => install,
                    Err(error) => {
                        return Err(PluginFailure::new("CAPABILITY_UNAVAILABLE", error.message))
                    }
                };
                let project = Path::new(&args.project_path);
                if !project.is_file() {
                    return Err(PluginFailure::new(
                        "INVALID",
                        format!("unreal project {} does not exist", args.project_path),
                    ));
                }
                let mut runner =
                    wind_integration_unreal::ProcessHeadlessRunner::new(RENDER_TIMEOUT_MS);
                let outcome = runner
                    .run(install, project, MRQ_COMMANDLET, &plan.headless_extra())
                    .map_err(PluginFailure::from)?;
                if !outcome.succeeded() {
                    return Err(PluginFailure::new(
                        "CRASHED",
                        format!(
                            "Movie Render Queue exited with code {} for shot {}",
                            outcome.exit_code, args.shot_id
                        ),
                    ));
                }
            }
        }

        // Fault injection: the frames are durable, the reply never is. The host
        // must reconcile from the frame evidence.
        if self.fault.as_deref() == Some("after_effect_before_result") {
            eprintln!("wind-unreal-plugin: exiting after effect before result");
            std::process::exit(9);
        }

        let (frames, bytes, missing) = inspect_frames(&plan).map_err(PluginFailure::from)?;
        let verification = if missing.is_empty() {
            VerificationResult::Satisfied
        } else {
            VerificationResult::Failed {
                reason: format!(
                    "{} of {} requested frames are missing after the render",
                    missing.iter().map(|range| range.len()).sum::<u32>(),
                    plan.frame_range.len()
                ),
            }
        };
        let payload = serde_json::json!({
            "film_id": args.film_id,
            "shot_id": args.shot_id,
            "revision": args.revision,
            "output_dir": plan.output_dir.display().to_string(),
            "requested_frames": plan.frame_range.len(),
            "frames": frames,
            "bytes": bytes,
            "missing": missing,
        });
        Ok((
            AdapterOutcome::Completed {
                observation: AdapterObservation {
                    external_operation_id: Some(external_id(&plan)),
                    revisions: vec![format!("render:rev{}", args.revision)],
                    artifacts: vec![ArtifactRef {
                        artifact_id: plan.output_dir.display().to_string(),
                        kind: "image_sequence".to_string(),
                        media_type: Some(format!("image/{}", args.format)),
                        hash: None,
                    }],
                    observed_at: now_utc(),
                    payload,
                },
            },
            verification,
        ))
    }

    /// Crash reconciliation: read the durable frames from disk. No frames means
    /// no provable effect; a partial sequence is a typed reconcile, never a
    /// success and never a re-render.
    fn reconcile(&self, correlation: u64, call: &AdapterCall) -> RpcReply {
        if call.tool != UNREAL_RENDER_TOOL_NAME {
            return RpcReply::error(
                correlation,
                RpcError::new("UNSUPPORTED", "unknown tool for reconciliation"),
            );
        }
        let plan =
            match parse_args(call).and_then(|args| args.to_plan().map_err(PluginFailure::from)) {
                Ok(plan) => plan,
                Err(failure) => {
                    return RpcReply::error(
                        correlation,
                        RpcError::new(failure.code, safe_diagnostic(&failure.message, 512)),
                    )
                }
            };
        let unverifiable = VerificationResult::Unverifiable {
            reason: "reconciled from the frame sequence on disk".to_string(),
        };
        let outcome = match inspect_frames(&plan) {
            Ok((_, _, missing)) if missing.is_empty() => AdapterOutcome::Completed {
                observation: AdapterObservation {
                    external_operation_id: Some(external_id(&plan)),
                    revisions: vec!["reconciled_from_frames".to_string()],
                    artifacts: vec![ArtifactRef {
                        artifact_id: plan.output_dir.display().to_string(),
                        kind: "image_sequence".to_string(),
                        media_type: None,
                        hash: None,
                    }],
                    observed_at: now_utc(),
                    payload: serde_json::json!({
                        "shot_id": plan.shot_id,
                        "output_dir": plan.output_dir.display().to_string(),
                        "requested_frames": plan.frame_range.len(),
                    }),
                },
            },
            Ok((frames, _, _missing)) if frames == 0 => AdapterOutcome::NoEffect {
                observed_at: now_utc(),
            },
            Ok((frames, _, missing)) => AdapterOutcome::Reconcile {
                external_operation_id: external_id(&plan),
                reason: format!(
                    "{frames} frames present but {} ranges are still missing",
                    missing.len()
                ),
            },
            Err(error) => AdapterOutcome::Reconcile {
                external_operation_id: external_id(&plan),
                reason: format!("cannot read the frame directory: {error}"),
            },
        };
        RpcReply::outcome(correlation, outcome, unverifiable)
    }

    /// Simulate a hung plugin that spawned a grandchild: the host must kill the
    /// whole tree on the call deadline.
    fn hang(&self, correlation: u64) -> ! {
        let child = Command::new("ping")
            .args(["-n", "600", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        if let (Ok(child), Ok(path)) = (child, std::env::var(FAULT_PIDFILE_ENV)) {
            let _ = std::fs::write(path, child.id().to_string());
        }
        eprintln!("wind-unreal-plugin: hanging invoke for correlation {correlation}");
        std::thread::sleep(Duration::from_secs(600));
        std::process::exit(3);
    }
}

fn parse_args(call: &AdapterCall) -> Result<ShotRenderArgs, PluginFailure> {
    serde_json::from_value(call.arguments.clone()).map_err(|error| {
        PluginFailure::new("INVALID", format!("render arguments are invalid: {error}"))
    })
}

/// Frame evidence on disk: `(present count, total bytes, missing ranges)`.
fn inspect_frames(
    plan: &ShotRenderPlan,
) -> Result<(u32, u64, Vec<wind_integration_unreal::FrameRange>), UnrealError> {
    let existing = plan.scan_existing()?;
    let mut bytes = 0u64;
    for frame in &existing {
        bytes += std::fs::metadata(plan.frame_file(*frame))
            .map(|meta| meta.len())
            .unwrap_or(0);
    }
    let missing = plan.frame_range.missing(&existing);
    Ok((existing.len() as u32, bytes, missing))
}

/// Stable external id for reconcile: the shot revision, not the process.
fn external_id(plan: &ShotRenderPlan) -> String {
    format!("{}:rev{}", plan.shot_id, plan.revision)
}

/// Typed plugin failure carried back as an `RpcReply::Error`.
struct PluginFailure {
    code: &'static str,
    message: String,
}

impl PluginFailure {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl From<UnrealError> for PluginFailure {
    fn from(error: UnrealError) -> Self {
        let code = match error {
            UnrealError::EngineNotFound(_) | UnrealError::VersionLocked { .. } => {
                "CAPABILITY_UNAVAILABLE"
            }
            // A bounded kill may have written part of the sequence; the state
            // is unknown until reconcile reads the frames.
            UnrealError::RenderInterrupted { .. } => "EFFECT_UNKNOWN",
            UnrealError::Unsupported(_) | UnrealError::CapabilityGap { .. } => "UNSUPPORTED",
            UnrealError::Invalid(_) => "INVALID",
            _ => "CRASHED",
        };
        Self::new(code, error.to_string())
    }
}

fn main() {
    let identity =
        std::env::var("WIND_PLUGIN_IDENTITY").unwrap_or_else(|_| "ins_unreal".to_string());
    let arm = Arm::from_args(&std::env::args().collect::<Vec<_>>());
    let plugin = Plugin::new(identity.clone(), arm);

    // Handshake line: version + protocol + capability + runtime-assigned identity.
    // The fault switches below exist so the host's launch rejection paths
    // (protocol/size/malformed) can be exercised with a real process.
    let fault = std::env::var(FAULT_ENV).ok();
    let handshake = match fault.as_deref() {
        Some("bad_protocol") => serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"),
            "protocol_version": 999,
            "capabilities": ["unreal"],
            "identity": identity,
        }),
        _ => serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"),
            "protocol_version": PROTOCOL_VERSION,
            "capabilities": ["unreal"],
            "identity": identity,
        }),
    };
    {
        let mut stdout = std::io::stdout();
        match fault.as_deref() {
            Some("malformed_handshake") => {
                let _ = writeln!(stdout, "not-a-handshake");
            }
            Some("oversize_handshake") => {
                let _ = writeln!(stdout, "{}", "x".repeat(512 * 1024));
            }
            _ => {
                let _ = writeln!(stdout, "{handshake}");
            }
        }
        let _ = stdout.flush();
    }

    let mut stdin = std::io::stdin();
    loop {
        let mut prefix = [0u8; 4];
        match stdin.read_exact(&mut prefix) {
            Ok(()) => {}
            Err(_) => return,
        }
        let size = u32::from_le_bytes(prefix) as usize;
        if size > MAX_FRAME_BYTES {
            eprintln!("wind-unreal-plugin: oversize frame {size}");
            return;
        }
        let mut body = vec![0u8; size];
        if stdin.read_exact(&mut body).is_err() {
            return;
        }
        let mut frame = prefix.to_vec();
        frame.extend_from_slice(&body);
        // frame = [u32 size][u64 id][payload]
        if frame.len() < 12 {
            continue;
        }
        let payload = &frame[12..];
        let message = match decode_message(payload) {
            Ok(message) => message,
            Err(error) => {
                eprintln!("wind-unreal-plugin: rejected frame: {error}");
                continue;
            }
        };
        let shutdown = matches!(message, RpcMessage::Shutdown { .. });
        let reply = plugin.handle(message);
        let encoded = match encode_message(&reply) {
            Ok(encoded) => encoded,
            Err(error) => {
                eprintln!("wind-unreal-plugin: cannot encode reply: {error}");
                continue;
            }
        };
        let correlation = reply.correlation_id();
        let frame_size = 8 + encoded.len();
        let mut out = Vec::with_capacity(4 + frame_size);
        out.extend_from_slice(&(frame_size as u32).to_le_bytes());
        out.extend_from_slice(&correlation.to_le_bytes());
        out.extend_from_slice(&encoded);
        let mut stdout = std::io::stdout();
        if stdout.write_all(&out).and_then(|_| stdout.flush()).is_err() {
            return;
        }
        if shutdown {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(arguments: serde_json::Value) -> AdapterCall {
        AdapterCall {
            operation_id: "op_render".to_string(),
            attempt_id: "att_render".to_string(),
            tool: UNREAL_RENDER_TOOL_NAME.to_string(),
            tool_version: 1,
            arguments,
        }
    }

    fn render_args(output_dir: &Path) -> serde_json::Value {
        json!({
            "film_id": "film-1",
            "shot_id": "shot_01",
            "project_path": "C:/pilot/Film.uproject",
            "output_dir": output_dir.display().to_string(),
            "frame_start": 1,
            "frame_end": 4,
            "width": 1920,
            "height": 1080,
            "fps": 24,
            "format": "png",
            "revision": 1,
        })
    }

    fn synthetic_plugin() -> Plugin {
        Plugin::with_gate(
            "ins_unreal".to_string(),
            Arm::Synthetic,
            EngineGate::from_discovery(UnrealDiscovery::Absent),
            None,
        )
    }

    #[test]
    fn describe_advertises_the_render_tool_and_the_protocol() {
        let RpcReply::Description {
            handshake, tools, ..
        } = synthetic_plugin().handle(RpcMessage::describe(1))
        else {
            panic!("describe must answer with a description");
        };
        assert_eq!(handshake.integration_id, "wind-integration-unreal");
        assert_eq!(handshake.protocol_version, PROTOCOL_VERSION);
        assert_eq!(handshake.instance_id, "ins_unreal");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, UNREAL_RENDER_TOOL_NAME);
        // A gate without an engine must not claim health.
        assert_eq!(handshake.health, Health::Unavailable);
    }

    #[test]
    fn health_reports_the_engine_verdict() {
        let RpcReply::Health { health, detail, .. } =
            synthetic_plugin().handle(RpcMessage::health(2))
        else {
            panic!("health must answer with health");
        };
        assert_eq!(health, Health::Unavailable);
        assert!(detail.contains("no Unreal Engine 5.8"), "{detail}");
    }

    #[test]
    fn a_synthetic_render_writes_every_requested_frame() {
        let dir = tempfile::tempdir().unwrap();
        let plugin = synthetic_plugin();
        let reply = plugin.handle(RpcMessage::invoke(3, call(render_args(dir.path()))));
        let RpcReply::Outcome {
            outcome,
            verification,
            ..
        } = reply
        else {
            panic!("a render must answer with an outcome, got {reply:?}");
        };
        assert_eq!(verification, VerificationResult::Satisfied);
        let AdapterOutcome::Completed { observation } = outcome else {
            panic!("a completed render must be Completed");
        };
        assert_eq!(observation.payload["frames"], 4);
        assert_eq!(observation.artifacts.len(), 1);
        assert_eq!(observation.artifacts[0].kind, "image_sequence");
        for frame in 1..=4 {
            assert!(
                dir.path()
                    .join(format!("shot_01_rev1_{frame:04}.png"))
                    .is_file(),
                "frame {frame} must exist on disk"
            );
        }
    }

    #[test]
    fn a_synthetic_resume_keeps_the_frames_already_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("shot_01_rev1_0001.png"), b"existing").unwrap();
        let plugin = synthetic_plugin();
        let reply = plugin.handle(RpcMessage::invoke(4, call(render_args(dir.path()))));
        let RpcReply::Outcome {
            outcome,
            verification,
            ..
        } = reply
        else {
            panic!("a render must answer with an outcome");
        };
        assert_eq!(verification, VerificationResult::Satisfied);
        let AdapterOutcome::Completed { observation } = outcome else {
            panic!("a completed render must be Completed");
        };
        assert_eq!(observation.payload["frames"], 4);
        // The pre-existing frame is untouched; the resume rendered the rest.
        assert_eq!(
            std::fs::read(dir.path().join("shot_01_rev1_0001.png")).unwrap(),
            b"existing"
        );
    }

    #[test]
    fn an_engine_less_gate_refuses_before_any_effect() {
        let dir = tempfile::tempdir().unwrap();
        // The real arm needs the engine; the synthetic arm deliberately does
        // not, so the refusal is asserted where production would hit it.
        let plugin = Plugin::with_gate(
            "ins_unreal".to_string(),
            Arm::Real,
            EngineGate::from_discovery(UnrealDiscovery::Absent),
            None,
        );
        let reply = plugin.handle(RpcMessage::invoke(5, call(render_args(dir.path()))));
        let RpcReply::Error { error, .. } = reply else {
            panic!("a render without an engine must be refused, got {reply:?}");
        };
        assert_eq!(error.code, "CAPABILITY_UNAVAILABLE");
        assert!(
            dir.path()
                .read_dir()
                .map(|mut d| d.next().is_none())
                .unwrap_or(false),
            "a refused render must not create the output directory"
        );
    }

    #[test]
    fn reconcile_proves_frames_from_disk_without_rendering() {
        let dir = tempfile::tempdir().unwrap();
        // No frames yet: the effect is not provable, so the state is NoEffect.
        let plugin = synthetic_plugin();
        let RpcReply::Outcome { outcome, .. } =
            plugin.handle(RpcMessage::reconcile(6, call(render_args(dir.path()))))
        else {
            panic!("reconcile must answer with an outcome");
        };
        assert!(matches!(outcome, AdapterOutcome::NoEffect { .. }));

        // Render, then reconcile: the frames are the proof.
        let _ = plugin.handle(RpcMessage::invoke(7, call(render_args(dir.path()))));
        let RpcReply::Outcome { outcome, .. } =
            plugin.handle(RpcMessage::reconcile(8, call(render_args(dir.path()))))
        else {
            panic!("reconcile must answer with an outcome");
        };
        let AdapterOutcome::Completed { observation } = outcome else {
            panic!("reconcile over a full sequence must be Completed");
        };
        assert_eq!(
            observation.external_operation_id.as_deref(),
            Some("shot_01:rev1")
        );
    }
}
