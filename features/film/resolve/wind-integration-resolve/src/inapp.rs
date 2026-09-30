//! The in-app lane: drive Resolve Free through a script it runs itself.
//!
//! Blackmagic's *external* scripting is a TCP listener started by the
//! `System.Scripting.Mode` preference, and the free edition has no control for
//! that preference Ã¢â‚¬â€ verified in the Preferences UI, not inferred. But a script
//! under `Fusion/Scripts/<subfolder>/` is handed a live `resolve` global
//! directly, with no socket and no `scriptapp`. That lane works on the free
//! edition, and this module implements the agent's half of it.
//!
//! # Shape
//!
//! [`Installer`] drops the bridge script where Resolve enumerates it. A human
//! clicks it once in `Workspace Ã¢â€“Â¸ Scripts`; the script binds an ephemeral
//! loopback port and publishes it through a state file. [`ArmState`] reads that
//! handshake, and [`BridgeClient`] then speaks newline-delimited JSON.
//!
//! So the cost is **one menu click to arm**, not one per operation. That is a
//! documented Blackmagic behaviour, not a free-edition limit: the Console and
//! render-job scripts behave the same way.
//!
//! # Two things that bite
//!
//! * A script in the **root** of `Scripts\` is not enumerated Ã¢â‚¬â€ the menu says
//!   `No Scripts`. A subfolder is mandatory.
//! * The menu is built at **startup**. Installing a new script needs a Resolve
//!   restart; [`Installer::install`] reports that rather than leaving the agent
//!   to poll a port that will never appear.

use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::capability::{Capabilities, CapabilitySummary};
use crate::error::ResolveError;
use crate::hash::sha256_hex;

/// The bridge script, embedded so the crate ships one copy and the agent
/// cannot install a stale variant by accident.
pub const BRIDGE_SCRIPT: &str = include_str!("bridge/wind_resolve_bridge.py");

/// File name written into the scripts folder.
pub const SCRIPT_FILE_NAME: &str = "wind_resolve_bridge.py";

/// Subfolder the script must live in for Resolve to enumerate it.
///
/// `Comp` is the Fusion page, which is reachable from any project. A
/// root-level file is silently ignored, which looks identical to "free blocks
/// Python" unless you know this.
pub const SCRIPT_SUBFOLDER: &str = "Comp";

/// Environment variable the script reads to relocate its state files, so more
/// than one Resolve instance can be armed at a time.
pub const STATE_DIR_ENV: &str = "WIND_RESOLVE_BRIDGE_DIR";

/// Overrides the scripts root, for tests and non-default profiles.
pub const SCRIPTS_ROOT_ENV: &str = "WIND_RESOLVE_SCRIPTS_ROOT";

/// The handshake the script publishes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArmState {
    /// `READY <port>`, `STOPPED`, or a failure reason.
    pub status: String,
    pub port: Option<u16>,
}

impl ArmState {
    pub fn is_ready(&self) -> bool {
        self.port.is_some()
    }

    /// Parse the script's one-line `ready.txt`.
    pub fn parse(raw: &str) -> Result<Self, ResolveError> {
        let status = raw.trim().to_string();
        if let Some(rest) = status.strip_prefix("READY ") {
            let port: u16 = rest.trim().parse().map_err(|error| {
                ResolveError::ProbeUnusable(format!(
                    "bridge port {rest:?} is not a number: {error}"
                ))
            })?;
            return Ok(Self {
                status,
                port: Some(port),
            });
        }
        Ok(Self { status, port: None })
    }
}

/// The scripts root Resolve scans on startup.
pub fn scripts_root() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var(SCRIPTS_ROOT_ENV) {
        if !explicit.trim().is_empty() {
            return Some(PathBuf::from(explicit));
        }
    }
    let appdata = std::env::var_os("APPDATA")?;
    Some(
        PathBuf::from(appdata)
            .join("Blackmagic Design")
            .join("DaVinci Resolve")
            .join("Support")
            .join("Fusion")
            .join("Scripts"),
    )
}

/// The state directory the bridge publishes its handshake into.
pub fn state_dir() -> PathBuf {
    if let Ok(explicit) = std::env::var(STATE_DIR_ENV) {
        if !explicit.trim().is_empty() {
            return PathBuf::from(explicit);
        }
    }
    std::env::temp_dir().join("wind_resolve_bridge")
}

pub fn port_file() -> PathBuf {
    state_dir().join("port.txt")
}

pub fn ready_file() -> PathBuf {
    state_dir().join("ready.txt")
}

/// Read the current arm state, or `None` when the script has not been run.
pub fn read_arm_state() -> Option<ArmState> {
    let raw = std::fs::read_to_string(ready_file()).ok()?;
    ArmState::parse(&raw).ok()
}

/// Wait for the bridge to publish a port, or give up.
///
/// A timeout here almost always means the menu click did not happen yet, so
/// the error says that rather than blaming a connection: the two failures look
/// identical from outside but need different responses.
pub fn await_arm(timeout: Duration) -> Result<u16, ResolveError> {
    let started = Instant::now();
    let mut last: Option<String> = None;
    while started.elapsed() < timeout {
        if let Some(state) = read_arm_state() {
            match state.port {
                Some(port) => return Ok(port),
                None => {
                    if state.status != "STOPPED" {
                        last = Some(state.status);
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err(ResolveError::Transport(match last {
        Some(status) => format!("bridge reported {status:?} and never opened a port"),
        None => format!(
            "no bridge handshake at {} after {}s Ã¢â‚¬â€ run the script from \
             Workspace > Scripts > {SCRIPT_SUBFOLDER} inside Resolve",
            ready_file().display(),
            timeout.as_secs()
        ),
    }))
}

/// What [`Installer::install`] wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptInstall {
    pub path: PathBuf,
    pub sha256: String,
    pub bytes: u64,
    pub replaced_existing: bool,
    /// False when the bytes were already current, so no restart is needed.
    pub changed: bool,
}

impl ScriptInstall {
    /// Resolve enumerates scripts at startup, so a *changed* script needs a
    /// restart. Installing an identical copy does not.
    pub fn needs_restart(&self) -> bool {
        self.changed
    }
}

/// Installs and removes the bridge script.
#[derive(Debug, Clone)]
pub struct Installer {
    subfolder: String,
    root: Option<PathBuf>,
}

impl Default for Installer {
    fn default() -> Self {
        Self::new()
    }
}

impl Installer {
    pub fn new() -> Self {
        Self {
            subfolder: SCRIPT_SUBFOLDER.to_string(),
            root: None,
        }
    }

    /// Point the installer at a different scripts root (tests, other profiles).
    pub fn with_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.root = Some(root.into());
        self
    }

    /// Use a different subfolder. Must be one Resolve enumerates.
    pub fn with_subfolder(mut self, subfolder: impl Into<String>) -> Self {
        self.subfolder = subfolder.into();
        self
    }

    /// The file the script will be written to.
    pub fn script_path(&self) -> Result<PathBuf, ResolveError> {
        let root = self.root.clone().or_else(scripts_root).ok_or_else(|| {
            ResolveError::NotFound("APPDATA is unset; cannot locate the scripts root".into())
        })?;
        Ok(root.join(&self.subfolder).join(SCRIPT_FILE_NAME))
    }

    pub fn is_installed(&self) -> bool {
        self.script_path().map(|p| p.is_file()).unwrap_or(false)
    }

    /// Write the bridge script, creating the subfolder if needed.
    pub fn install(&self) -> Result<ScriptInstall, ResolveError> {
        let path = self.script_path()?;
        let parent = path.parent().expect("script path always has a parent");
        std::fs::create_dir_all(parent).map_err(|error| ResolveError::Io {
            message: format!("cannot create {}: {error}", parent.display()),
        })?;

        let previous = std::fs::read(&path).ok();
        let replaced = previous.is_some();
        let unchanged = previous
            .as_deref()
            .is_some_and(|bytes| bytes == BRIDGE_SCRIPT.as_bytes());

        if !unchanged {
            std::fs::write(&path, BRIDGE_SCRIPT).map_err(|error| ResolveError::Io {
                message: format!("cannot write {}: {error}", path.display()),
            })?;
        }

        Ok(ScriptInstall {
            path,
            sha256: sha256_hex(BRIDGE_SCRIPT.as_bytes()),
            bytes: BRIDGE_SCRIPT.len() as u64,
            replaced_existing: replaced,
            changed: !unchanged,
        })
    }

    /// Remove the script. Returns whether a file was there to remove.
    pub fn uninstall(&self) -> bool {
        match self.script_path() {
            Ok(path) => std::fs::remove_file(path).is_ok(),
            Err(_) => false,
        }
    }
}

/// A request sent over the bridge.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Command {
    pub op: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Value>,
}

impl Command {
    pub fn new(op: impl Into<String>) -> Self {
        Self {
            op: op.into(),
            args: None,
        }
    }

    pub fn with_args(op: impl Into<String>, args: Value) -> Self {
        Self {
            op: op.into(),
            args: Some(args),
        }
    }

    pub fn ping() -> Self {
        Self::new("ping")
    }

    pub fn version() -> Self {
        Self::new("version")
    }

    pub fn project() -> Self {
        Self::new("project")
    }

    pub fn new_bin(name: impl Into<String>) -> Self {
        Self::with_args("newbin", json!({ "name": name.into() }))
    }

    pub fn import_media(path: impl AsRef<Path>) -> Self {
        Self::with_args(
            "import",
            json!({ "path": path.as_ref().display().to_string() }),
        )
    }

    pub fn create_timeline(name: impl Into<String>) -> Self {
        Self::with_args("create_timeline", json!({ "name": name.into() }))
    }

    pub fn add_marker(frame: i64, name: impl Into<String>, key: impl Into<String>) -> Self {
        Self::with_args(
            "add_marker",
            json!({ "frame": frame, "name": name.into(), "key": key.into() }),
        )
    }

    pub fn set_frame_rate(value: impl Into<String>) -> Self {
        Self::with_args("set_frame_rate", json!({ "value": value.into() }))
    }

    pub fn render_status(job_id: Option<&str>) -> Self {
        Self::with_args("render_status", json!({ "job_id": job_id }))
    }

    /// Run the capability matrix. `media_path` enables the real import test.
    pub fn capabilities(
        include_write: bool,
        media_path: Option<&Path>,
        export_dir: Option<&Path>,
    ) -> Self {
        let mut args = json!({ "write": include_write });
        if let Some(path) = media_path {
            args["media_path"] = json!(path.display().to_string());
        }
        if let Some(dir) = export_dir {
            args["export_dir"] = json!(dir.display().to_string());
        }
        Self::with_args("capabilities", args)
    }
}

/// A reply from the bridge.
///
/// No `deny_unknown_fields` here: it is incompatible with `#[serde(flatten)]`,
/// and a bridge may legitimately add fields. An unexpected field is ignored
/// rather than failing the whole reply.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    #[serde(default)]
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// A traceback, present only when the script caught an exception.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace: Option<String>,
    #[serde(flatten)]
    pub data: Value,
}

impl Reply {
    /// The error as a typed failure, so a bridge-level refusal is not mistaken
    /// for a transport fault by the caller's retry logic.
    ///
    /// `op` is the command that was refused. It travels with the error because
    /// the bridge reports refusals for a 70-op surface, and "refused" without
    /// the op name is not something the caller can act on.
    pub fn into_result(self, op: &str) -> Result<Value, ResolveError> {
        if self.ok {
            Ok(self.data)
        } else {
            Err(ResolveError::BridgeRefused {
                op: op.to_string(),
                reason: self.error.unwrap_or_else(|| "no reason given".to_string()),
            })
        }
    }
}

/// Arm-and-probe in one call: read the handshake, connect, run the matrix.
///
/// Separate from [`BridgeClient`] so the caller can choose the timeout; the
/// human click is the slow part and must be waited on explicitly rather than
/// hidden inside a probe.
pub fn capabilities(
    arm_timeout: Duration,
    include_write: bool,
    media_path: Option<&Path>,
    export_dir: Option<&Path>,
) -> Result<CapabilitySummary, ResolveError> {
    let port = await_arm(arm_timeout)?;
    let client = BridgeClient::connect(port, Duration::from_secs(10))?;
    client.handshake()?;
    let matrix = client.capabilities(&Command::capabilities(
        include_write,
        media_path,
        export_dir,
    ))?;
    Ok(matrix.summarise())
}

/// A handle to an armed bridge.
///
/// Holds only the port, and opens a **fresh connection per command** because the
/// script closes the socket after every reply. Reusing one stream looks fine
/// for the first call and then dies with `os error 10053` on the second, which
/// reads like the bridge crashed rather than like a client bug.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BridgeClient {
    port: u16,
}

impl BridgeClient {
    /// Point at an armed bridge. Does not connect yet.
    pub fn new(port: u16) -> Self {
        Self { port }
    }

    /// Connect to a port the bridge published.
    pub fn connect(port: u16, timeout: Duration) -> Result<Self, ResolveError> {
        Self::new(port).probe(timeout)
    }

    /// Open one connection to verify the bridge is there.
    fn probe(&self, timeout: Duration) -> Result<Self, ResolveError> {
        self.connect_socket(timeout)?;
        Ok(*self)
    }

    fn connect_socket(&self, timeout: Duration) -> Result<TcpStream, ResolveError> {
        let address = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, self.port));
        let stream = TcpStream::connect_timeout(&address, timeout).map_err(|error| {
            ResolveError::Transport(format!("cannot reach the bridge on {address}: {error}"))
        })?;
        // The script is single-threaded, so a long command must not outlast the
        // client's willingness to wait or the two sides drift apart.
        stream
            .set_read_timeout(Some(Duration::from_secs(180)))
            .map_err(|error| ResolveError::Transport(error.to_string()))?;
        Ok(stream)
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Send one command over a fresh connection and read one reply.
    pub fn call(&self, command: &Command) -> Result<Reply, ResolveError> {
        let mut stream = self.connect_socket(Duration::from_secs(10))?;
        let mut request = serde_json::to_string(command).map_err(|error| ResolveError::Io {
            message: format!("cannot encode command: {error}"),
        })?;
        request.push('\n');

        stream
            .write_all(request.as_bytes())
            .map_err(|error| ResolveError::Transport(format!("cannot send: {error}")))?;
        stream
            .flush()
            .map_err(|error| ResolveError::Transport(format!("cannot flush: {error}")))?;

        let mut reader = BufReader::new(&stream);
        let mut line = String::new();
        let read = reader.read_line(&mut line).map_err(|error| {
            ResolveError::Transport(format!("cannot read reply to {}: {error}", command.op))
        })?;
        if read == 0 {
            return Err(ResolveError::Transport(format!(
                "bridge closed the connection without replying to {}",
                command.op
            )));
        }
        serde_json::from_str(line.trim()).map_err(|error| {
            ResolveError::ProbeUnusable(format!(
                "bridge replied to {} with unparsable JSON: {error} (raw: {})",
                command.op,
                line.trim()
            ))
        })
    }

    /// Call and unwrap the payload, turning a refusal into a typed error.
    pub fn call_ok(&self, command: &Command) -> Result<Value, ResolveError> {
        self.call(command)?.into_result(&command.op)
    }

    /// Verify the bridge is alive before doing real work.
    pub fn handshake(&self) -> Result<String, ResolveError> {
        let data = self.call_ok(&Command::ping())?;
        Ok(data
            .get("page")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string())
    }

    /// Run the capability matrix.
    pub fn capabilities(&self, command: &Command) -> Result<Capabilities, ResolveError> {
        let data = self.call_ok(command)?;
        let matrix = data.get("matrix").cloned().unwrap_or(data);
        serde_json::from_value(matrix).map_err(|error| {
            ResolveError::ProbeUnusable(format!("capability matrix is unusable: {error}"))
        })
    }
}

/// Convenience: where the bridge script lives on this machine.
pub fn script_path() -> Result<PathBuf, ResolveError> {
    Installer::new().script_path()
}

/// The embedded bridge script, for callers that install it themselves.
pub fn inapp_bridge_script() -> &'static str {
    BRIDGE_SCRIPT
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_arm_handshake_yields_the_port() {
        let state = ArmState::parse("READY 56007\n").unwrap();
        assert_eq!(state.port, Some(56007));
        assert!(state.is_ready());

        let stopped = ArmState::parse("STOPPED").unwrap();
        assert_eq!(stopped.port, None);
        assert!(!stopped.is_ready());

        // A refusal is a status, not a port: reporting it as ready would send
        // the agent to a connection that cannot exist.
        let refused = ArmState::parse("NO_RESOLVE_GLOBAL").unwrap();
        assert!(!refused.is_ready());
        assert_eq!(refused.status, "NO_RESOLVE_GLOBAL");
    }

    #[test]
    fn a_non_numeric_port_is_unusable_not_silently_zero() {
        assert_eq!(
            ArmState::parse("READY not-a-port").unwrap_err().code(),
            "RESOLVE_PROBE_UNUSABLE"
        );
    }

    /// The root of the scripts folder is silently ignored by Resolve, so the
    /// installer must never place the script there.
    #[test]
    fn the_script_always_lands_in_a_subfolder() {
        let installer = Installer::new().with_root(Path::new("C:/probe"));
        let path = installer.script_path().unwrap();
        assert!(
            path.parent().unwrap().ends_with(SCRIPT_SUBFOLDER),
            "{path:?}"
        );
        assert!(path.ends_with(SCRIPT_FILE_NAME));
    }

    #[test]
    fn installing_is_idempotent_and_reports_whether_a_restart_is_needed() {
        let dir = tempfile::tempdir().unwrap();
        let installer = Installer::new().with_root(dir.path());

        assert!(!installer.is_installed());
        let first = installer.install().unwrap();
        assert!(installer.is_installed());
        assert!(
            first.needs_restart(),
            "a fresh install must ask for a restart"
        );
        assert!(!first.replaced_existing);

        // Reinstalling the same bytes must not demand a restart, or every
        // agent start would bounce Resolve for no reason.
        let second = installer.install().unwrap();
        assert!(!second.needs_restart());
        assert!(second.replaced_existing);
        assert_eq!(first.sha256, second.sha256);
    }

    #[test]
    fn the_written_script_is_the_embedded_one() {
        let dir = tempfile::tempdir().unwrap();
        let installer = Installer::new().with_root(dir.path());
        let install = installer.install().unwrap();
        let written = std::fs::read(&install.path).unwrap();
        assert_eq!(sha256_hex(&written), install.sha256);
        assert_eq!(written, BRIDGE_SCRIPT.as_bytes());
        // The bridge must publish a handshake, or the client has nothing to
        // wait on.
        assert!(BRIDGE_SCRIPT.contains("ready.txt"));
        assert!(
            BRIDGE_SCRIPT.contains("READY %d" as &str as &str)
                || BRIDGE_SCRIPT.contains("\"READY %d\"")
        );
    }

    #[test]
    fn uninstall_removes_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let installer = Installer::new().with_root(dir.path());
        installer.install().unwrap();
        assert!(installer.uninstall());
        assert!(!installer.is_installed());
        assert!(!installer.uninstall(), "second uninstall finds nothing");
    }

    /// The op set is the contract, and it lives in a Python file the agent
    /// cannot read. This guards the ops the editing pipeline cannot work
    /// without: no `append`, no timeline switch and no export means an agent
    /// can create media and then do nothing with it.
    #[test]
    fn the_embedded_bridge_serves_the_editing_pipeline() {
        let registered: Vec<&str> = BRIDGE_SCRIPT
            .lines()
            .filter_map(|line| {
                line.trim()
                    .strip_prefix("@op(\"")
                    .map(|rest| rest.split('"').next().unwrap_or_default())
            })
            .collect();
        for op in [
            "list_ops",
            "import",
            "append",
            "timeline_list",
            "timeline_use",
            "timeline_export",
            "timeline_import",
            "track_add",
            "items",
            "item_set",
            "item_set_many",
            "item_delete",
            "color_graph",
            "color_cdl",
            "color_lut",
            "add_marker",
            "marker_list",
            "render_formats",
            "render_start",
            "render_status",
            "render_stop",
            "still_export",
            "timeline_from_clips",
        ] {
            assert!(
                registered.contains(&op),
                "bridge no longer serves {op:?}; registered: {registered:?}"
            );
        }
        // A number, so deleting twenty ops cannot pass as a rename.
        assert!(
            registered.len() >= 60,
            "bridge dropped to {} ops",
            registered.len()
        );
    }

    #[test]
    fn a_refusal_is_typed_and_carries_its_reason() {
        let error = Reply {
            ok: false,
            error: Some("no project open".to_string()),
            trace: None,
            data: json!({}),
        }
        .into_result("project")
        .unwrap_err();
        assert_eq!(error.code(), "RESOLVE_BRIDGE_REFUSED");
        assert!(error.to_string().contains("no project open"));
        // The op travels with the refusal: a 70-op surface where the reason
        // alone does not say which call to fix.
        assert!(error.to_string().contains("project"));
        // A refusal from the app is not a transport fault; retrying will not
        // change the answer.
        assert!(!error.is_recoverable());
    }

    #[test]
    fn a_successful_reply_unwraps_to_its_payload() {
        let data = Reply {
            ok: true,
            error: None,
            trace: None,
            data: json!({ "name": "reel_01" }),
        }
        .into_result("project")
        .unwrap();
        assert_eq!(data["name"], "reel_01");
    }

    #[test]
    fn commands_serialise_with_the_shape_the_script_expects() {
        let json = serde_json::to_string(&Command::new_bin("WindBin")).unwrap();
        assert_eq!(json, r#"{"op":"newbin","args":{"name":"WindBin"}}"#);
        // `args` is omitted rather than nulled, so the script's `.get("args")`
        // default holds.
        let plain = serde_json::to_string(&Command::ping()).unwrap();
        assert_eq!(plain, r#"{"op":"ping"}"#);
    }

    #[test]
    fn the_capability_command_carries_the_media_path_when_given() {
        let command = Command::capabilities(
            true,
            Some(Path::new("C:/probe/clip.mov")),
            Some(Path::new("C:/probe/out")),
        );
        let args = command.args.unwrap();
        assert_eq!(args["write"], true);
        assert_eq!(args["media_path"], "C:/probe/clip.mov");
        assert_eq!(args["export_dir"], "C:/probe/out");
    }

    /// Nothing here may reach a network at build time.
    #[test]
    fn connecting_to_a_dead_port_fails_fast_as_a_transport_error() {
        // Port 1 on loopback is not listening in this environment.
        let error = BridgeClient::connect(1, Duration::from_millis(300)).unwrap_err();
        assert_eq!(error.code(), "RESOLVE_TRANSPORT");
        assert!(error.is_recoverable(), "a dead port may come up once armed");
    }
}
