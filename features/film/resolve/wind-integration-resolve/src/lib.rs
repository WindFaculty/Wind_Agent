//! `wind-integration-resolve` — DaVinci Resolve integration for the FILM lane.
//!
//! Resolve does not fit the shape the other film crates assume, and the reason
//! is worth stating up front because it changes the design:
//!
//! **Resolve does not serve external scripting connections on this install.**
//! Measured, not assumed: `Resolve()` returns nil from both `fuscript.exe` and
//! external Python 3.12 *while the app is running headless with 1.9 GB resident*.
//! It fails silently — no exception, no log line — identically to "Resolve is
//! not running".
//!
//! Consequently there are **three** lanes, not two:
//!
//! * **external** ([`discovery`]) — a TCP socket, enabled by the
//!   `System.Scripting.Mode` preference. **The free edition has no such
//!   control**: the row is absent from both the System and User preference
//!   pages, so the preference is never written, no listener is ever opened (the
//!   only port Resolve binds is a fixed UI port that accepts TCP and says
//!   nothing), and `ResolveDebug.txt` never mentions a scripting server. An
//!   **edition limit**, not a preference left switched off — probed, never
//!   assumed ([`discovery::Edition`]).
//! * **in-app** — a script under `Fusion\Scripts\<subfolder>\` is handed a live
//!   `resolve` global with no socket and no `scriptapp`. **Verified working on
//!   the free edition**: file writes, `socket` bind/listen/accept,
//!   `subprocess` and `ctypes` all permitted, and a JSON command round trip was
//!   driven from an external process that created media bins and changed the
//!   project frame rate. It costs one manual menu click to arm, and scripts are
//!   only enumerated at startup. See `compatibility.md`.
//! * **handoff** ([`interchange`]) — an OTIO document. A file dialog, not an API
//!   call, so neither gate applies. Always available.
//!
//! A refusal on the external lane is a typed, **non-retryable** error
//! ([`error::ResolveError::ScriptingUnavailable`]) carrying a flag that says
//! another lane can still take the work. A retry loop that treated it as
//! transient would spin for its whole timeout against an app that will never
//! answer.
//!
//! See `README.md` for the verification transcript and `compatibility.md`.

#![forbid(unsafe_code)]

pub mod capability;
pub mod discovery;
pub mod error;
pub mod hash;
pub mod inapp;
pub mod interchange;
pub mod tool;

pub use inapp::{
    await_arm, capabilities, inapp_bridge_script, port_file, read_arm_state, ready_file,
    script_path, state_dir, ArmState, BridgeClient, Command, Installer, Reply, ScriptInstall,
    BRIDGE_SCRIPT, SCRIPTS_ROOT_ENV, SCRIPT_FILE_NAME, SCRIPT_SUBFOLDER, STATE_DIR_ENV,
};
pub use capability::{
    failed, gated, working, Capabilities, CapabilityReport, CapabilitySummary, OpResult,
};

pub use discovery::{
    default_candidates, discover, discover_with, is_app_running, parse_version_file, prefs_dir,
    probe_edition, probe_root, require_install, require_scripting, Edition, FixtureScriptRunner,
    ProbeResult, ProcessScriptRunner, ResolveDiscovery, ResolveInstall, ResolveVersion,
    ScriptOutcome, ScriptRunner, FUSCRIPT_REL, LOCKED_SERIES_MAJOR, LOCKED_VERSION_LABEL,
    PROBE_SCRIPT, RESOLVE_PATH_ENV, WINDOWS_INSTALL_ROOT,
};
pub use error::{io_error, ResolveError};
pub use hash::sha256_hex;
pub use interchange::{
    Clip, FrameRate, HandoffTimeline, InterchangeReceipt, Track, INTERCHANGE_SCHEMA_VERSION,
    UNGATED_FORMATS,
};
pub use tool::{
    handoff_timeline_definition, handshake, validate_definition, RESOLVE_HANDOFF_PERMISSION,
    RESOLVE_HANDOFF_TOOL_NAME, RESOLVE_HANDOFF_TOOL_VERSION,
};
