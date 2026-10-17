use super::*;

fn run_poll(tracker: &RunTracker, resnapshot: bool, note: &str) -> RunPoll {
    let view = tracker.view();
    RunPoll {
        task: view.task,
        current_step: view.current_step,
        events: view.events,
        deliverable: view.deliverable,
        tool_history: view.tool_history,
        tool_usage: view.tool_usage,
        worker_delegation: view.worker_delegation,
        resnapshot_required: resnapshot,
        resync_cause: None,
        note: note.to_string(),
    }
}

impl AppCore {
    pub fn get_task(&mut self, task_id: &str) -> Result<TaskView, AppError> {
        self.ensure_host()?;
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| AppError::State("host client is not connected".to_string()))?;
        Ok(client.get_task(task_id)?)
    }

    /// Mark a task completed through the host. The host owns the state
    /// transition; the app never writes it locally.
    pub fn complete_task(&mut self, task_id: &str) -> Result<TaskView, AppError> {
        self.ensure_host()?;
        let key = self.next_key("complete");
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| AppError::State("host client is not connected".to_string()))?;
        Ok(client.complete_task(task_id, &key)?)
    }

    pub fn list_tasks(&mut self) -> Result<Vec<TaskSummaryView>, AppError> {
        self.ensure_host()?;
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| AppError::State("host client is not connected".to_string()))?;
        Ok(client.list_tasks(false)?)
    }

    /// Open (or reopen) a run. A host generation change discards the old
    /// tracker: the UI must resnapshot instead of showing stale progress.
    pub fn open_run(&mut self, task_id: &str) -> Result<RunPoll, AppError> {
        self.ensure_host()?;
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| AppError::State("host client is not connected".to_string()))?;
        let tracker = RunTracker::open(client, task_id)?;
        let poll = run_poll(&tracker, false, "run opened from a fresh snapshot");
        self.runs.insert(task_id.to_string(), tracker);
        Ok(poll)
    }

    /// Drop the tracker and reopen the run, tagging *why* the UI has to
    /// resnapshot. The note comes from the cause so the two cannot drift.
    fn resnapshot(&mut self, task_id: &str, cause: ResyncCause) -> Result<RunPoll, AppError> {
        self.runs.remove(task_id);
        let mut poll = self.open_run(task_id)?;
        poll.resnapshot_required = true;
        poll.resync_cause = Some(cause);
        poll.note = cause.note().to_string();
        Ok(poll)
    }

    pub fn poll_run(&mut self, task_id: &str) -> Result<RunPoll, AppError> {
        let health = self.health()?;
        let generation_changed = self.host_generation != Some(health.host_generation);
        self.host_generation = Some(health.host_generation);
        if generation_changed {
            return self.resnapshot(task_id, ResyncCause::HostGenerationChanged);
        }
        if !self.runs.contains_key(task_id) {
            return self.resnapshot(task_id, ResyncCause::RunNotOpen);
        }
        let outcome = {
            let client = self
                .client
                .as_mut()
                .ok_or_else(|| AppError::State("host client is not connected".to_string()))?;
            let tracker = self
                .runs
                .get_mut(task_id)
                .ok_or_else(|| AppError::State("run is not open".to_string()))?;
            tracker.poll(client, 200)?
        };
        match outcome {
            wind_desktop::PollOutcome::Applied(_) => {
                let tracker = self
                    .runs
                    .get(task_id)
                    .ok_or_else(|| AppError::State("run is not open".to_string()))?;
                Ok(run_poll(tracker, false, "event tail folded"))
            }
            wind_desktop::PollOutcome::ResnapshotRequired => {
                self.resnapshot(task_id, ResyncCause::SnapshotRejected)
            }
        }
    }

    /// Apply one labelled control (pause/resume/cancel/emergency stop).
    pub fn apply_control(
        &mut self,
        task_id: &str,
        control: TaskControl,
    ) -> Result<ControlOutcome, AppError> {
        self.ensure_host()?;
        let key = self.next_key("control");
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| AppError::State("host client is not connected".to_string()))?;
        let outcome = match control {
            TaskControl::Pause => ControlOutcome::Task(Box::new(client.pause_task(task_id, &key)?)),
            TaskControl::Resume => {
                ControlOutcome::Task(Box::new(client.resume_task(task_id, &key)?))
            }
            TaskControl::Cancel => {
                ControlOutcome::Task(Box::new(client.cancel_task(task_id, &key)?))
            }
            TaskControl::EmergencyStop => emergency_outcome(client.emergency_stop(None, &key)?),
        };
        Ok(outcome)
    }

    pub fn emergency_stop(&mut self) -> Result<ControlOutcome, AppError> {
        self.ensure_host()?;
        let key = self.next_key("estop");
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| AppError::State("host client is not connected".to_string()))?;
        Ok(emergency_outcome(client.emergency_stop(None, &key)?))
    }
}
