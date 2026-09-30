use super::*;

#[test]
fn a_missing_config_yields_the_packaged_blender_plugin() {
    let dir = tempfile::tempdir().unwrap();
    let config = IntegrationsConfig::load(dir.path()).unwrap();
    assert_eq!(config.plugin.len(), 1);
    assert_eq!(config.plugin[0].id, "blender");
    assert!(config.plugin[0].enabled.unwrap_or(true));
}

#[test]
fn grants_require_broker_allow_and_reject_unmapped_resources() {
    use wind_integration_sdk::{
        IdempotencySpec, PermissionSpec, ResourceRequirement, ResourceScope, ToolDefinition,
        VerificationKind, VerificationSpec,
    };
    let dir = tempfile::tempdir().unwrap();
    let broker = CapabilityBroker::permissive(dir.path());
    let tool = ToolDefinition {
        name: "asset.export".to_string(),
        version: 1,
        description: "export an asset".to_string(),
        input_schema: serde_json::json!({"type": "object"}),
        output_schema: serde_json::json!({"type": "object"}),
        effect_class: wind_integration_sdk::EffectClass::IdempotentWrite,
        resources: vec![ResourceRequirement::new(
            "blend_file",
            "{{blend_path}}",
            ResourceScope::Shared,
        )],
        timeout_ms: 1_000,
        cancelable: true,
        idempotency: IdempotencySpec::keyed("asset_revision"),
        verification: VerificationSpec::new(VerificationKind::ArtifactReopen, "asset"),
        compensation: None,
        permissions: PermissionSpec::new(&["asset:write"]),
    };
    let blend = dir.path().join("cube.blend");
    let arguments = serde_json::json!({
        "asset_revision": "rev-1",
        "blend_path": blend,
        "target_path": dir.path().join("cube.glb"),
        "format": "glb",
    });
    let grants = grants_for(&broker, &tool, &arguments, "iop_test", "att_test").unwrap();
    assert_eq!(grants.grants.len(), 1);
    assert_eq!(
        grants.grants[0].resource,
        format!(
            "binary_asset:{}",
            blend.to_string_lossy().replace('\\', "/").to_lowercase()
        )
    );
    assert_eq!(grants.grants[0].scope, GrantScope::Shared);
    let audit = broker.audit_snapshot();
    assert_eq!(audit[0].actor, "integration:asset.export");
    assert_eq!(audit[0].session.as_deref(), Some("iop_test"));
    assert_eq!(audit[0].task.as_deref(), Some("att_test"));
    let mut unmapped = tool.clone();
    unmapped.resources[0].kind = "gpu".to_string();
    assert!(matches!(
        grants_for(&broker, &unmapped, &arguments, "iop_test", "att_test"),
        Err(IntegrationRuntimeError::Denied(_))
    ));
}

#[test]
fn unreadable_config_is_a_startup_error() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("config")).unwrap();
    std::fs::write(dir.path().join("config/integrations.toml"), "not toml").unwrap();
    assert!(IntegrationsConfig::load(dir.path()).is_err());
}

/// A tool that publishes no resource gets no grant, no lease and no
/// revalidation from the gate, so it is refused here â€” before the broker
/// sees anything, which the empty audit chain proves.
#[test]
fn a_tool_that_declares_no_resource_is_refused_before_any_grant() {
    use wind_integration_sdk::{
        IdempotencySpec, PermissionSpec, ToolDefinition, VerificationKind, VerificationSpec,
    };
    let dir = tempfile::tempdir().unwrap();
    let broker = CapabilityBroker::permissive(dir.path());
    let tool = ToolDefinition {
        name: "capture.stop".to_string(),
        version: 1,
        description: "finalize and stop the recording".to_string(),
        input_schema: serde_json::json!({"type": "object"}),
        output_schema: serde_json::json!({"type": "object"}),
        effect_class: wind_integration_sdk::EffectClass::IdempotentWrite,
        resources: Vec::new(),
        timeout_ms: 1_000,
        cancelable: true,
        idempotency: IdempotencySpec::keyed("request_id"),
        verification: VerificationSpec::new(VerificationKind::Postcondition, "capture.stop"),
        compensation: None,
        permissions: PermissionSpec::new(&["capture.control"]),
    };
    let error = grants_for(
        &broker,
        &tool,
        &serde_json::json!({"request_id": "r1", "recording_id": "ses_1"}),
        "iop_test",
        "att_test",
    )
    .unwrap_err();
    assert!(
        matches!(&error, IntegrationRuntimeError::Denied(reason) if reason.contains("no mappable resource")),
        "{error}"
    );
    assert!(
        broker.audit_snapshot().is_empty(),
        "a tool with no resource must not reach the broker at all"
    );
}

/// A kind the broker maps must be a kind the gate can turn into the
/// identity it grants and leases. The capture kinds are the live
/// disagreement: the capability arm below maps `screen`/`audio`, and
/// `wind-workspace` has no `ResourceKind` for either, so today the pair is
/// refused by name. The assertion is the invariant, not today's outcome, so
/// it holds on both sides of that fix: a grant the gate cannot reproduce
/// exactly, or a refusal that does not name the kind, both fail here.
#[test]
fn a_kind_the_broker_maps_is_granted_with_a_gate_identity_or_refused_by_name() {
    use wind_integration_sdk::{
        IdempotencySpec, PermissionSpec, ResourceRequirement, ResourceScope, ToolDefinition,
        VerificationKind, VerificationSpec,
    };
    let dir = tempfile::tempdir().unwrap();
    let broker = CapabilityBroker::permissive(dir.path());
    for kind in ["screen", "audio"] {
        let tool = ToolDefinition {
            name: "capture.pause".to_string(),
            version: 1,
            description: "pause the recording timeline".to_string(),
            input_schema: serde_json::json!({"type": "object"}),
            output_schema: serde_json::json!({"type": "object"}),
            effect_class: wind_integration_sdk::EffectClass::IdempotentWrite,
            resources: vec![ResourceRequirement::new(
                kind,
                "selected",
                ResourceScope::Shared,
            )],
            timeout_ms: 1_000,
            cancelable: true,
            idempotency: IdempotencySpec::keyed("request_id"),
            verification: VerificationSpec::new(VerificationKind::Postcondition, "capture.pause"),
            compensation: None,
            permissions: PermissionSpec::new(&["capture.control"]),
        };
        match grants_for(
            &broker,
            &tool,
            &serde_json::json!({"request_id": "r1", "recording_id": "ses_1"}),
            "iop_test",
            "att_test",
        ) {
            Ok(grants) => {
                assert_eq!(grants.grants.len(), 1, "{kind} declares one resource");
                assert_eq!(
                    grants.grants[0].resource,
                    wind_integration_host::gate::canonical_resource(kind, "selected")
                        .expect("a granted identity is one the gate can reproduce"),
                    "the granted identity must be the leased one"
                );
            }
            Err(error) => {
                let reason = error.to_string();
                assert!(reason.contains(kind), "{kind} must be named in {reason}");
            }
        }
    }
}

/// `scripts/write-digest-sidecars.ps1` is the only producer of the capture
/// plugin's digest, and it is PowerShell while this parser is Rust. The
/// contract is 64 bare lowercase hex characters and nothing else, so the shapes
/// the script could plausibly emit are pinned here. A UTF-8 BOM is the one that
/// silently reads as "no pin" at runtime and surfaces only as an UNAVAILABLE
/// capability, so it is the first case.
#[test]
fn a_sidecar_the_build_script_writes_is_accepted_and_a_bom_is_not() {
    const DIGEST: &str = "e5dd30f2ce297f5b63ae9ad04db2c41bc02f214ab6fcf342eb3aca18655ff598";

    let dir = tempfile::tempdir().unwrap();
    let executable = dir.path().join("wind-capture-plugin.exe");
    std::fs::write(&executable, b"not the real binary").unwrap();
    let sidecar = dir.path().join("wind-capture-plugin.exe.sha256");

    let config = PluginConfig {
        id: "capture".to_string(),
        executable: Some(executable.display().to_string()),
        ..PluginConfig::default()
    };

    for (label, bytes) in [
        (
            "bare hex with the script's trailing LF",
            format!("{DIGEST}\n").into_bytes(),
        ),
        (
            "uppercase, which the comparison tolerates",
            format!("{}\n", DIGEST.to_uppercase()).into_bytes(),
        ),
        (
            "a BOM in front of the digest",
            [
                vec![0xEF, 0xBB, 0xBF],
                DIGEST.as_bytes().to_vec(),
                b"\n".to_vec(),
            ]
            .concat(),
        ),
        (
            "a sha256: prefix, which is not 64 characters",
            format!("sha256:{DIGEST}\n").into_bytes(),
        ),
    ] {
        std::fs::write(&sidecar, &bytes).unwrap();
        let spec = config.launch_spec(dir.path());
        match label {
            "bare hex with the script's trailing LF"
            | "uppercase, which the comparison tolerates" => {
                assert_eq!(
                    spec.as_ref().map(|spec| spec.expected_sha256.as_str()),
                    Ok(DIGEST),
                    "{label} must be a usable pin"
                );
            }
            _ => assert!(spec.is_err(), "{label} must be refused, not half-read"),
        }
    }
}

/// The regression behind `approval_spent`: a tool that declares two resources
/// is dispatched under ONE approval token, and the token is spent once.
///
/// `capture.start` declares both `screen` and `recording`. Before the fix the
/// first requirement spent the token and every later requirement of the same
/// call was denied with "approval is expired, revoked, or already consumed" —
/// so the tool could not be dispatched at all, approved or not.
///
/// The test grants the token against the FIRST requirement's own request, which
/// is what an operator's approval produces. It is deliberately the only grant:
/// `GrantedApprovalRegistry::grant` retains one entry per token, so a second
/// grant for the same token is unreachable by construction. That is the shape of
/// the bug, not a shortcut around it — the fix has to stop asking twice.
#[test]
fn one_approval_token_serves_every_resource_of_one_dispatch() {
    use wind_integration_sdk::{
        IdempotencySpec, PermissionSpec, ResourceRequirement, ResourceScope, ToolDefinition,
        VerificationKind, VerificationSpec,
    };

    let dir = tempfile::tempdir().unwrap();
    let broker = CapabilityBroker::permissive(dir.path());
    let tool = ToolDefinition {
        name: "capture.start".to_string(),
        version: 1,
        description: "start a screen recording".to_string(),
        input_schema: serde_json::json!({"type": "object"}),
        output_schema: serde_json::json!({"type": "object"}),
        effect_class: wind_integration_sdk::EffectClass::NonReversibleUnknown,
        resources: vec![
            ResourceRequirement::new("screen", "screen-0", ResourceScope::Shared),
            ResourceRequirement::new("recording", "clip-0.mp4", ResourceScope::Shared),
        ],
        timeout_ms: 1_000,
        cancelable: true,
        idempotency: IdempotencySpec::keyed("capture_revision"),
        verification: VerificationSpec::new(VerificationKind::ArtifactReopen, "recording"),
        compensation: None,
        permissions: PermissionSpec::new(&["screen:capture", "file:write"]),
    };
    let arguments = serde_json::json!({
        "capture_revision": "rev-1",
        "approval_id": "apr_capture_1",
    });

    // The approval the operator would have granted: the token bound to the
    // first requirement's capability, its canonical resource, and the arguments
    // as they stand before dispatch.
    let screen = wind_security::CapabilityRequest::new(
        "integration:capture.start".to_string(),
        wind_security::Capability::ScreenCapture,
        wind_integration_host::gate::canonical_resource("screen", "screen-0").unwrap(),
        arguments.clone(),
    )
    .with_session("iop_capture")
    .with_task("att_capture");
    broker.approvals().grant("apr_capture_1", &screen, 60);

    let grants = grants_for(&broker, &tool, &arguments, "iop_capture", "att_capture")
        .expect("one token must cover every resource of the same dispatch");
    assert_eq!(
        grants.grants.len(),
        2,
        "both resources are still granted: {grants:?}"
    );

    // The token is single-use and it is now gone, so a second dispatch of the
    // same call finds nothing to verify.
    let replay = grants_for(&broker, &tool, &arguments, "iop_capture", "att_capture");
    assert!(
        replay.is_err(),
        "a spent token must not authorize a second dispatch, got {replay:?}"
    );
}

/// `digest_pinned` has to answer "is the executable pinned", not "did the config
/// spell the digest out".
///
/// A plugin pinned by a `.sha256` sidecar is pinned. Reporting otherwise sent an
/// operator hunting for a config key that was never supposed to exist — and, on
/// the available path, the launcher has already compared the real bytes against
/// `spec.expected_sha256` and refused on a mismatch, so by then the answer is
/// known rather than assumed.
#[test]
fn an_unavailable_plugin_still_reports_whether_a_digest_pin_resolves() {
    const DIGEST: &str = "e5dd30f2ce297f5b63ae9ad04db2c41bc02f214ab6fcf342eb3aca18655ff598";

    let dir = tempfile::tempdir().unwrap();
    let executable = dir.path().join("plugin.exe");
    std::fs::write(&executable, b"not the real binary").unwrap();
    let sidecar = dir.path().join("plugin.exe.sha256");
    let base = PluginConfig {
        id: "capture".to_string(),
        executable: Some(executable.display().to_string()),
        ..PluginConfig::default()
    };

    // 1. Pinned by sidecar alone — the case that used to report `false`.
    std::fs::write(&sidecar, format!("{DIGEST}\n")).unwrap();
    let view = IntegrationRuntime::unavailable_view(&base, dir.path(), "handshake failed".into());
    assert!(
        view.digest_pinned,
        "a sidecar is a pin: reporting otherwise sends an operator after a config key \
         that does not exist"
    );
    assert_eq!(
        view.executable.as_deref(),
        Some(executable.to_string_lossy().as_ref())
    );
    assert_eq!(view.executable_sha256.as_deref(), Some(DIGEST));

    // 2. Pinned by config, no sidecar.
    std::fs::remove_file(&sidecar).unwrap();
    let by_config = PluginConfig {
        sha256: Some(DIGEST.to_string()),
        ..base.clone()
    };
    assert!(
        IntegrationRuntime::unavailable_view(&by_config, dir.path(), "down".into()).digest_pinned
    );

    // 3. No pin at all. This is the half that matters: `digest_pinned` must not
    //    be a constant `true`, or the field says nothing.
    let view = IntegrationRuntime::unavailable_view(&base, dir.path(), "down".into());
    assert!(
        !view.digest_pinned,
        "with no config pin and no sidecar the executable is NOT pinned"
    );
    assert_eq!(view.executable_sha256, None);

    // Whatever the pinning, the plugin is not running and must not claim a pid.
    assert_eq!(view.state, "UNAVAILABLE");
    assert_eq!(view.plugin_pid, None);
    assert!(view.tools.is_empty());
}
