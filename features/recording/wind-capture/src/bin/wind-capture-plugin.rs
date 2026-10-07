//! `wind-capture-plugin` — the production capture integration plugin process.
//!
//! The host launches this executable under a digest-pinned launch spec,
//! exchanges the handshake line and then drives every capture operation over the
//! framed RPC contract. The plugin owns no capture mechanics of its own: it
//! discovers the pinned FFmpeg, keeps one [`CaptureAdapter`] alive for the life
//! of the process and hands every `RpcMessage` straight to it. A machine
//! without the pinned FFmpeg fails the handshake instead of advertising a
//! recorder that cannot record.
//!
//! Fault injection (`WIND_CAPTURE_FAULT_POINT`) is inert unless a test harness
//! sets it, exactly like the host's and the Blender plugin's fault points.

#![allow(clippy::result_large_err)]

use std::io::{Read, Write};
use std::time::Duration;

use serde_json::Value;

use wind_capture::worker::{RealSegment, SegmentSource};
use wind_capture::{
    CaptureAdapter, CaptureConfig, CaptureError, CaptureTarget, Codec, DiskSegmentStore,
    EncoderProbe, FFmpegTool, MediaSpec, QualityProfile, SegmentFormat, TargetKind,
};
use wind_integration_sdk::{
    decode_message, encode_message, safe_diagnostic, AdapterCall, AdapterError, Health,
    IntegrationAdapter, IntegrationHandshake, RpcError, RpcMessage, RpcReply, ToolDefinition,
    VerificationResult, MAX_RPC_PAYLOAD_BYTES, PROTOCOL_VERSION,
};
use wind_security::grants::{GrantScope, GrantSet, ResourceGrant};

/// Plugin-side fault vocabulary (test harness only).
const FAULT_ENV: &str = "WIND_CAPTURE_FAULT_POINT";
/// Maximum accepted inbound frame payload.
const MAX_FRAME_BYTES: usize = MAX_RPC_PAYLOAD_BYTES + 64 * 1024;
/// The only operation that creates the live adapter.
const CAPTURE_START: &str = "capture.start";
/// The default target `CaptureAdapter::start_spec` applies to an absent
/// `target_id` argument.
const DEFAULT_TARGET_ID: &str = "monitor-1";

/// The pinned-FFmpeg gate: the plugin's own proof that the media backend it
/// depends on exists and is the pinned build. The verdict is kept rather than
/// the tool so handshake, health and every call answer from one measurement.
struct MediaGate {
    /// `Some(banner)` only when `FFmpegTool::discover` accepted the binary.
    version: Option<String>,
    /// The encoders FFmpeg actually advertises. Nothing is assumed: a codec it
    /// does not list is never offered to the worker, so a start fails with
    /// `EncoderUnavailable` rather than recording through a guess.
    probes: Vec<EncoderProbe>,
    detail: String,
}

impl MediaGate {
    /// Discover the pinned FFmpeg once, before the contract is advertised.
    fn probe() -> Self {
        match FFmpegTool::discover() {
            Ok(tool) => {
                let version = tool.version().to_string();
                let probes = encoder_probes(&tool);
                Self {
                    detail: format!("pinned ffmpeg {version}"),
                    version: Some(version),
                    probes,
                }
            }
            // A missing binary and a version outside the pin are the same fact
            // to the host: this capability cannot serve a call.
            Err(error) => Self {
                version: None,
                probes: Vec::new(),
                detail: error.to_string(),
            },
        }
    }

    fn is_healthy(&self) -> bool {
        self.version.is_some()
    }

    fn health(&self) -> Health {
        if self.is_healthy() {
            Health::Healthy
        } else {
            Health::Unavailable
        }
    }
}

/// Probe the encoders the pinned FFmpeg advertises, at the pinned reference
/// shape. Hardware entries come first so `select_encoder` prefers them; the
/// width is the reference profile, never an unmeasured 4K claim.
fn encoder_probes(tool: &FFmpegTool) -> Vec<EncoderProbe> {
    let advertised = tool.encoders();
    let has = |names: &[&str]| {
        names
            .iter()
            .any(|name| advertised.iter().any(|found| found == *name))
    };
    let spec = MediaSpec::hd1080p60();
    let (width, height) = (spec.width, spec.height);
    let mut probes = Vec::new();
    for (codec, hardware, names) in [
        (Codec::H264, true, &["h264_nvenc"][..]),
        (Codec::H264, false, &["libx264"][..]),
        (Codec::H265, false, &["libx265", "hevc_nvenc"][..]),
        (
            Codec::Av1,
            false,
            &["libaom-av1", "libsvtav1", "av1_nvenc"][..],
        ),
    ] {
        if has(names) {
            probes.push(EncoderProbe::new(codec, hardware, width, height));
        }
    }
    probes
}

/// The worker policy this plugin serves: the balanced profile, the efficient
/// floor and the encoders FFmpeg actually advertises.
fn capture_config(probes: &[EncoderProbe]) -> Result<CaptureConfig, CaptureError> {
    CaptureConfig::new(QualityProfile::balanced(), QualityProfile::efficient())
        .map(|config| config.with_probes(probes.to_vec()))
}

/// The plugin's advertised surface, read from a stateless adapter so the tool
/// list is always the adapter's own and never a second hand-written copy.
struct Contract {
    handshake: IntegrationHandshake,
    tools: Vec<ToolDefinition>,
}

fn contract(probes: &[EncoderProbe]) -> Result<Contract, String> {
    let config = capture_config(probes).map_err(|error| error.to_string())?;
    let adapter =
        CaptureAdapter::new(config, GrantSet::default()).map_err(|error| error.to_string())?;
    Ok(Contract {
        handshake: adapter.handshake().clone(),
        tools: adapter.tools(),
    })
}

/// Which arm this process records with. The production plugin is `Real`; the
/// unit tests are `Synthetic`, the same way `MediaGate` uses a fixture banner
/// on a machine with no FFmpeg — the RPC surface is exercised, the device is
/// not. The two are never mixed inside one process because the store's
/// container format has to agree with the source.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Arm {
    Real,
    Synthetic,
}

impl Arm {
    /// The container the store must be opened with. A `wseg` record is refused
    /// by `finalize_container`, so a real arm opened on a `Wseg` store would
    /// fail at publish rather than at configuration.
    fn format(self) -> SegmentFormat {
        match self {
            Self::Real => SegmentFormat::Mp4,
            Self::Synthetic => SegmentFormat::Wseg,
        }
    }
}

/// Where segments are published. `WIND_CAPTURE_DIR` overrides it; otherwise the
/// per-user application data directory, which is where a Windows desktop app
/// keeps state that has to outlive the process. There is no relative path: a
/// plugin launched by the host inherits a working directory nobody chose, and a
/// recording written there is not findable afterwards.
fn segment_root() -> std::path::PathBuf {
    if let Ok(dir) = std::env::var("WIND_CAPTURE_DIR") {
        if !dir.trim().is_empty() {
            return dir.into();
        }
    }
    std::env::var_os("LOCALAPPDATA")
        .map(|base| {
            std::path::Path::new(&base)
                .join("WindAgent")
                .join("recordings")
        })
        .unwrap_or_else(|| std::path::PathBuf::from("recordings"))
}

struct Plugin {
    /// Runtime-assigned identity. The plugin never chooses its own.
    identity: String,
    media: MediaGate,
    contract: Result<Contract, String>,
    /// The one live adapter. `CaptureAdapter` takes its grant set at
    /// construction, so it is created on the first `capture.start` and kept for
    /// the life of the process — that is what carries a recording's state
    /// across frames.
    live: Option<CaptureAdapter>,
    fault: Option<String>,
    /// The arm, and where a real recording's bytes are published. Both are
    /// process-wide: a recording is one thing, not a per-call choice.
    arm: Arm,
    segment_root: std::path::PathBuf,
}

impl Plugin {
    fn new(identity: String, fault: Option<String>) -> Self {
        Self::with_arm(identity, fault, Arm::Real, segment_root())
    }

    fn with_arm(
        identity: String,
        fault: Option<String>,
        arm: Arm,
        segment_root: std::path::PathBuf,
    ) -> Self {
        let media = MediaGate::probe();
        Self {
            contract: contract(&media.probes),
            identity,
            media,
            live: None,
            fault,
            arm,
            segment_root,
        }
    }

    fn contract(&self) -> Result<&Contract, RpcError> {
        self.contract
            .as_ref()
            .map_err(|reason| RpcError::new("PROTOCOL", reason.clone()))
    }

    fn handle(&mut self, message: RpcMessage) -> RpcReply {
        let correlation = message.correlation_id();
        match message {
            RpcMessage::Describe { .. } => self.describe(correlation),
            RpcMessage::Health { .. } => {
                RpcReply::health(correlation, self.media.health(), self.media.detail.clone())
            }
            RpcMessage::Invoke { call, .. } => self.invoke(correlation, &call),
            RpcMessage::Reconcile { call, .. } => self.reconcile(correlation, &call),
            RpcMessage::Shutdown { .. } => RpcReply::ack(correlation),
        }
    }

    /// The advertised handshake reflects the real machine: it carries the
    /// runtime-assigned identity and the discovered FFmpeg, and a machine
    /// without the pinned build reports `UNAVAILABLE` so the host fails
    /// negotiation instead of registering a recorder that cannot record.
    fn describe(&self, correlation: u64) -> RpcReply {
        let contract = match self.contract() {
            Ok(contract) => contract,
            Err(error) => return RpcReply::error(correlation, error),
        };
        let mut handshake = contract.handshake.clone();
        handshake.instance_id = self.identity.clone();
        handshake.health = self.media.health();
        handshake.application_version = self.media.version.clone();
        RpcReply::description(correlation, handshake, contract.tools.clone())
    }

    fn invoke(&mut self, correlation: u64, call: &AdapterCall) -> RpcReply {
        if let Some(fault) = self.fault.as_deref() {
            self.fault_before_effect(fault);
        }
        if !self.media.is_healthy() {
            return RpcReply::error(
                correlation,
                RpcError::new(
                    "CAPABILITY_UNAVAILABLE",
                    safe_diagnostic(&self.media.detail, 512),
                ),
            );
        }
        // Resolve the tool first: an unknown name is a typed refusal and never
        // reaches the worker, and the definition is the verification contract
        // the adapter must be judged against.
        let tool = match self.tool(call) {
            Ok(tool) => tool,
            Err(error) => return RpcReply::error(correlation, error),
        };
        let adapter = match self.adapter_for(call) {
            Ok(adapter) => adapter,
            Err(error) => return RpcReply::error(correlation, error),
        };
        match adapter.invoke(call) {
            Ok(outcome) => {
                let verification = adapter.verify(&tool.verification, &outcome);
                RpcReply::outcome(correlation, outcome, verification)
            }
            Err(error) => RpcReply::error(correlation, rpc_error(&error)),
        }
    }

    /// Crash reconciliation. The adapter owns the answer: it either re-derives
    /// the effect state from durable evidence or refuses. Capture keeps its
    /// recording state inside this process, so the refusal is the honest one
    /// and the host keeps the outcome UNKNOWN instead of guessing.
    fn reconcile(&mut self, correlation: u64, call: &AdapterCall) -> RpcReply {
        let reconciled = match self.live.as_mut() {
            Some(adapter) => adapter.reconcile_crash(call),
            None => Err(AdapterError::Unsupported(format!(
                "no recording was started in this plugin process for {}",
                call.tool
            ))),
        };
        match reconciled {
            Ok(outcome) => RpcReply::outcome(
                correlation,
                outcome,
                VerificationResult::Unverifiable {
                    reason: "reconciled by the capture adapter".to_string(),
                },
            ),
            Err(error) => RpcReply::error(correlation, rpc_error(&error)),
        }
    }

    fn tool(&self, call: &AdapterCall) -> Result<ToolDefinition, RpcError> {
        let contract = self.contract()?;
        contract
            .tools
            .iter()
            .find(|tool| tool.name == call.tool)
            .cloned()
            .ok_or_else(|| {
                RpcError::new(
                    "UNSUPPORTED",
                    format!("tool {} is not served by this plugin", call.tool),
                )
            })
    }

    fn adapter_for(&mut self, call: &AdapterCall) -> Result<&mut CaptureAdapter, RpcError> {
        if self.live.is_none() {
            if call.tool != CAPTURE_START {
                return Err(RpcError::new(
                    "NOT_FOUND",
                    format!(
                        "no recording has been started in this plugin process, so {} has nothing to read",
                        call.tool
                    ),
                ));
            }
            let config = capture_config(&self.media.probes)
                .map_err(|error| RpcError::new("PROTOCOL", error.to_string()))?;
            let adapter = CaptureAdapter::new(config, grant_set(&granted_resource(call)))
                .map_err(|error| RpcError::new("PROTOCOL", error.to_string()))?
                .with_disk_store(segment_store(&self.segment_root, self.arm)?)
                .with_source(self.source_for(call)?);
            self.live = Some(adapter);
        }
        self.live.as_mut().ok_or_else(|| {
            RpcError::new(
                "CRASHED",
                "the capture worker is no longer available".to_string(),
            )
        })
    }

    /// The source that produces this recording's bytes. Built here, not at
    /// construction, because a real arm needs the target the call named. The
    /// real arm carries no audio: a `capture.start` that did not ask for a
    /// route must not open a microphone, however good the capture is.
    fn source_for(&self, call: &AdapterCall) -> Result<SegmentSource, RpcError> {
        if self.arm == Arm::Synthetic {
            return Ok(SegmentSource::Synthetic);
        }
        let target = target_of(call);
        RealSegment::default_for(
            &target,
            &QualityProfile::balanced(),
            None,
            self.segment_root.join("scratch"),
        )
        .map(|plan| SegmentSource::Real(Box::new(plan)))
        .map_err(|error| RpcError::new("PROTOCOL", error.to_string()))
    }

    /// Test-only fault injection. The vocabulary mirrors the Blender plugin so
    /// the host's timeout, crash and launch-rejection paths can be exercised
    /// against a real process.
    fn fault_before_effect(&self, fault: &str) {
        match fault {
            "hang" => {
                eprintln!("wind-capture-plugin: hanging before the effect");
                std::thread::sleep(Duration::from_secs(600));
                std::process::exit(3);
            }
            "exit_before_effect" => {
                eprintln!("wind-capture-plugin: exiting before the effect");
                std::process::exit(9);
            }
            "slow_effect" => std::thread::sleep(Duration::from_secs(3)),
            _ => {}
        }
    }
}

/// The resource `capture.start` will require, read from the call with the same
/// default the adapter applies. The gate already authorized the call in the
/// host process before this frame arrived; the local grant only has to name
/// the identical resource, so it is built from `CaptureTarget::resource()`
/// rather than from a second format string that could drift. Collapsing the
/// kind to `Monitor` here would be the same string for a different grant, so
/// the kind is read too.
fn granted_resource(call: &AdapterCall) -> String {
    target_of(call).resource()
}

/// The target the call named, with the adapter's defaults for absent fields.
/// A `target_kind` outside the enum is a bad call and the adapter already
/// refuses it; the local grant mirrors the call either way.
fn target_of(call: &AdapterCall) -> CaptureTarget {
    let target_id = call
        .arguments
        .get("target_id")
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_TARGET_ID);
    let kind = match call.arguments.get("target_kind").and_then(Value::as_str) {
        Some("window") => TargetKind::Window,
        Some("region") => TargetKind::Region,
        _ => TargetKind::Monitor,
    };
    CaptureTarget::new(target_id, kind, "capture")
}

/// The store the recording is published through. Created once, on the first
/// start: an adapter with no store refuses rather than record into the heap,
/// and the refusal has to name a directory that exists.
fn segment_store(root: &std::path::Path, arm: Arm) -> Result<DiskSegmentStore, RpcError> {
    DiskSegmentStore::open(root, arm.format())
        .map_err(|error| RpcError::new("PROTOCOL", error.to_string()))
}

fn grant_set(resource: &str) -> GrantSet {
    GrantSet {
        grants: vec![ResourceGrant {
            grant_id: format!("local:{resource}"),
            resource: resource.to_string(),
            scope: GrantScope::Shared,
            lease_id: None,
            fencing_token: None,
            expires_at_ms: None,
        }],
    }
}

/// The SDK adapter vocabulary mapped onto the host's typed plugin errors.
/// `INVALID` and `UNSUPPORTED` are the two codes the host reads as "bad call"
/// and "not served"; the rest travel with their own code.
fn rpc_error(error: &AdapterError) -> RpcError {
    let message = safe_diagnostic(&error.to_string(), 512);
    match error {
        AdapterError::Invalid(_) => RpcError::new("INVALID", message),
        AdapterError::Unsupported(_) => RpcError::new("UNSUPPORTED", message),
        AdapterError::Crashed(_) | AdapterError::Timeout { .. } => {
            RpcError::new("CRASHED", message)
        }
        AdapterError::Protocol(_) => RpcError::new("PROTOCOL", message),
    }
}

/// Answer one inbound frame. A payload that is not a valid `RpcMessage` is
/// answered with a typed error against the frame's own correlation id: the host
/// is blocked on that id, and dropping the frame would read as a hung plugin.
fn answer(plugin: &mut Plugin, correlation: u64, payload: &[u8]) -> (RpcReply, bool) {
    match decode_message(payload) {
        Ok(message) => {
            let shutdown = matches!(message, RpcMessage::Shutdown { .. });
            (plugin.handle(message), shutdown)
        }
        Err(error) => (
            RpcReply::error(
                correlation,
                RpcError::new("PROTOCOL", safe_diagnostic(&error.to_string(), 512)),
            ),
            false,
        ),
    }
}

/// The handshake line: version + protocol + capability + runtime-assigned
/// identity. The switches below exist so the host's launch rejection paths
/// (protocol/size/malformed) can be exercised with a real process.
fn write_handshake(identity: &str, fault: Option<&str>) {
    let protocol_version = if fault == Some("bad_protocol") {
        PROTOCOL_VERSION + 998
    } else {
        PROTOCOL_VERSION
    };
    let handshake = serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "protocol_version": protocol_version,
        "capabilities": ["capture"],
        "identity": identity,
    });
    let mut stdout = std::io::stdout();
    match fault {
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

fn main() {
    let identity =
        std::env::var("WIND_PLUGIN_IDENTITY").unwrap_or_else(|_| "ins_capture".to_string());
    let fault = std::env::var(FAULT_ENV)
        .ok()
        .filter(|value| !value.is_empty());
    // The handshake goes out before FFmpeg is probed, so a slow or absent
    // backend never reads as a plugin that failed to launch.
    write_handshake(&identity, fault.as_deref());
    let mut plugin = Plugin::new(identity, fault);

    let mut stdin = std::io::stdin();
    loop {
        let mut prefix = [0u8; 4];
        if stdin.read_exact(&mut prefix).is_err() {
            return;
        }
        let size = u32::from_le_bytes(prefix) as usize;
        if size > MAX_FRAME_BYTES {
            eprintln!("wind-capture-plugin: oversize frame {size}");
            return;
        }
        let mut body = vec![0u8; size];
        if stdin.read_exact(&mut body).is_err() {
            return;
        }
        let mut frame = prefix.to_vec();
        frame.extend_from_slice(&body);
        // frame = [u32 size][u64 id][payload]. A frame that cannot even hold its
        // own id desynchronises the stream, so there is no id to answer.
        if frame.len() < 12 {
            return;
        }
        let correlation = u64::from_le_bytes(frame[4..12].try_into().expect("8-byte frame id"));
        let (reply, shutdown) = answer(&mut plugin, correlation, &frame[12..]);
        // A reply that cannot be encoded must still answer this correlation id.
        let encoded = match encode_message(&reply) {
            Ok(encoded) => encoded,
            Err(error) => {
                eprintln!("wind-capture-plugin: cannot encode reply: {error}");
                match encode_message(&RpcReply::error(
                    correlation,
                    RpcError::new("PROTOCOL", "the outcome exceeds the RPC payload limit"),
                )) {
                    Ok(encoded) => encoded,
                    Err(_) => return,
                }
            }
        };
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
    use wind_capture::CAPTURE_OPERATIONS;
    use wind_integration_sdk::{decode_reply, AdapterOutcome};

    const FIXTURE_BANNER: &str =
        "ffmpeg version 8.1.2 Copyright (c) 2000-2024 the FFmpeg developers";

    /// A plugin whose pin gate is satisfied, so the RPC surface is exercised on
    /// a machine with no FFmpeg at all. The gate itself is proven in
    /// `src/media/mod.rs`.
    fn plugin() -> Plugin {
        let probes = vec![EncoderProbe::new(Codec::H264, true, 1920, 1080)];
        let mut plugin = Plugin::with_arm(
            "ins_capture".to_string(),
            None,
            Arm::Synthetic,
            tempfile::tempdir().expect("a temp segment root").keep(),
        );
        plugin.media = MediaGate {
            version: Some(FIXTURE_BANNER.to_string()),
            probes: probes.clone(),
            detail: format!("pinned ffmpeg {FIXTURE_BANNER}"),
        };
        plugin.contract = Ok(contract(&probes).expect("the capture adapter is constructible"));
        plugin
    }

    fn call(tool: &str, arguments: Value) -> AdapterCall {
        AdapterCall {
            operation_id: format!("op_{tool}"),
            attempt_id: format!("att_{tool}"),
            tool: tool.to_string(),
            tool_version: 1,
            arguments,
        }
    }

    fn control(request_id: &str) -> Value {
        serde_json::json!({"request_id": request_id, "recording_id": "ses_1"})
    }

    fn invoke(plugin: &mut Plugin, correlation: u64, call: AdapterCall) -> RpcReply {
        let bytes = encode_message(&RpcMessage::invoke(correlation, call)).expect("encode");
        answer(plugin, correlation, &bytes).0
    }

    fn outcome(reply: RpcReply) -> Value {
        match reply {
            RpcReply::Outcome { outcome, .. } => match outcome {
                AdapterOutcome::Completed { observation } => observation.payload,
                other => panic!("a capture operation completes: {other:?}"),
            },
            other => panic!("expected an outcome: {other:?}"),
        }
    }

    fn error(reply: RpcReply) -> RpcError {
        match reply {
            RpcReply::Error { error, .. } => error,
            other => panic!("expected a typed error: {other:?}"),
        }
    }

    #[test]
    fn a_capture_start_round_trips_through_the_framed_handler() {
        let mut plugin = plugin();
        let request = RpcMessage::invoke(7, call(CAPTURE_START, control("r1")));
        let bytes = encode_message(&request).expect("encode the request");
        let decoded = decode_message(&bytes).expect("decode the request");
        assert_eq!(decoded.correlation_id(), 7);
        let reply = plugin.handle(decoded);
        let reply_bytes = encode_message(&reply).expect("encode the reply");
        // The host proves a reply answers its request before it trusts it.
        let paired = decode_reply(&reply_bytes, &request).expect("the reply answers the request");
        let payload = outcome(paired);
        assert_eq!(payload["recording_id"], "ses_1");
        assert_eq!(payload["operation"], "start");
        assert_eq!(payload["state"], "recording");
        assert_eq!(payload["applied"].as_bool(), Some(true));
    }

    #[test]
    fn the_handshake_advertises_the_operations_and_the_protocol_version() {
        let mut plugin = plugin();
        let RpcReply::Description {
            handshake, tools, ..
        } = plugin.handle(RpcMessage::describe(1))
        else {
            panic!("describe answers a description");
        };
        assert_eq!(handshake.integration_id, "capture");
        assert_eq!(handshake.protocol_version, PROTOCOL_VERSION);
        assert_eq!(handshake.instance_id, "ins_capture");
        assert_eq!(handshake.health, Health::Healthy);
        assert_eq!(
            handshake.application_version.as_deref(),
            Some(FIXTURE_BANNER)
        );
        assert_eq!(
            handshake.supported_operations,
            CAPTURE_OPERATIONS
                .iter()
                .map(|operation| operation.to_string())
                .collect::<Vec<_>>()
        );
        // The host rejects a handshake that advertises an operation without a
        // tool definition, and validates every definition before registering.
        assert!(wind_integration_sdk::check_handshake(&handshake).is_empty());
        for operation in CAPTURE_OPERATIONS {
            let tool = tools
                .iter()
                .find(|tool| tool.name == *operation)
                .unwrap_or_else(|| panic!("{operation} is published"));
            assert!(tool.validate().is_ok(), "{operation}");
        }
        assert_eq!(tools.len(), CAPTURE_OPERATIONS.len());
    }

    #[test]
    fn a_malformed_frame_is_answered_with_a_typed_error() {
        let mut plugin = plugin();
        for payload in [
            &b"{\"kind\":\"invoke\""[..],
            &b"not json at all"[..],
            &b" "[..],
            &b"{}"[..],
            &b"[1,2,3]"[..],
            &b"{\"kind\":\"health\",\"schema_version\":999,\"correlation_id\":7}"[..],
        ] {
            let (reply, shutdown) = answer(&mut plugin, 7, payload);
            assert!(!shutdown, "{payload:?} is not a shutdown");
            match reply {
                RpcReply::Error {
                    correlation_id,
                    error,
                    ..
                } => {
                    assert_eq!(correlation_id, 7, "{payload:?} is answered on its own id");
                    assert_eq!(error.code, "PROTOCOL", "{payload:?}");
                }
                other => panic!("a malformed frame must not be accepted: {other:?}"),
            }
        }
        assert!(plugin.live.is_none(), "no frame reached the worker");
    }

    #[test]
    fn an_unknown_tool_is_refused_before_the_worker_sees_it() {
        let mut plugin = plugin();
        let reply = invoke(&mut plugin, 3, call("capture.eject", control("r1")));
        let error = error(reply);
        assert_eq!(error.code, "UNSUPPORTED");
        assert!(error.message.contains("capture.eject"), "{error:?}");
        assert!(plugin.live.is_none(), "nothing was started");
    }

    /// A machine without the pinned FFmpeg never advertises a recorder: the
    /// handshake is refused by the host, health says so, and a call is a typed
    /// error rather than a silent success.
    #[test]
    fn a_missing_or_mismatched_ffmpeg_fails_closed() {
        let mut plugin = plugin();
        plugin.media = MediaGate {
            version: None,
            probes: Vec::new(),
            detail: "ffmpeg is not available: ffmpeg is not the pinned FFmpeg 8 (major Some(7))"
                .to_string(),
        };
        let RpcReply::Description { handshake, .. } = plugin.handle(RpcMessage::describe(1)) else {
            panic!("describe answers a description");
        };
        assert_eq!(handshake.health, Health::Unavailable);
        assert!(handshake.application_version.is_none());
        assert!(
            !wind_integration_sdk::check_handshake(&handshake).is_empty(),
            "an UNAVAILABLE handshake must fail negotiation"
        );
        let RpcReply::Health { health, detail, .. } = plugin.handle(RpcMessage::health(2)) else {
            panic!("health answers a health");
        };
        assert_eq!(health, Health::Unavailable);
        assert!(detail.contains("pinned FFmpeg"), "{detail}");

        let failure = error(invoke(&mut plugin, 4, call(CAPTURE_START, control("r1"))));
        assert_eq!(failure.code, "CAPABILITY_UNAVAILABLE");
        assert!(failure.message.contains("FFmpeg"), "{failure:?}");
        assert!(plugin.live.is_none(), "no worker was built");
    }

    #[test]
    fn crash_reconciliation_is_refused_rather_than_guessed() {
        let mut plugin = plugin();
        let start = call(CAPTURE_START, control("r1"));
        outcome(invoke(&mut plugin, 1, start.clone()));
        let bytes = encode_message(&RpcMessage::reconcile(5, start)).expect("encode");
        let (reply, _) = answer(&mut plugin, 5, &bytes);
        let failure = error(reply);
        assert_eq!(failure.code, "UNSUPPORTED");
        assert!(failure.message.contains("capture.start"), "{failure:?}");
    }

    /// The local grant is built from the same resource the worker will require,
    /// including the default the adapter applies to an absent `target_id`.
    #[test]
    fn the_live_adapter_is_granted_the_target_the_call_names() {
        assert_eq!(
            granted_resource(&call(CAPTURE_START, Value::Null)),
            "screen:monitor-1"
        );
        assert_eq!(
            granted_resource(&call(CAPTURE_START, control("r1"))),
            "screen:monitor-1"
        );
        assert_eq!(
            granted_resource(&call(
                CAPTURE_START,
                serde_json::json!({"recording_id": "ses_1", "target_id": "display-b"})
            )),
            "screen:display-b"
        );
    }

    /// The operations run through the plugin exactly as the in-process path
    /// runs them: one adapter, one recording, one receipt per call. The stop
    /// reports the full segment list and the export merges it — the two facts
    /// the film side attaches as a take artifact.
    #[test]
    fn the_whole_control_surface_runs_through_one_plugin() {
        let mut plugin = plugin();
        let script = [
            (CAPTURE_START, control("r1"), "recording"),
            (
                "capture.marker",
                serde_json::json!({"request_id": "r2", "recording_id": "ses_1", "marker_id": "m1"}),
                "recording",
            ),
            ("capture.pause", control("r3"), "paused"),
            ("capture.resume", control("r4"), "recording"),
            ("capture.stop", control("r5"), "stopped"),
        ];
        let mut stopped = serde_json::Value::Null;
        for (index, (tool, arguments, state)) in script.into_iter().enumerate() {
            let correlation = index as u64 + 1;
            let payload = outcome(invoke(&mut plugin, correlation, call(tool, arguments)));
            assert_eq!(payload["state"], state, "{tool}");
            assert_eq!(payload["recording_id"], "ses_1", "{tool}");
            stopped = payload;
        }
        // `capture.stop` returns every segment the session produced: the
        // synthetic arm finalized exactly one, in the `wseg` container.
        let records = stopped["segment_records"]
            .as_array()
            .expect("a stop reports its segment list");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0]["segment_id"], "seg-000001");
        assert_eq!(records[0]["state"], "FINALIZED");
        assert_eq!(records[0]["container"], "wseg");

        let payload = outcome(invoke(
            &mut plugin,
            6,
            call(
                "capture.status",
                serde_json::json!({"recording_id": "ses_1"}),
            ),
        ));
        assert_eq!(payload["state"], "stopped");
        assert_eq!(payload["segments"].as_u64(), Some(1));
        assert_eq!(payload["segment_records"].as_array().map(Vec::len), Some(1));

        // Export merges the finalized synthetic segment into an artifact, and
        // the sources survive.
        let exported = outcome(invoke(
            &mut plugin,
            7,
            call(
                "capture.export",
                serde_json::json!({
                    "request_id": "r7",
                    "recording_id": "ses_1",
                    "export_id": "art_take1",
                }),
            ),
        ));
        assert_eq!(exported["artifact_id"], "art_take1");
        assert_eq!(exported["merged"], true);
        assert_eq!(exported["sources"], serde_json::json!(["seg-000001"]));
        assert!(exported["byte_len"].as_u64().unwrap_or(0) > 0);
        assert_eq!(
            exported["sha256"].as_str().map(str::len),
            Some(64),
            "{exported}"
        );
    }

    /// Exporting a segment the recording does not hold is a typed refusal, not
    /// an empty artifact.
    #[test]
    fn an_export_of_an_unknown_segment_is_refused() {
        let mut plugin = plugin();
        outcome(invoke(&mut plugin, 1, call(CAPTURE_START, control("r1"))));
        outcome(invoke(&mut plugin, 2, call("capture.stop", control("r2"))));
        let failure = error(invoke(
            &mut plugin,
            3,
            call(
                "capture.export",
                serde_json::json!({
                    "request_id": "r3",
                    "recording_id": "ses_1",
                    "export_id": "art_missing",
                    "segment_ids": ["seg-999999"],
                }),
            ),
        ));
        assert_eq!(failure.code, "INVALID");
        assert!(
            failure.message.contains("no finalized segment"),
            "{failure:?}"
        );
    }

    /// A control call before any start has nothing to read: the plugin says so
    /// instead of inventing a recording.
    #[test]
    fn a_read_before_any_start_reports_no_recording() {
        let mut plugin = plugin();
        let failure = error(invoke(
            &mut plugin,
            6,
            call(
                "capture.status",
                serde_json::json!({"recording_id": "ses_1"}),
            ),
        ));
        assert_eq!(failure.code, "NOT_FOUND");
        assert!(failure.message.contains("capture.status"), "{failure:?}");
    }

    /// A shutdown is the one reply that ends the process.
    #[test]
    fn a_shutdown_is_acknowledged_and_ends_the_loop() {
        let mut plugin = plugin();
        let bytes = encode_message(&RpcMessage::shutdown(9)).expect("encode");
        let (reply, shutdown) = answer(&mut plugin, 9, &bytes);
        assert!(shutdown);
        assert!(matches!(
            reply,
            RpcReply::Ack {
                correlation_id: 9,
                ..
            }
        ));
    }
}
