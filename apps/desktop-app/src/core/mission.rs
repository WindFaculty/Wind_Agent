use super::*;

impl AppCore {
    // -- missions and runs -------------------------------------------------

    /// Submit a coding goal. The host creates the task and durably accepts its
    /// execution in one operation, so a bare goal always reaches the coding
    /// loop (P01).
    pub fn accept_mission(
        &mut self,
        goal: &str,
        verify: Option<(&str, &[&str])>,
    ) -> Result<MissionAcceptance, AppError> {
        self.accept_mission_with_requirements(goal, &[], &[], verify)
    }

    /// Submit a mission with explicit constraints and acceptance criteria.
    /// These are included in the prompt sent to the host because the current
    /// control-plane mission contract accepts a typed goal string only.
    pub fn accept_mission_with_requirements(
        &mut self,
        goal: &str,
        constraints: &[String],
        acceptance_criteria: &[String],
        verify: Option<(&str, &[&str])>,
    ) -> Result<MissionAcceptance, AppError> {
        let mut draft = MissionDraft::new(goal);
        for constraint in constraints {
            draft = draft.with_constraint(constraint);
        }
        for criterion in acceptance_criteria {
            draft = draft.with_acceptance_criterion(criterion);
        }
        if let Some((command, args)) = verify {
            draft = draft.with_verification(command, args);
        }
        // Constraints and acceptance criteria travel inside the typed goal
        // string; the mission contract itself accepts a goal and a verification
        // plan only.
        draft.goal = mission_prompt(&draft);
        // Pin the workspace the user selected; the host resolves it durably and
        // never substitutes its own fallback root.
        draft.workspace_root = Some(self.workspace_root()?);
        self.ensure_host()?;
        let key = self.next_key("mission");
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| AppError::State("host client is not connected".to_string()))?;
        let accepted = draft.submit(client, &key)?;
        self.settings
            .submissions
            .insert(accepted.session_id.clone(), accepted.operation_id.clone());
        self.save_settings()?;
        Ok(MissionAcceptance {
            session_id: accepted.session_id,
            task_id: accepted.task_id,
            operation_id: accepted.operation_id,
            state: accepted.state,
            idempotency_key: key,
        })
    }

    fn operation_view(&self, execution: CodingExecutionView) -> OperationView {
        let terminal = matches!(
            execution.state.as_str(),
            "COMPLETED" | "FAILED" | "CANCELLED" | "NEEDS_RECONCILIATION"
        );
        let deliverable = execution
            .result
            .as_ref()
            .map(DeliverableView::from_delivery);
        let note = if terminal {
            execution
                .failure
                .clone()
                .unwrap_or_else(|| format!("execution finished: {}", execution.state))
        } else if execution.state == "QUEUED" {
            "execution is queued on the host and waiting for dispatch".to_string()
        } else if execution.state == "CANCEL_REQUESTED" {
            "cancellation was recorded; waiting for the host to confirm the effect stopped"
                .to_string()
        } else if let Some(progress) = execution.router_progress.as_ref() {
            if progress.state == "COOLING_DOWN" {
                let retry = progress
                    .retry_after_ms
                    .map(|millis| format!("; last retry estimate was about {millis} ms"))
                    .unwrap_or_default();
                format!("{}{}", progress.note, retry)
            } else {
                progress.note.clone()
            }
        } else {
            "execution is active; the provider result is pending and no router wait state is \
             currently reported"
                .to_string()
        };
        let waiting = execution.state == "QUEUED";
        OperationView {
            operation_id: execution.operation_id,
            session_id: execution.session_id,
            turn_id: execution.turn_id,
            state: execution.state,
            effect_state: execution.effect_state,
            cancel_requested: execution.cancel_requested,
            failure: execution.failure,
            deliverable,
            waiting,
            active: !terminal,
            terminal,
            note,
            router_progress: execution.router_progress,
        }
    }

    pub fn poll_operation(&mut self, operation_id: &str) -> Result<OperationView, AppError> {
        self.ensure_host()?;
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| AppError::State("host client is not connected".to_string()))?;
        let execution = client.get_execution(operation_id)?;
        Ok(self.operation_view(execution))
    }

    /// Cancel an accepted execution. The acknowledgement is durable; the UI
    /// keeps polling until the execution reaches a terminal state.
    pub fn cancel_operation(&mut self, operation_id: &str) -> Result<OperationView, AppError> {
        self.ensure_host()?;
        let key = self.next_key("cancel");
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| AppError::State("host client is not connected".to_string()))?;
        let execution =
            client.cancel_execution(operation_id, Some("cancelled from the desktop app"), &key)?;
        Ok(self.operation_view(execution))
    }

    pub fn operation_for_task(&self, task_id: &str) -> Option<String> {
        self.settings.submissions.get(task_id).cloned()
    }
}
