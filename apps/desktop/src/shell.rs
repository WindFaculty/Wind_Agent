//! Desktop shell: the desktop control plane over the shared client
//! (WA03.P4.T4).
//!
//! The shell owns *presentation state* only. Scheduling, secrets and the
//! database stay in the host; the shell calls the control client and renders
//! the result. Controls use labels that match their semantics: pause is
//! reversible, cancel is terminal, and the view never presents an unknown
//! effect as finished.

use crate::mission::{MissionCreateError, MissionDraft};
use crate::plane::ControlPlaneClient;
use crate::runs::{PollOutcome, RunTracker};
use crate::settings::{SecretInput, SecretSink, SettingsError, SettingsModel};
use serde_json::Value;
use wind_runtime::control::{ControlClientError, HealthView, TaskView};

pub struct DesktopShell<C: ControlPlaneClient> {
    client: C,
    settings: SettingsModel,
}

impl<C: ControlPlaneClient> DesktopShell<C> {
    pub fn new(client: C) -> Self {
        Self {
            client,
            settings: SettingsModel::default(),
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

    pub fn list_tasks(&mut self, include_archived: bool) -> Result<Vec<Value>, ControlClientError> {
        self.client.list_tasks(include_archived).map(|tasks| {
            tasks
                .into_iter()
                .map(|task| serde_json::to_value(task).unwrap_or(Value::Null))
                .collect()
        })
    }

    pub fn open_run(&mut self, task_id: &str) -> Result<RunTracker, ControlClientError> {
        RunTracker::open(&mut self.client, task_id)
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
}
