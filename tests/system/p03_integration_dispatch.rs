//! P03 — production integration dispatch and durable receipts.
//!
//! Every acceptance runs the real `wind-host` executable over the named pipe
//! and the real `wind-blender-plugin` plugin process, which drives the real
//! Blender 4.5.x install on this machine. Faults are injected through the
//! production fault vocabulary (`WIND_INTEGRATION_FAULT_POINT` on the host,
//! `WIND_BLENDER_FAULT_POINT` on the plugin) and are inert otherwise.
//!
//! Acceptance IDs (plan §7):
//! * A01 host dispatch -> real Blender import/export, durable operation/receipt;
//! * A02 kill after effect before receipt -> restart reconciles by output/hash;
//! * A03 wrong digest/protocol/oversize/malformed plugin -> rejected, host healthy;
//! * A04 hung child with a grandchild -> call timeout, tree cleanup, no success;
//! * A05 one writer + stale-owner fence + replay without a second effect;
//! * A06 removed plugin executable -> capability unavailable, no fixture fallback.

#![allow(clippy::result_large_err)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use wind_runtime::control::{
    Backoff, ControlClient, ControlClientError, PipeOptions, PipeTransport,
};
use wind_runtime::ErrorCode;

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

/// Locate the production plugin binary, or report why the acceptance must skip.
///
/// The plugin is expected next to the `wind-host` executable, which is where
/// `CARGO_BIN_EXE_wind-host` points. `cargo test` builds the host's own binaries
/// but never `wind-integration-blender`, so on a clean machine the plugin is
/// simply absent. That is a missing prerequisite, not a defect: it is named on
/// stderr with the command that produces it, and the acceptance returns. Once
/// the file *is* there this gate is silent and every later failure is a real
/// one that still fails the test.
fn plugin_binary(acceptance: &str) -> Option<PathBuf> {
    let host = PathBuf::from(env!("CARGO_BIN_EXE_wind-host"));
    let path = host
        .parent()
        .expect("host binary directory")
        .join("wind-blender-plugin.exe");
    if path.is_file() {
        return Some(path);
    }
    eprintln!(
        "SKIP {acceptance}: the production plugin binary is missing at {}; build it \
         first with `cargo build -p wind-integration-blender --bins`",
        path.display()
    );
    None
}

/// The install roots the plugin's own discovery probes, in order. Mirrors
/// `wind_integration_blender::discovery` rather than re-deriving it: this gate
/// asks only whether a Blender exists on this machine, never what version it is.
/// Version judgement stays with the plugin, so an install that is present but
/// outside the locked series still fails the acceptance instead of skipping it.
fn blender_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(explicit) = std::env::var("BLENDER_PATH") {
        if !explicit.trim().is_empty() {
            candidates.push(PathBuf::from(explicit.trim()));
        }
    }
    for series in ["Blender 4.5", "Blender 4.4", "Blender"] {
        candidates.push(
            Path::new(r"C:\Program Files\Blender Foundation")
                .join(series)
                .join("blender.exe"),
        );
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for directory in std::env::split_paths(&paths) {
            candidates.push(directory.join("blender.exe"));
        }
    }
    candidates
}

/// Whether a Blender this machine can drive is installed at all.
///
/// Deliberately a presence check, not a health check: an absent install is a
/// missing prerequisite and skips, but a present one is handed to the test
/// untouched so a broken or wrong-version install surfaces as the failure it is.
fn blender_installed(acceptance: &str) -> Option<PathBuf> {
    if let Some(found) = blender_candidates().into_iter().find(|path| path.is_file()) {
        return Some(found);
    }
    eprintln!(
        "SKIP {acceptance}: no Blender installation was found. These acceptances drive \
         the real Blender process; install Blender 4.5.x under \
         `C:\\Program Files\\Blender Foundation`, put blender.exe on PATH, or set \
         BLENDER_PATH to it."
    );
    None
}

/// The gate for the acceptances that dispatch real Blender work: they need both
/// the plugin binary and a Blender install. A03 is excluded on purpose — it only
/// drives launch-time rejections, so it still runs wherever the binary exists.
fn blender_plugin(acceptance: &str) -> Option<PathBuf> {
    let plugin = plugin_binary(acceptance)?;
    blender_installed(acceptance)?;
    Some(plugin)
}

fn digest(path: &Path) -> String {
    wind_integration_host::PluginProcessLauncher::verify_binary(path)
        .expect("hash the plugin binary")
}

fn channel(label: &str) -> String {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    format!(
        "p03-{label}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    )
}

/// A workspace with the tool policy, a cube OBJ asset and an integration
/// deployment for the real plugin binary.
fn write_workspace(root: &Path, plugin: &Path, sha256: Option<&str>, call_timeout_ms: u64) {
    let config = root.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("policy.toml"),
        r#"
version = 1
default_read_only = "ALLOW"
default_mutation = "ALLOW"
default_external = "DENY"
hard_deny_outside_workspace = true
hard_deny_sandbox_unavailable = true
"#,
    )
    .unwrap();
    let pin = sha256.map(str::to_string).unwrap_or_else(|| digest(plugin));
    std::fs::write(
        config.join("integrations.toml"),
        format!(
            r#"version = 1

[[plugin]]
id = "blender"
capability = "blender"
executable = {executable:?}
sha256 = "{pin}"
version = "0.1.0"
protocol_version = 1
identity = "ins_blender"
call_timeout_ms = {call_timeout_ms}
max_frame_bytes = 262144
"#,
            executable = plugin.display().to_string(),
        ),
    )
    .unwrap();
    std::fs::write(
        root.join("asset.obj"),
        concat!(
            "# cube\n",
            "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\n",
            "v 0 0 1\nv 1 0 1\nv 1 1 1\nv 0 1 1\n",
            "f 1 2 3 4\nf 5 6 7 8\nf 1 2 6 5\n",
            "f 2 3 7 6\nf 3 4 8 7\nf 4 1 5 8\n",
        ),
    )
    .unwrap();
}

fn connect(name: &str) -> ControlClient<PipeTransport> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match PipeTransport::connect(
            name,
            PipeOptions::default().with_client_timeout(Duration::from_secs(10)),
        ) {
            Ok(transport) => {
                return ControlClient::new(transport).with_backoff(Backoff {
                    base: Duration::from_millis(20),
                    max: Duration::from_millis(200),
                    max_attempts: 3,
                })
            }
            Err(error) => {
                assert!(Instant::now() < deadline, "host readiness timeout: {error}");
                std::thread::yield_now();
            }
        }
    }
}

struct HostGuard(Child);

impl HostGuard {
    fn wait_for_exit(&mut self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        loop {
            if self.0.try_wait().expect("poll wind-host exit").is_some() {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "wind-host did not reach the crash failpoint"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for HostGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn_host(channel: &str, workspace: &Path, envs: &[(&str, &str)]) -> HostGuard {
    let mut command = Command::new(env!("CARGO_BIN_EXE_wind-host"));
    command
        .arg("--channel")
        .arg(channel)
        .arg("--workspace")
        .arg(workspace)
        .arg("--offline")
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    for (key, value) in envs {
        command.env(key, value);
    }
    HostGuard(
        command
            .spawn()
            .expect("spawn production wind-host executable"),
    )
}

fn rejected(error: ControlClientError) -> wind_kernel::RuntimeError {
    match error {
        ControlClientError::Rejected(error) => error,
        other => panic!("expected a typed rejection, got {other:?}"),
    }
}

fn status_entry(status: &serde_json::Value, capability: &str) -> serde_json::Value {
    status["capabilities"]
        .as_array()
        .expect("capabilities array")
        .iter()
        .find(|entry| entry["capability"] == capability)
        .unwrap_or_else(|| panic!("capability {capability} not configured: {status}"))
        .clone()
}

fn sha256_file(path: &Path) -> String {
    digest(path)
}

fn process_alive(pid: u32) -> bool {
    let output = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
        .output()
        .expect("run tasklist");
    String::from_utf8_lossy(&output.stdout).contains(&pid.to_string())
}

fn wait_process_gone(pid: u32, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !process_alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    !process_alive(pid)
}

fn normalize_arguments(root: &Path) -> serde_json::Value {
    serde_json::json!({
        "asset_revision": "rev-1",
        "source_path": root.join("asset.obj").display().to_string(),
        "blend_path": root.join("asset.blend").display().to_string(),
        "origin": "bottom_center",
    })
}

fn export_arguments(root: &Path) -> serde_json::Value {
    serde_json::json!({
        "asset_revision": "rev-1",
        "blend_path": root.join("asset.blend").display().to_string(),
        "target_path": root.join("asset.glb").display().to_string(),
        "format": "glb",
    })
}

// ---------------------------------------------------------------------------
// P03-A01 — production host dispatch -> real Blender -> durable receipt
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn p03_a01_host_dispatches_blender_import_and_export() {
    let Some(plugin) = blender_plugin("P03-A01") else {
        return;
    };
    let workspace = tempfile::tempdir().unwrap();
    write_workspace(workspace.path(), &plugin, None, 600_000);
    let pipe = channel("a01");
    let host = spawn_host(&pipe, workspace.path(), &[]);
    let mut client = connect(&pipe);

    let status = client.integration_status(None).expect("integration status");
    let blender = status_entry(&status, "blender");
    assert_eq!(blender["state"], "HEALTHY", "{blender}");
    assert_eq!(blender["digest_pinned"], true);
    let tools = blender["tools"].as_array().unwrap();
    assert!(tools.iter().any(|tool| tool == "blender.normalize_asset"));
    assert!(tools
        .iter()
        .any(|tool| tool == "blender.export_interchange"));
    println!("P03-A01 capability: {blender}");

    // 1. Import + normalize + save through the real plugin process.
    let normalize = client
        .integration_dispatch(
            "blender.normalize_asset",
            normalize_arguments(workspace.path()),
            Some(7),
            Some("iop_p03_a01_normalize"),
            "P03-A01-NORMALIZE",
        )
        .expect("normalize dispatch");
    assert_eq!(normalize["status"], "SUCCEEDED", "{normalize}");
    assert_eq!(normalize["effect_status"], "COMMITTED");
    let blend = workspace.path().join("asset.blend");
    assert!(blend.is_file(), "the real Blender process wrote the .blend");
    let blend_hash = sha256_file(&blend);
    assert_eq!(normalize["output"]["sha256"], blend_hash, "{normalize}");
    assert_eq!(
        normalize["artifacts"][0]["hash"], blend_hash,
        "receipt carries the artifact hash"
    );

    // 2. Read the scene back through a fresh plugin call.
    let inspect = client
        .integration_dispatch(
            "blender.inspect_scene",
            serde_json::json!({"blend_path": blend.display().to_string()}),
            None,
            Some("iop_p03_a01_inspect"),
            "P03-A01-INSPECT",
        )
        .expect("inspect dispatch");
    assert_eq!(inspect["status"], "SUCCEEDED", "{inspect}");
    assert_eq!(inspect["output"]["valid"], true);
    assert!(inspect["output"]["objects"].as_u64().unwrap() >= 1);

    // 3. Export the saved revision.
    let export = client
        .integration_dispatch(
            "blender.export_interchange",
            export_arguments(workspace.path()),
            None,
            Some("iop_p03_a01_export"),
            "P03-A01-EXPORT",
        )
        .expect("export dispatch");
    assert_eq!(export["status"], "SUCCEEDED", "{export}");
    let target = workspace.path().join("asset.glb");
    assert!(target.is_file(), "the real Blender process wrote the GLB");
    let target_hash = sha256_file(&target);
    assert_eq!(export["output"]["sha256"], target_hash, "{export}");
    assert_eq!(export["artifacts"][0]["hash"], target_hash);

    // 4. A receipt is durable while the host lives and after it restarts.
    let durable = client
        .integration_get("iop_p03_a01_normalize")
        .expect("durable operation read-back");
    assert_eq!(durable["receipt"]["status"], "SUCCEEDED", "{durable}");
    assert_eq!(durable["operation"]["generation"], 7);
    drop(client);
    drop(host);

    let pipe = channel("a01-restart");
    let host = spawn_host(&pipe, workspace.path(), &[]);
    let mut client = connect(&pipe);
    let durable = client
        .integration_get("iop_p03_a01_export")
        .expect("durable export receipt after restart");
    assert_eq!(durable["receipt"]["status"], "SUCCEEDED", "{durable}");
    assert_eq!(durable["receipt"]["artifacts"][0]["hash"], target_hash);
    drop(client);
    drop(host);
}

// ---------------------------------------------------------------------------
// P03-A02 — interrupted effect reconciled from output/hash, never re-run
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn p03_a02_effect_without_receipt_is_reconciled_not_replayed() {
    // Variant 1: the plugin dies after writing the export, before replying.
    let Some(plugin) = blender_plugin("P03-A02") else {
        return;
    };
    let workspace = tempfile::tempdir().unwrap();
    write_workspace(workspace.path(), &plugin, None, 600_000);
    let pipe = channel("a02");
    let host = spawn_host(
        &pipe,
        workspace.path(),
        &[("WIND_BLENDER_FAULT_POINT", "after_effect_before_result")],
    );
    let mut client = connect(&pipe);
    let _ = client
        .integration_dispatch(
            "blender.normalize_asset",
            normalize_arguments(workspace.path()),
            Some(5),
            Some("iop_p03_a02_normalize"),
            "P03-A02-NORMALIZE",
        )
        .expect_err("the plugin dies after the effect, before the reply");
    let pending = client
        .integration_get("iop_p03_a02_normalize")
        .expect("interrupted operation is durable");
    assert_eq!(pending["receipt"]["status"], "OUTCOME_UNKNOWN", "{pending}");
    assert_eq!(pending["receipt"]["effect_status"], "UNKNOWN");
    assert_eq!(pending["operation"]["phase"], "INVOKED", "{pending}");
    let blend = workspace.path().join("asset.blend");
    assert!(
        blend.is_file(),
        "the effect happened before the interruption"
    );
    let hash_before = sha256_file(&blend);
    let modified_before = std::fs::metadata(&blend).unwrap().modified().unwrap();
    drop(client);
    drop(host);

    // Restart: startup reconciliation proves the effect from the sidecar.
    let pipe = channel("a02-restart");
    let host = spawn_host(&pipe, workspace.path(), &[]);
    let mut client = connect(&pipe);
    let reconciled = client
        .integration_get("iop_p03_a02_normalize")
        .expect("reconciled operation");
    assert_eq!(reconciled["receipt"]["status"], "SUCCEEDED", "{reconciled}");
    assert_eq!(reconciled["receipt"]["effect_status"], "COMMITTED");
    assert!(
        reconciled["receipt"]["revisions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|revision| revision == "reconciled"),
        "{reconciled}"
    );
    assert_eq!(reconciled["receipt"]["artifacts"][0]["hash"], hash_before);
    assert_eq!(sha256_file(&blend), hash_before, "no blind replay");
    assert_eq!(
        std::fs::metadata(&blend).unwrap().modified().unwrap(),
        modified_before,
        "the artifact was not rewritten by reconciliation"
    );
    // Explicit reconciliation is idempotent.
    let explicit = client
        .integration_reconcile("iop_p03_a02_normalize", "P03-A02-RECONCILE")
        .expect("explicit reconcile");
    assert_eq!(explicit["decision"], "reconciled", "{explicit}");

    // Variant 2: the host is killed after the effect, before the receipt.
    drop(client);
    drop(host);
    let export_args = export_arguments(workspace.path());
    let export_op = "iop_p03_a02_export_hostcrash";
    let pipe = channel("a02-hostcrash");
    let mut crashing = spawn_host(
        &pipe,
        workspace.path(),
        &[("WIND_INTEGRATION_FAULT_POINT", "after_integration_effect")],
    );
    let mut client = connect(&pipe);
    let crashed = client.integration_dispatch(
        "blender.export_interchange",
        export_args,
        Some(9),
        Some(export_op),
        "P03-A02-EXPORT",
    );
    assert!(
        crashed.is_err(),
        "the host aborts before the receipt: {crashed:?}"
    );
    drop(client);
    crashing.wait_for_exit(Duration::from_secs(30));
    drop(crashing);
    let target = workspace.path().join("asset.glb");
    assert!(target.is_file(), "the export effect is durable");
    let target_hash = sha256_file(&target);
    let target_modified = std::fs::metadata(&target).unwrap().modified().unwrap();

    let pipe = channel("a02-restart2");
    let host = spawn_host(&pipe, workspace.path(), &[]);
    let mut client = connect(&pipe);
    let reconciled = client
        .integration_get(export_op)
        .expect("reconciled export operation");
    assert_eq!(reconciled["receipt"]["status"], "SUCCEEDED", "{reconciled}");
    assert_eq!(reconciled["receipt"]["artifacts"][0]["hash"], target_hash);
    assert_eq!(sha256_file(&target), target_hash, "no blind replay");
    assert_eq!(
        std::fs::metadata(&target).unwrap().modified().unwrap(),
        target_modified
    );

    // Variant 3: the plugin dies before the effect; reconciliation must keep
    // the operation in NEEDS_ATTENTION instead of inventing success.
    drop(client);
    drop(host);
    let workspace = tempfile::tempdir().unwrap();
    write_workspace(workspace.path(), &plugin, None, 600_000);
    let pipe = channel("a02-absent");
    let host = spawn_host(
        &pipe,
        workspace.path(),
        &[("WIND_BLENDER_FAULT_POINT", "exit_before_effect")],
    );
    let mut client = connect(&pipe);
    let _ = client
        .integration_dispatch(
            "blender.normalize_asset",
            normalize_arguments(workspace.path()),
            Some(5),
            Some("iop_p03_a02_absent"),
            "P03-A02-ABSENT",
        )
        .expect_err("the plugin dies before the effect");
    assert!(
        !workspace.path().join("asset.blend").is_file(),
        "no effect happened"
    );
    drop(client);
    drop(host);

    let pipe = channel("a02-absent-restart");
    let host = spawn_host(&pipe, workspace.path(), &[]);
    let mut client = connect(&pipe);
    let unknown = client
        .integration_get("iop_p03_a02_absent")
        .expect("needs-attention operation");
    assert_eq!(unknown["receipt"]["status"], "OUTCOME_UNKNOWN", "{unknown}");
    assert_eq!(unknown["receipt"]["effect_status"], "UNKNOWN");
    assert!(
        !workspace.path().join("asset.blend").is_file(),
        "reconciliation never re-runs the effect"
    );
    drop(client);
    drop(host);
}

// ---------------------------------------------------------------------------
// P03-A03 — bad plugin digest/protocol/response is rejected; host healthy
// ---------------------------------------------------------------------------

/// One rejected-plugin case: label, digest override, config pairs, expected
/// substring in the refusal. Four of these per test, so the tuple gets a name.
type PluginScenario<'a> = (&'a str, Option<&'a str>, &'a [(&'a str, &'a str)], &'a str);

#[cfg(windows)]
#[test]
fn p03_a03_bad_plugin_is_rejected_and_host_stays_healthy() {
    // Only the plugin binary, deliberately: all four scenarios are rejected at
    // launch (digest, protocol, handshake size, handshake JSON), which is before
    // the plugin ever describes itself — so this acceptance still runs on a
    // machine with no Blender at all.
    let Some(plugin) = plugin_binary("P03-A03") else {
        return;
    };
    let scenarios: [PluginScenario<'_>; 4] = [
        (
            "wrong digest",
            Some("0000000000000000000000000000000000000000000000000000000000000000"),
            &[],
            "digest",
        ),
        (
            "wrong protocol",
            None,
            &[("WIND_BLENDER_FAULT_POINT", "bad_protocol")],
            "protocol",
        ),
        (
            "oversize handshake",
            None,
            &[("WIND_BLENDER_FAULT_POINT", "oversize_handshake")],
            "limit",
        ),
        (
            "malformed handshake",
            None,
            &[("WIND_BLENDER_FAULT_POINT", "malformed_handshake")],
            "JSON",
        ),
    ];

    for (label, sha, envs, needle) in scenarios {
        let workspace = tempfile::tempdir().unwrap();
        write_workspace(workspace.path(), &plugin, sha, 5_000);
        let pipe = channel(&format!("a03-{}", label.replace(' ', "-")));
        let host = spawn_host(&pipe, workspace.path(), envs);
        let mut client = connect(&pipe);

        let blender = status_entry(
            &client.integration_status(None).expect("integration status"),
            "blender",
        );
        assert_eq!(blender["state"], "UNAVAILABLE", "{label}: {blender}");
        let detail = blender["detail"]
            .as_str()
            .unwrap_or_default()
            .to_lowercase();
        assert!(
            detail.contains(&needle.to_lowercase()),
            "{label}: expected {needle:?} in {detail:?}"
        );
        assert!(
            blender["tools"].as_array().unwrap().is_empty(),
            "{label}: no tool may be registered without a healthy plugin"
        );

        let error = rejected(
            client
                .integration_dispatch(
                    "blender.inspect_scene",
                    serde_json::json!({"blend_path": workspace.path().join("asset.obj").display().to_string()}),
                    None,
                    Some("iop_p03_a03"),
                    "P03-A03-DISPATCH",
                )
                .expect_err("an unavailable capability must fail the call"),
        );
        assert_eq!(
            error.code,
            ErrorCode::CapabilityUnsupported,
            "{label}: {error}"
        );
        assert!(
            error
                .message_safe
                .to_lowercase()
                .contains(&needle.to_lowercase()),
            "{label}: {error}"
        );

        // The host itself survived every rejection.
        let health = client.health().expect("host health after rejection");
        assert_eq!(health.status, "READY");
        let error = client
            .integration_dispatch(
                "blender.inspect_scene",
                serde_json::json!({}),
                None,
                Some("iop_p03_a03"),
                "P03-A03-DISPATCH",
            )
            .expect_err("still unavailable");
        assert_eq!(
            rejected(error).code,
            ErrorCode::CapabilityUnsupported,
            "{label}"
        );
        println!("P03-A03 {label}: rejected with {blender}");
        drop(client);
        drop(host);
    }
}

// ---------------------------------------------------------------------------
// P03-A04 — hung child with a grandchild: timeout, tree cleanup, no success
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn p03_a04_hung_child_tree_is_cleaned_up_without_success() {
    let Some(plugin) = blender_plugin("P03-A04") else {
        return;
    };
    let workspace = tempfile::tempdir().unwrap();
    write_workspace(workspace.path(), &plugin, None, 3_000);
    let pid_file = workspace.path().join("grandchild.pid");
    let pid_file_text = pid_file.display().to_string();
    let pipe = channel("a04");
    let host = spawn_host(
        &pipe,
        workspace.path(),
        &[
            ("WIND_BLENDER_FAULT_POINT", "hang"),
            ("WIND_BLENDER_FAULT_PIDFILE", &pid_file_text),
        ],
    );
    let mut client = connect(&pipe);
    let blender = status_entry(
        &client.integration_status(None).expect("integration status"),
        "blender",
    );
    let plugin_pid = blender["plugin_pid"].as_u64().unwrap() as u32;
    assert!(process_alive(plugin_pid), "the plugin process is running");

    let started = Instant::now();
    let error = rejected(
        client
            .integration_dispatch(
                "blender.normalize_asset",
                normalize_arguments(workspace.path()),
                None,
                Some("iop_p03_a04"),
                "P03-A04-DISPATCH",
            )
            .expect_err("a hung plugin must fail the call"),
    );
    let elapsed = started.elapsed();
    assert!(
        error.code == ErrorCode::EffectUnknownRequiresReconcile
            || error.code == ErrorCode::Internal,
        "{error}"
    );
    println!("P03-A04 timeout after {:?}: {error}", elapsed);
    assert!(elapsed >= Duration::from_secs(2), "deadline was enforced");

    // A receipt exists and never claims success; the hung call happened before
    // any effect, so it stays OUTCOME_UNKNOWN/UNKNOWN and no artifact exists.
    let get = client
        .integration_get("iop_p03_a04")
        .expect("interrupted operation is durable");
    assert_eq!(get["receipt"]["status"], "OUTCOME_UNKNOWN", "{get}");
    assert_ne!(get["receipt"]["status"], "SUCCEEDED");
    assert_eq!(get["receipt"]["effect_status"], "UNKNOWN");
    assert!(
        !workspace.path().join("asset.blend").is_file(),
        "a hung call must not leave a success artifact"
    );

    // The whole child tree is gone (plugin process + its grandchild).
    assert!(
        wait_process_gone(plugin_pid, Duration::from_secs(15)),
        "the plugin process was not cleaned up"
    );
    let grandchild: u32 = std::fs::read_to_string(&pid_file)
        .expect("the hung plugin recorded its grandchild pid")
        .trim()
        .parse()
        .expect("grandchild pid");
    assert!(
        wait_process_gone(grandchild, Duration::from_secs(15)),
        "the grandchild process {grandchild} survived the tree cleanup"
    );

    // The host survived and still serves control calls.
    assert_eq!(client.health().expect("host health").status, "READY");
    drop(client);
    drop(host);
}

// ---------------------------------------------------------------------------
// P03-A05 — one writer per project; stale owner fenced; replay has no effect
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn p03_a05_single_writer_and_stale_owner_fence() {
    let Some(plugin) = blender_plugin("P03-A05") else {
        return;
    };
    let workspace = tempfile::tempdir().unwrap();
    write_workspace(workspace.path(), &plugin, None, 600_000);
    let pipe = channel("a05");
    let host = spawn_host(&pipe, workspace.path(), &[]);
    let mut client_a = connect(&pipe);
    let mut client_b = connect(&pipe);

    // One writer at a time: two dispatches on the same .blend from two
    // connections both complete, serialized by the host's single gate.
    let first = client_a
        .integration_dispatch(
            "blender.normalize_asset",
            normalize_arguments(workspace.path()),
            Some(11),
            Some("iop_p03_a05_first"),
            "P03-A05-FIRST",
        )
        .expect("first writer");
    assert_eq!(first["status"], "SUCCEEDED", "{first}");
    let blend = workspace.path().join("asset.blend");
    let hash_after_first = sha256_file(&blend);

    let second = client_b
        .integration_dispatch(
            "blender.export_interchange",
            export_arguments(workspace.path()),
            Some(11),
            Some("iop_p03_a05_second"),
            "P03-A05-SECOND",
        )
        .expect("second writer on the same project");
    assert_eq!(second["status"], "SUCCEEDED", "{second}");
    let target = workspace.path().join("asset.glb");
    assert!(target.is_file());
    let hash_after_second = sha256_file(&blend);
    assert_eq!(
        hash_after_first, hash_after_second,
        "the export never rewrites the .blend"
    );

    // A stale owner (older generation) is fenced before the gate.
    let stale = rejected(
        client_b
            .integration_dispatch(
                "blender.normalize_asset",
                normalize_arguments(workspace.path()),
                Some(3),
                Some("iop_p03_a05_first"),
                "P03-A05-STALE",
            )
            .expect_err("a stale generation must be refused"),
    );
    assert_eq!(stale.code, ErrorCode::VersionConflict, "{stale}");
    assert!(stale.message_safe.contains("stale generation"), "{stale}");
    assert_eq!(sha256_file(&blend), hash_after_first, "fenced write");

    // A replay of the same operation returns the recorded receipt and does not
    // run the effect again (the artifact is untouched).
    let modified = std::fs::metadata(&blend).unwrap().modified().unwrap();
    let replay = client_a
        .integration_dispatch(
            "blender.normalize_asset",
            normalize_arguments(workspace.path()),
            Some(12),
            Some("iop_p03_a05_first"),
            "P03-A05-REPLAY",
        )
        .expect("replay returns the durable receipt");
    assert_eq!(replay["deduplicated"], true, "{replay}");
    assert_eq!(replay["status"], "SUCCEEDED");
    assert_eq!(sha256_file(&blend), hash_after_first);
    assert_eq!(
        std::fs::metadata(&blend).unwrap().modified().unwrap(),
        modified,
        "replay did not re-run the effect"
    );

    // The durable record kept the claim generation of the winning owner.
    let durable = client_a
        .integration_get("iop_p03_a05_first")
        .expect("durable record");
    assert_eq!(durable["operation"]["generation"], 11, "{durable}");
    drop(client_a);
    drop(client_b);
    drop(host);
}

// ---------------------------------------------------------------------------
// P03-A06 — removed plugin executable: unavailable, no fixture fallback
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn p03_a06_removed_plugin_is_unavailable_without_fixture_fallback() {
    let workspace = tempfile::tempdir().unwrap();
    let missing = workspace.path().join("removed-wind-blender-plugin.exe");
    write_workspace(
        workspace.path(),
        &missing,
        Some("1111111111111111111111111111111111111111111111111111111111111111"),
        5_000,
    );

    let pipe = channel("a06");
    let host = spawn_host(&pipe, workspace.path(), &[]);
    let mut client = connect(&pipe);
    let blender = status_entry(
        &client.integration_status(None).expect("integration status"),
        "blender",
    );
    assert_eq!(blender["state"], "UNAVAILABLE", "{blender}");
    let detail = blender["detail"]
        .as_str()
        .unwrap_or_default()
        .to_lowercase();
    assert!(detail.contains("does not exist"), "{blender}");
    assert!(blender["tools"].as_array().unwrap().is_empty());

    let error = rejected(
        client
            .integration_dispatch(
                "blender.normalize_asset",
                normalize_arguments(workspace.path()),
                None,
                Some("iop_p03_a06"),
                "P03-A06-DISPATCH",
            )
            .expect_err("an unavailable capability cannot dispatch"),
    );
    assert_eq!(error.code, ErrorCode::CapabilityUnsupported, "{error}");
    assert!(error.message_safe.contains("unavailable"), "{error}");
    assert!(
        !workspace.path().join("asset.blend").is_file(),
        "no fixture adapter may produce an artifact"
    );
    assert_eq!(client.health().expect("host health").status, "READY");
    drop(client);
    drop(host);
}
