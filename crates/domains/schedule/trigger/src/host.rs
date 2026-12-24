//! What triggers need from the rest of the host.

use std::path::{Path, PathBuf};

use futures_util::future::BoxFuture;
use windagent_schedule_api::{OrchTrigger, TriggerSettings};
use windagent_types::{ErrorCode, ModelRef, OrchRunId, WorkspaceId};

use crate::template::{RawEvent, RenderedRun};

/// The settings that concern triggers. The default is "everything off".
#[derive(Debug, Clone, Default)]
pub struct TriggerConfig {
    /// Triggers may fire (their own switch and that of orchestration).
    pub enabled: bool,
    /// Agents other than the internal one may do the work.
    pub external_workers: bool,
    pub settings: TriggerSettings,
}

/// What a finished `gh` command printed.
#[derive(Debug, Clone, Default)]
pub struct GhOutput {
    pub ok: bool,
    pub output: String,
}

/// A claimed event on its way to becoming a run.
#[derive(Debug, Clone, Copy)]
pub struct RunRequest<'a> {
    pub trigger: &'a OrchTrigger,
    pub event: &'a RawEvent,
    pub text: &'a RenderedRun,
}

pub trait TriggerHost: Send + Sync {
    fn config(&self) -> TriggerConfig;

    /// `None`: there is no such workspace.
    fn workspace_root(&self, workspace: &WorkspaceId) -> Option<PathBuf>;

    /// Runs the GitHub CLI in `root` within the time limit for Git commands.
    fn gh<'a>(
        &'a self,
        root: &'a Path,
        args: &'a [String],
    ) -> BoxFuture<'a, Result<GhOutput, String>>;

    /// The model is in the catalogue and may be used.
    fn check_model<'a>(&'a self, model: &'a ModelRef) -> BoxFuture<'a, Result<(), ErrorCode>>;

    /// Creates the run and puts it in the worker queue. The transaction that
    /// inserts the run also calls [`crate::store::mark_event_created`].
    fn start_run<'a>(&'a self, request: RunRequest<'a>)
    -> BoxFuture<'a, Result<OrchRunId, String>>;

    fn read_secret(&self, target: &str) -> Result<Option<String>, String>;
    fn write_secret(&self, target: &str, secret: &str) -> Result<(), String>;
    fn delete_secret(&self, target: &str) -> Result<(), String>;
}
