//! Desktop shell: the desktop control plane over the shared client
//! (WA03.P4.T4).
//!
//! The shell owns *presentation state* only. Scheduling, secrets and the
//! database stay in the host; the shell calls the control client and renders
//! the result. Controls use labels that match their semantics: pause is
//! reversible, cancel is terminal, and the view never presents an unknown
//! effect as finished.

use crate::deliverable::{DeliverableView, ToolHistoryView};
use crate::mission::{
    MissionCreateError, MissionDraft, MissionExecuteError, MissionSubmission,
};
use crate::plane::ControlPlaneClient;
use crate::reconnect::{Reconnector, ResyncOutcome};
use crate::runs::{PollOutcome, RunTracker};
use crate::settings::{SecretInput, SecretSink, SettingsError, SettingsModel};
use serde_json::Value;
use wind_runtime::control::{ControlClientError, HealthView, TaskView};

/// The mutating controls the shell exposes. Each has distinct semantics:
/// pause is reversible, cancel is terminal, and emergency stop halts all
/// mutation (reads only) until the host is restarted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskControl {
    Pause,
    Resume,
    Cancel,
    EmergencyStop,
}

impl TaskControl {
    pub const ALL: [TaskControl; 4] = [
        TaskControl::Pause,
        TaskControl::Resume,
        TaskControl::Cancel,
        TaskControl::EmergencyStop,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            TaskControl::Pause => "Pause",
            TaskControl::Resume => "Resume",
            TaskControl::Cancel => "Cancel",
            TaskControl::EmergencyStop => "Emergency Stop",
        }
    }

    /// A terminal control cannot be undone; the UI must never present it as an
    /// undo.
    pub const fn is_terminal(self) -> bool {
        matches!(self, TaskControl::Cancel | TaskControl::EmergencyStop)
    }

    pub const fn is_reversible(self) -> bool {
        matches!(self, TaskControl::Pause)
    }

    /// Cancel is not an undo affordance; this is always false by design.
    pub const fn is_undo(self) -> bool {
        false
    }

    /// Emergency stop stops every mutation, not one task.
    pub const fn stops_all_mutation(self) -> bool {
        matches!(self, TaskControl::EmergencyStop)
    }

    pub const fn requires_confirmation(self) -> bool {
        matches!(self, TaskControl::Cancel | TaskControl::EmergencyStop)
    }
}

/// The result of applying a control.
#[derive(Debug, Clone, PartialEq)]
pub enum ControlOutcome {
    Task(TaskView),
    EmergencyStop {
        already_stopped: bool,
        revoked_approvals: u64,
    },
}

impl ControlOutcome {
    pub fn task_state(&self) -> Option<&str> {
        match self {
            ControlOutcome::Task(task) => Some(task.state.as_str()),
            ControlOutcome::EmergencyStop { .. } => None,
        }
    }
}

pub struct DesktopShell<C: ControlPlaneClient> {
    client: C,
    settings: SettingsModel,
    reconnector: Reconnector,
}

impl<C: ControlPlaneClient> DesktopShell<C> {
    pub fn new(client: C) -> Self {
        Self {
            client,
            settings: SettingsModel::default(),
            reconnector: Reconnector::new(),
        }
    }

    pub fn client(&self) -> &C {
        &self.client
    }

    pub fn client_mut(&mut self) -> &mut C {
        &mut self.client
    }

    pub fn settings_model(&self) -> &SettingsModel {
        &self.settings
    }

    pub fn health(&mut self) -> Result<HealthView, ControlClientError> {
        self.client.health()
    }

    /// Submit a validated mission. Reusing the key on a retry never creates a
    /// second task (the host deduplicates).
    pub fn submit_mission(
        &mut self,
        draft: &MissionDraft,
        idempotency_key: &str,
    ) -> Result<TaskView, MissionCreateError> {
        draft.create(&mut self.client, idempotency_key)
    }

    /// Submit a mission and project the deliverable the host returns in the
    /// same round trip (typed goal submission, WP03).
    pub fn submit_mission_full(
        &mut self,
        draft: &MissionDraft,
        idempotency_key: &str,
    ) -> Result<MissionSubmission, MissionCreateError> {
        draft.submit(&mut self.client, idempotency_key)
    }

    /// Execute a mission's typed goal against an existing task.
    pub fn execute_mission(
        &mut self,
        draft: &MissionDraft,
        task_id: &str,
        idempotency_key: &str,
    ) -> Result<DeliverableView, MissionExecuteError> {
        draft.execute(&mut self.client, task_id, idempotency_key)
    }

    pub fn list_tasks(&mut self, include_archived: bool) -> Result<Vec<Value>, ControlClientError> {
        self.client.list_tasks(include_archived).map(|tasks| {
            tasks
                .into_iter()
                .map(|task| serde_json::to_value(task).unwrap_or(Value::Null))
                .collect()
        })
    }

    /// Open a run and record its host generation so a later reconnect can
    /// detect a host restart.
    pub fn open_run(&mut self, task_id: &str) -> Result<RunTracker, ControlClientError> {
        self.reconnector.observe(&mut self.client, task_id)
    }

    /// Reconnect: validate the host generation, then fold the event tail.
    pub fn resync(&mut self, run: &mut RunTracker) -> Result<ResyncOutcome, ControlClientError> {
        self.reconnector.resync(&mut self.client, run)
    }

    /// Reopen a run after a resnapshot requirement.
    pub fn resnapshot(&mut self, task_id: &str) -> Result<RunTracker, ControlClientError> {
        self.reconnector.resnapshot(&mut self.client, task_id)
    }

    pub fn host_generation(&self) -> Option<u64> {
        self.reconnector.generation()
    }

    /// Fold a projected deliverable (and its tool summary) into the run view.
    pub fn apply_delivery(&self, run: &mut RunTracker, deliverable: DeliverableView) {
        run.set_deliverable(deliverable);
    }

    /// Attach tool calls/receipts fetched separately from the control plane.
    pub fn apply_tool_history(&self, run: &mut RunTracker, history: ToolHistoryView) {
        run.set_tool_history(history);
    }

    pub fn refresh_run(
        &mut self,
        run: &mut RunTracker,
        max_events: u64,
    ) -> Result<PollOutcome, ControlClientError> {
        run.poll(&mut self.client, max_events)
    }

    pub fn start_task(
        &mut self,
        task_id: &str,
        idempotency_key: &str,
    ) -> Result<TaskView, ControlClientError> {
        self.client.start_task(task_id, idempotency_key)
    }

    pub fn pause_task(
        &mut self,
        task_id: &str,
        idempotency_key: &str,
    ) -> Result<TaskView, ControlClientError> {
        self.client.pause_task(task_id, idempotency_key)
    }

    pub fn resume_task(
        &mut self,
        task_id: &str,
        idempotency_key: &str,
    ) -> Result<TaskView, ControlClientError> {
        self.client.resume_task(task_id, idempotency_key)
    }

    /// Cancel is terminal; the returned state is `CANCELLED`, never a rollback.
    pub fn cancel_task(
        &mut self,
        task_id: &str,
        idempotency_key: &str,
    ) -> Result<TaskView, ControlClientError> {
        self.client.cancel_task(task_id, idempotency_key)
    }

    /// Emergency stop: halt mutating dispatch and revoke pending approvals. It
    /// requires an idempotency key like every mutating control.
    pub fn emergency_stop(
        &mut self,
        reason: Option<&str>,
        idempotency_key: &str,
    ) -> Result<ControlOutcome, ControlClientError> {
        let value = self.client.emergency_stop(reason, idempotency_key)?;
        Ok(ControlOutcome::EmergencyStop {
            already_stopped: value
                .get("already_stopped")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            revoked_approvals: value
                .get("revoked_approvals")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        })
    }

    /// Apply one labelled control with its exact semantics.
    pub fn apply_control(
        &mut self,
        task_id: &str,
        control: TaskControl,
        idempotency_key: &str,
    ) -> Result<ControlOutcome, ControlClientError> {
        match control {
            TaskControl::Pause => self
                .pause_task(task_id, idempotency_key)
                .map(ControlOutcome::Task),
            TaskControl::Resume => self
                .resume_task(task_id, idempotency_key)
                .map(ControlOutcome::Task),
            TaskControl::Cancel => self
                .cancel_task(task_id, idempotency_key)
                .map(ControlOutcome::Task),
            TaskControl::EmergencyStop => self.emergency_stop(None, idempotency_key),
        }
    }

    pub fn settings(&mut self) -> Result<Value, ControlClientError> {
        self.client.settings()
    }

    pub fn grants(&mut self) -> Result<Value, ControlClientError> {
        self.client.grants()
    }

    /// Validate and apply presentation settings. No secret is accepted here.
    pub fn apply_settings(&mut self, settings: SettingsModel) -> Result<(), SettingsError> {
        settings.validate()?;
        self.settings = settings;
        Ok(())
    }

    /// Hand a secret to the sink exactly once; the shell never persists it.
    pub fn handoff_secret<S: SecretSink>(
        &self,
        sink: &mut S,
        name: &str,
        secret: SecretInput,
    ) -> Result<(), String> {
        sink.store(name, secret)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakePlane;

    #[derive(Default)]
    struct RecordingSink {
        stored: Vec<(String, String)>,
    }

    impl SecretSink for RecordingSink {
        fn store(&mut self, name: &str, secret: SecretInput) -> Result<(), String> {
            self.stored.push((name.to_string(), secret.into_secret()));
            Ok(())
        }
    }

    #[test]
    fn controls_use_semantics_matching_labels() {
        let mut shell = DesktopShell::new(FakePlane::default());
        let paused = shell.pause_task("ses_x", "P1").unwrap();
        assert_eq!(paused.state, "PAUSED");
        let resumed = shell.resume_task("ses_x", "R1").unwrap();
        assert_eq!(resumed.state, "ACTIVE");
        let cancelled = shell.cancel_task("ses_x", "C1").unwrap();
        assert_eq!(cancelled.state, "CANCELLED");
    }

    #[test]
    fn settings_validation_and_secret_handoff() {
        let mut shell = DesktopShell::new(FakePlane::default());
        assert_eq!(
            shell.apply_settings(SettingsModel {
                channel: " ".to_string(),
                ..SettingsModel::default()
            }),
            Err(SettingsError::BlankChannel)
        );
        assert!(shell
            .apply_settings(SettingsModel {
                budget_usd: Some(10.0),
                ..SettingsModel::default()
            })
            .is_ok());

        let mut sink = RecordingSink::default();
        shell
            .handoff_secret(&mut sink, "openrouter", SecretInput::new("sk-live"))
            .unwrap();
        assert_eq!(
            sink.stored,
            vec![("openrouter".to_string(), "sk-live".to_string())]
        );
    }

    #[test]
    fn a_failed_operation_surfaces_as_an_error_state() {
        let mut shell = DesktopShell::new(FakePlane {
            fail_next: Some("host unavailable".to_string()),
            ..FakePlane::default()
        });
        assert!(shell.health().is_err());
    }

    #[test]
    fn control_labels_match_their_semantics() {
        assert!(TaskControl::Pause.is_reversible());
        assert!(!TaskControl::Pause.is_terminal());
        assert!(TaskControl::Cancel.is_terminal());
        assert!(!TaskControl::Cancel.is_undo());
        assert!(TaskControl::EmergencyStop.stops_all_mutation());
        assert!(TaskControl::EmergencyStop.requires_confirmation());
    }

    #[test]
    fn apply_control_dispatches_each_semantic() {
        let mut shell = DesktopShell::new(FakePlane::default());
        let paused = shell
            .apply_control("ses_x", TaskControl::Pause, "P1")
            .unwrap();
        assert_eq!(paused.task_state(), Some("PAUSED"));
        let resumed = shell
            .apply_control("ses_x", TaskControl::Resume, "R1")
            .unwrap();
        assert_eq!(resumed.task_state(), Some("ACTIVE"));
        let cancelled = shell
            .apply_control("ses_x", TaskControl::Cancel, "C1")
            .unwrap();
        assert_eq!(cancelled.task_state(), Some("CANCELLED"));
        let stopped = shell
            .apply_control("ses_x", TaskControl::EmergencyStop, "E1")
            .unwrap();
        assert_eq!(
            stopped,
            ControlOutcome::EmergencyStop {
                already_stopped: false,
                revoked_approvals: 0,
            }
        );
    }
}
