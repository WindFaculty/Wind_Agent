//! `wind-blender-plugin` — the production Blender integration plugin process.
//!
//! The host launches this executable under a digest-pinned
//! [`PluginLaunchSpec`], exchanges the handshake line and then drives every
//! operation over the framed RPC contract. The plugin owns the Blender
//! mechanics: it discovers the locked Blender 4.5.x install, runs headless
//! `bpy` programs, reopens what it wrote (AC20 save-then-reopen), records a
//! provenance sidecar next to every artifact and answers crash reconciliation
//! from that durable evidence — never by re-running the effect.
//!
//! Fault injection (`WIND_BLENDER_FAULT_POINT`) is inert unless a test harness
//! sets it, exactly like the host's fault points.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use wind_integration_blender::{
    discover, export_blend, import_normalize_and_save, inspect_blend, sha256_file, validate_scene,
    BlenderDiscovery, BlenderError, BlenderInstall, BlenderScriptRunner, SceneInspectionReport,
    BLENDER_EXPORT_TOOL_NAME, BLENDER_INSPECT_TOOL_NAME, BLENDER_NORMALIZE_TOOL_NAME,
};
use wind_integration_sdk::{
    decode_message, encode_message, now_utc, AdapterCall, AdapterObservation, AdapterOutcome,
    ArtifactRef, Health, RpcError, RpcMessage, RpcReply, VerificationResult,
    MAX_RPC_PAYLOAD_BYTES, PROTOCOL_VERSION,
};

/// Plugin-side fault vocabulary (test harness only).
const FAULT_ENV: &str = "WIND_BLENDER_FAULT_POINT";
const FAULT_PIDFILE_ENV: &str = "WIND_BLENDER_FAULT_PIDFILE";
/// Maximum accepted inbound frame payload.
const MAX_FRAME_BYTES: usize = MAX_RPC_PAYLOAD_BYTES + 64 * 1024;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ArtifactSidecar {
    schema_version: u32,
    operation_id: String,
    attempt_id: String,
    tool: String,
    kind: String,
    asset_revision: String,
    target: String,
    sha256: String,
    created_at_ms: u64,
}

struct Plugin {
    identity: String,
    discovery: BlenderDiscovery,
    script_dir: PathBuf,
    runner_timeout: Duration,
    fault: Option<String>,
}

impl Plugin {
    fn new(identity: String) -> Self {
        let script_dir = std::env::temp_dir().join("wind-blender-plugin");
        Self {
            identity,
            discovery: discover(),
            script_dir,
            runner_timeout: Duration::from_secs(600),
            fault: std::env::var(FAULT_ENV).ok().filter(|value| !value.is_empty()),
        }
    }

    fn install(&self) -> Result<&BlenderInstall, BlenderError> {
        match &self.discovery {
            BlenderDiscovery::Found(install) => Ok(install),
            BlenderDiscovery::Locked { install } => Err(BlenderError::VersionLocked {
                expected: wind_integration_blender::LOCKED_VERSION_LABEL.to_string(),
                found: install.version().to_string(),
            }),
            BlenderDiscovery::Absent => Err(BlenderError::NotFound),
        }
    }

    fn runner(&self, install: &BlenderInstall) -> BlenderScriptRunner {
        BlenderScriptRunner::new(install.clone(), &self.script_dir)
            .with_timeout(self.runner_timeout)
    }

    fn handle(&self, message: RpcMessage) -> RpcReply {
        let correlation = message.correlation_id();
        match message {
            RpcMessage::Describe { .. } => self.describe(correlation),
            RpcMessage::Health { .. } => match &self.discovery {
                BlenderDiscovery::Found(install) => RpcReply::health(
                    correlation,
                    Health::Healthy,
                    format!(
                        "blender {} at {}",
                        install.version(),
                        install.executable().display()
                    ),
                ),
                BlenderDiscovery::Locked { install } => RpcReply::health(
                    correlation,
                    Health::Unavailable,
                    format!("blender {} is outside the locked series", install.version()),
                ),
                BlenderDiscovery::Absent => RpcReply::health(
                    correlation,
                    Health::Unavailable,
                    "no Blender 4.5.x installation was found".to_string(),
                ),
            },
            RpcMessage::Invoke { call, .. } => self.invoke(correlation, &call),
            RpcMessage::Reconcile { call, .. } => self.reconcile(correlation, &call),
            RpcMessage::Shutdown { .. } => RpcReply::ack(correlation),
        }
    }

    fn invoke(&self, correlation: u64, call: &AdapterCall) -> RpcReply {
        if let Some(fault) = self.fault.as_deref() {
            if fault == "hang" {
                self.hang(correlation);
            }
            if fault == "exit_before_effect" {
                eprintln!("wind-blender-plugin: exiting before the effect");
                std::process::exit(9);
            }
            if fault == "slow_effect" {
                std::thread::sleep(Duration::from_secs(3));
            }
        }
        let result = match call.tool.as_str() {
            BLENDER_INSPECT_TOOL_NAME => self.inspect(call),
            BLENDER_NORMALIZE_TOOL_NAME => self.normalize(call),
            BLENDER_EXPORT_TOOL_NAME => self.export(call),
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

    /// The advertised handshake reflects the real Blender state: a machine
    /// without the locked install fails negotiation instead of pretending.
    fn describe(&self, correlation: u64) -> RpcReply {
        let mut handshake = wind_integration_blender::tool::handshake(self.identity.clone());
        handshake.health = match &self.discovery {
            BlenderDiscovery::Found(_) => Health::Healthy,
            BlenderDiscovery::Locked { .. } | BlenderDiscovery::Absent => Health::Unavailable,
        };
        RpcReply::description(
            correlation,
            handshake,
            wind_integration_blender::tool::tool_definitions(),
        )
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
        eprintln!("wind-blender-plugin: hanging invoke for correlation {correlation}");
        std::thread::sleep(Duration::from_secs(600));
        std::process::exit(3);
    }

    fn inspect(
        &self,
        call: &AdapterCall,
    ) -> Result<(AdapterOutcome, VerificationResult), PluginFailure> {
        let blend_path = required_string(call, "blend_path")?;
        let blend = PathBuf::from(&blend_path);
        if !blend.is_file() {
            return Err(PluginFailure::new(
                "INVALID",
                format!("blend file {blend_path} does not exist"),
            ));
        }
        let install = self.install().map_err(PluginFailure::from)?;
        let runner = self.runner(install);
        let outcome = runner
            .run(&inspect_blend(&blend))
            .map_err(PluginFailure::from)?;
        let report = SceneInspectionReport::from_json(&outcome.require_result().map_err(PluginFailure::from)?)
            .map_err(PluginFailure::from)?;
        let validation = validate_scene(&report, blend.parent().unwrap_or(Path::new(".")));
        let payload = serde_json::json!({
            "blend_path": blend_path,
            "blender_version": report.blender_version,
            "fingerprint": report.fingerprint(),
            "objects": report.objects.len(),
            "materials": report.materials.len(),
            "textures": report.textures.len(),
            "valid": validation.is_valid(),
            "defects": validation.defects(),
            "report": serde_json::to_value(&report).unwrap_or(serde_json::Value::Null),
        });
        let verification = if validation.is_valid() {
            VerificationResult::Satisfied
        } else {
            VerificationResult::Failed {
                reason: format!("scene validation defects: {:?}", validation.defects()),
            }
        };
        Ok((
            AdapterOutcome::Completed {
                observation: AdapterObservation {
                    external_operation_id: None,
                    revisions: vec![report.blender_version.clone()],
                    artifacts: Vec::new(),
                    observed_at: now_utc(),
                    payload,
                },
            },
            verification,
        ))
    }

    fn normalize(
        &self,
        call: &AdapterCall,
    ) -> Result<(AdapterOutcome, VerificationResult), PluginFailure> {
        let asset_revision = required_string(call, "asset_revision")?;
        let source_path = required_string(call, "source_path")?;
        let blend_path = required_string(call, "blend_path")?;
        let origin = call
            .arguments
            .get("origin")
            .and_then(|value| value.as_str())
            .unwrap_or("bottom_center");
        if !Path::new(&source_path).is_file() {
            return Err(PluginFailure::new(
                "INVALID",
                format!("source asset {source_path} does not exist"),
            ));
        }
        let install = self.install().map_err(PluginFailure::from)?;
        let runner = self.runner(install);
        let origin_policy = if origin == "geometry" {
            wind_integration_blender::scene::OriginPolicy::Geometry
        } else {
            wind_integration_blender::scene::OriginPolicy::BottomCenter
        };
        let outcome = runner
            .run(&import_normalize_and_save(
                Path::new(&source_path),
                origin_policy,
                Path::new(&blend_path),
            ))
            .map_err(PluginFailure::from)?;
        let report = SceneInspectionReport::from_json(
            &outcome.require_result().map_err(PluginFailure::from)?,
        )
        .map_err(PluginFailure::from)?;

        if !Path::new(&blend_path).is_file() {
            return Err(PluginFailure::new(
                "EFFECT_UNKNOWN",
                "the save step reported success but the .blend is missing",
            ));
        }
        // AC20: prove the saved revision by reopening it in a fresh process and
        // comparing the fingerprint with the run that wrote it.
        let reopen = runner
            .run(&inspect_blend(Path::new(&blend_path)))
            .map_err(PluginFailure::from)?;
        let reopened = SceneInspectionReport::from_json(
            &reopen.require_result().map_err(PluginFailure::from)?,
        )
        .map_err(PluginFailure::from)?;
        let validation = validate_scene(&reopened, Path::new(&blend_path).parent().unwrap_or(Path::new(".")));
        let hash = sha256_file(Path::new(&blend_path)).map_err(PluginFailure::from)?;
        let sidecar = self.write_sidecar(
            call,
            &asset_revision,
            &blend_path,
            &hash,
            "blend",
        )?;
        // Fault injection: the effect (blend + sidecar) is durable, the reply
        // never is. The host must reconcile from the sidecar.
        if self.fault.as_deref() == Some("after_effect_before_result") {
            eprintln!("wind-blender-plugin: exiting after effect before result");
            std::process::exit(9);
        }

        let mut revisions = vec![asset_revision.clone()];
        revisions.push(format!("fingerprint:{}", reopened.fingerprint()));
        let verification = if !validation.is_valid() {
            VerificationResult::Failed {
                reason: format!("reopened scene defects: {:?}", validation.defects()),
            }
        } else if reopened.fingerprint() != report.fingerprint() {
            VerificationResult::Failed {
                reason: format!(
                    "reopened fingerprint {} differs from the save run {}",
                    reopened.fingerprint(),
                    report.fingerprint()
                ),
            }
        } else {
            VerificationResult::Satisfied
        };
        let payload = serde_json::json!({
            "blend_path": blend_path,
            "sha256": hash,
            "complete": verification.is_satisfied(),
            "defects": validation.defects(),
            "fingerprint": reopened.fingerprint(),
            "sidecar": sidecar,
            "blender_version": reopened.blender_version,
        });
        Ok((
            AdapterOutcome::Completed {
                observation: AdapterObservation {
                    external_operation_id: Some(hash.clone()),
                    revisions,
                    artifacts: vec![artifact(&blend_path, "blend", &hash)],
                    observed_at: now_utc(),
                    payload,
                },
            },
            verification,
        ))
    }

    fn export(
        &self,
        call: &AdapterCall,
    ) -> Result<(AdapterOutcome, VerificationResult), PluginFailure> {
        let asset_revision = required_string(call, "asset_revision")?;
        let blend_path = required_string(call, "blend_path")?;
        let target_path = required_string(call, "target_path")?;
        let format = required_string(call, "format")?;
        if !Path::new(&blend_path).is_file() {
            return Err(PluginFailure::new(
                "INVALID",
                format!("blend file {blend_path} does not exist"),
            ));
        }
        let install = self.install().map_err(PluginFailure::from)?;
        let runner = self.runner(install);
        let script = export_blend(
            Path::new(&blend_path),
            Path::new(&target_path),
            &format,
        )
        .map_err(PluginFailure::from)?;
        runner.run(&script).map_err(PluginFailure::from)?;
        let target = Path::new(&target_path);
        if !target.is_file() {
            return Err(PluginFailure::new(
                "EFFECT_UNKNOWN",
                format!("the export step reported success but {target_path} is missing"),
            ));
        }
        let hash = sha256_file(target).map_err(PluginFailure::from)?;
        let format_check = check_export_container(target, &format);
        let sidecar = self.write_sidecar(call, &asset_revision, &target_path, &hash, &format)?;
        // Fault injection: the export and its provenance are durable, the reply
        // never is.
        if self.fault.as_deref() == Some("after_effect_before_result") {
            eprintln!("wind-blender-plugin: exiting after effect before result");
            std::process::exit(9);
        }
        let verification = match &format_check {
            Ok(()) => VerificationResult::Satisfied,
            Err(reason) => VerificationResult::Failed {
                reason: reason.clone(),
            },
        };
        let payload = serde_json::json!({
            "target_path": target_path,
            "sha256": hash,
            "format": format,
            "bytes": std::fs::metadata(target).map(|meta| meta.len()).unwrap_or(0),
            "format_check": format_check.is_ok(),
            "sidecar": sidecar,
        });
        Ok((
            AdapterOutcome::Completed {
                observation: AdapterObservation {
                    external_operation_id: Some(hash.clone()),
                    revisions: vec![asset_revision],
                    artifacts: vec![artifact(&target_path, &format, &hash)],
                    observed_at: now_utc(),
                    payload,
                },
            },
            verification,
        ))
    }

    fn write_sidecar(
        &self,
        call: &AdapterCall,
        asset_revision: &str,
        target_path: &str,
        hash: &str,
        kind: &str,
    ) -> Result<String, PluginFailure> {
        let sidecar_path = format!("{target_path}.wind-artifact.json");
        let sidecar = ArtifactSidecar {
            schema_version: 1,
            operation_id: call.operation_id.clone(),
            attempt_id: call.attempt_id.clone(),
            tool: call.tool.clone(),
            kind: kind.to_string(),
            asset_revision: asset_revision.to_string(),
            target: target_path.to_string(),
            sha256: hash.to_string(),
            created_at_ms: wind_integration_blender::now_ms().max(0) as u64,
        };
        let encoded = serde_json::to_vec_pretty(&sidecar).map_err(|error| {
            PluginFailure::new("PROTOCOL", format!("cannot encode sidecar: {error}"))
        })?;
        std::fs::write(&sidecar_path, encoded).map_err(|error| {
            PluginFailure::new("EFFECT_UNKNOWN", format!("cannot write sidecar: {error}"))
        })?;
        Ok(sidecar_path)
    }

    /// Crash reconciliation: read the durable sidecar written as part of the
    /// effect. No sidecar -> the state is not provable and the host keeps it in
    /// NEEDS_ATTENTION.
    fn reconcile(&self, correlation: u64, call: &AdapterCall) -> RpcReply {
        let outcome = match call.tool.as_str() {
            BLENDER_INSPECT_TOOL_NAME => AdapterOutcome::NoEffect {
                observed_at: now_utc(),
            },
            BLENDER_NORMALIZE_TOOL_NAME => reconcile_artifact(call, "blend_path"),
            BLENDER_EXPORT_TOOL_NAME => reconcile_artifact(call, "target_path"),
            _ => {
                return RpcReply::error(
                    correlation,
                    RpcError::new("UNSUPPORTED", "unknown tool for reconciliation"),
                )
            }
        };
        RpcReply::outcome(
            correlation,
            outcome,
            VerificationResult::Unverifiable {
                reason: "reconciled from durable sidecar evidence".to_string(),
            },
        )
    }
}

fn reconcile_artifact(call: &AdapterCall, field: &str) -> AdapterOutcome {
    let Some(target) = call.arguments.get(field).and_then(|value| value.as_str()) else {
        return AdapterOutcome::Reconcile {
            external_operation_id: String::new(),
            reason: format!("recorded intent has no {field}"),
        };
    };
    let sidecar_path = format!("{target}.wind-artifact.json");
    let Ok(raw) = std::fs::read_to_string(&sidecar_path) else {
        return AdapterOutcome::Reconcile {
            external_operation_id: String::new(),
            reason: format!("no provenance sidecar at {sidecar_path}"),
        };
    };
    let Ok(sidecar) = serde_json::from_str::<ArtifactSidecar>(&raw) else {
        return AdapterOutcome::Reconcile {
            external_operation_id: String::new(),
            reason: format!("sidecar at {sidecar_path} is malformed"),
        };
    };
    if sidecar.operation_id != call.operation_id || sidecar.tool != call.tool {
        return AdapterOutcome::Reconcile {
            external_operation_id: String::new(),
            reason: "sidecar belongs to a different operation".to_string(),
        };
    }
    let path = Path::new(target);
    if !path.is_file() {
        return AdapterOutcome::Reconcile {
            external_operation_id: sidecar.sha256.clone(),
            reason: format!("sidecar exists but {target} is missing"),
        };
    }
    match sha256_file(path) {
        Ok(hash) if hash == sidecar.sha256 => AdapterOutcome::Completed {
            observation: AdapterObservation {
                external_operation_id: Some(hash.clone()),
                revisions: vec![
                    sidecar.asset_revision.clone(),
                    "reconciled_from_sidecar".to_string(),
                ],
                artifacts: vec![artifact(target, &sidecar.kind, &hash)],
                observed_at: now_utc(),
                payload: serde_json::json!({
                    "target": target,
                    "sha256": hash,
                    "reconciled_from": sidecar_path,
                }),
            },
        },
        Ok(hash) => AdapterOutcome::Reconcile {
            external_operation_id: hash.clone(),
            reason: format!(
                "artifact hash {hash} does not match the sidecar {}",
                sidecar.sha256
            ),
        },
        Err(error) => AdapterOutcome::Reconcile {
            external_operation_id: sidecar.sha256.clone(),
            reason: format!("cannot hash artifact: {error}"),
        },
    }
}

fn artifact(path: &str, kind: &str, hash: &str) -> ArtifactRef {
    let mut artifact = ArtifactRef::new(path, kind);
    artifact.hash = Some(hash.to_string());
    artifact
}

/// Format-level container check: a truncated or mislabeled export is a
/// verification failure, not a success.
fn check_export_container(path: &Path, format: &str) -> Result<(), String> {
    let bytes = std::fs::read(path).map_err(|error| format!("cannot read export: {error}"))?;
    if bytes.is_empty() {
        return Err("exported file is empty".to_string());
    }
    match format {
        "glb" => {
            if bytes.len() < 12 || &bytes[0..4] != b"glTF" {
                return Err("GLB magic bytes are missing".to_string());
            }
            let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
            let declared = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
            if version != 2 {
                return Err(format!("GLB version {version} is not 2"));
            }
            if declared != bytes.len() {
                return Err(format!(
                    "GLB declared {declared} bytes but the file is {} bytes",
                    bytes.len()
                ));
            }
            Ok(())
        }
        "fbx" => {
            if bytes.len() < 23 {
                return Err("FBX binary header is truncated".to_string());
            }
            if !bytes.starts_with(b"Kaydara FBX Binary  \0") {
                return Err("FBX binary signature is missing".to_string());
            }
            Ok(())
        }
        other => Err(format!("unsupported export format {other}")),
    }
}

fn required_string(call: &AdapterCall, field: &str) -> Result<String, PluginFailure> {
    call.arguments
        .get(field)
        .and_then(|value| value.as_str())
        .map(str::to_string)
        .ok_or_else(|| PluginFailure::new("INVALID", format!("{field} must be a string")))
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

impl From<BlenderError> for PluginFailure {
    fn from(error: BlenderError) -> Self {
        let code = match error {
            BlenderError::NotFound | BlenderError::VersionLocked { .. } => "CAPABILITY_UNAVAILABLE",
            BlenderError::Cancelled | BlenderError::Timeout { .. } => "EFFECT_UNKNOWN",
            BlenderError::UnsupportedFormat { .. } => "UNSUPPORTED",
            _ => "CRASHED",
        };
        Self::new(code, error.to_string())
    }
}

fn main() {
    let identity = std::env::var("WIND_PLUGIN_IDENTITY").unwrap_or_else(|_| "ins_blender".to_string());
    let plugin = Plugin::new(identity.clone());

    // Handshake line: version + protocol + capability + runtime-assigned identity.
    // The fault switches below exist so the host's launch rejection paths
    // (digest/protocol/size/malformed) can be exercised with a real process.
    let fault = std::env::var("WIND_BLENDER_FAULT_POINT").ok();
    let handshake = match fault.as_deref() {
        Some("bad_protocol") => serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"),
            "protocol_version": 999,
            "capabilities": ["blender"],
            "identity": identity,
        }),
        _ => serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"),
            "protocol_version": PROTOCOL_VERSION,
            "capabilities": ["blender"],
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
            eprintln!("wind-blender-plugin: oversize frame {size}");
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
                eprintln!("wind-blender-plugin: rejected frame: {error}");
                continue;
            }
        };
        let shutdown = matches!(message, RpcMessage::Shutdown { .. });
        let reply = plugin.handle(message);
        let encoded = match encode_message(&reply) {
            Ok(encoded) => encoded,
            Err(error) => {
                eprintln!("wind-blender-plugin: cannot encode reply: {error}");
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
