/* WindAgent desktop renderer: tab wiring, button wiring and init(). */

document.querySelectorAll(".tab").forEach((tab) => {
  tab.addEventListener("click", () => {
    const name = tab.dataset.tab;
    activateTab(name);
    if (name === "tasks") refreshGrants();
    if (name === "settings") refreshIntegrations();
    if (["settings", "tasks", "run"].includes(name)) refreshSettings();
  });
});

function updateControlAvailability(task) {
  if (!task) return;
  const taskState = task.session_state;
  const terminal = TERMINAL_STATES.includes(taskState);
  const stopped = Boolean(state.onboarding && state.onboarding.host.emergency_stopped);
  const controls = {
    pause: [taskState === "ACTIVE", "Pause is available while the session is active."],
    resume: [taskState === "PAUSED", "Resume is available while the session is paused."],
    complete: [taskState === "ACTIVE" && !terminal, "Complete needs an active, non-terminal session."],
    cancel: [!terminal, "This session is already terminal."],
    emergency_stop: [!stopped, "The host is already emergency-stopped."],
  };
  document.querySelectorAll("button[data-control]").forEach((button) => {
    const [enabled, reason] = controls[button.dataset.control] || [false, "Unsupported control."];
    button.disabled = !enabled;
    button.title = enabled ? "" : reason;
  });
}

/* --------------------------------------------------------------- wiring -- */

$("workspace-save").addEventListener("click", async () => {
  try {
    renderOnboarding(await call("set_workspace", { path: $("workspace-input").value }));
    await refreshStatus();
    await refreshSettings();
  } catch (error) {
    showError("workspace", error);
  }
});

$("model-save").addEventListener("click", async () => {
  try {
    await call("set_model", { model: $("model-input").value });
    await call("set_budget", { budgetUsd: Number($("budget-input").value) });
    renderOnboarding(await call("onboarding"));
    await refreshStatus();
    await refreshSettings();
  } catch (error) {
    showError("profile", error);
  }
});

$("secret-save").addEventListener("click", async () => {
  const input = $("secret-input");
  try {
    const status = await call("save_credential", { secret: input.value });
    input.value = "";
    text("credential-line", `credential: ${status.present ? "present" : "missing"} (${status.backend})`);
    await refreshOnboarding();
    await refreshSettings();
  } catch (error) {
    showError("credential", error);
  }
});

$("secret-remove").addEventListener("click", async () => {
  if (!confirm("Remove the stored provider credential? This cannot be undone.")) return;
  try {
    const status = await call("delete_credential");
    $("secret-input").value = "";
    text(
      "credential-line",
      `credential: ${status.present ? "present" : "missing"} (${status.backend})`
    );
    text(
      "setup-note",
      status.present
        ? `credential is still present after the delete: ${status.note}`
        : `no credential is stored: ${status.note}`
    );
    await refreshSettings();
  } catch (error) {
    showError("credential", error);
  }
});

$("recording-save").addEventListener("click", async () => {
  const profile = $("recording-input").value;
  try {
    await call("set_recording_profile", { profile });
    text("setup-note", `recording profile saved: ${profile}`);
    await refreshSettings();
  } catch (error) {
    showError("recording profile", error);
  }
});

$("deps-reprobe").addEventListener("click", async () => {
  try {
    const report = await call("probe_dependencies");
    renderDependencies(report);
    text("deps-note", dependencySummary(report));
  } catch (error) {
    showError("dependency probe", error);
  }
});

$("host-start").addEventListener("click", async () => {
  try {
    const status = await call("start_host");
    text("setup-note", status.note);
    await refreshOnboarding();
  } catch (error) {
    showError("host", error);
  }
});

$("profile-write").addEventListener("click", async () => {
  // config/providers.toml can be hand-edited, so it is only replaced on an
  // explicit yes. The command returns the path in both modes and no note, so
  // the line below cannot say which one ran.
  const force = confirm(
    "Overwrite an existing config/providers.toml? Cancel writes it only when it is missing."
  );
  try {
    const path = await call("write_provider_profile", { force });
    text(
      "setup-note",
      force
        ? `provider profile written, replacing the previous file: ${path}`
        : `provider profile written, or kept as it was when it already existed: ${path}`
    );
  } catch (error) {
    showError("provider profile", error);
  }
});

$("mission-submit").addEventListener("click", async () => {
  const submit = $("mission-submit");
  if (submit.disabled) return;
  submit.disabled = true;
  try {
    text("mission-note", "submitting...");
    const acceptance = await call("accept_mission", {
      goal: $("goal-input").value,
      constraints: $("constraints-input").value.split(/\r?\n/).map((item) => item.trim()).filter(Boolean),
      acceptanceCriteria: $("criteria-input").value.split(/\r?\n/).map((item) => item.trim()).filter(Boolean),
      verifyCommand: $("verify-command").value || null,
      verifyArgs: ($("verify-args").value || "").split(" ").filter(Boolean),
    });
    text(
      "mission-note",
      `accepted ${acceptance.session_id} -> ${acceptance.operation_id} (${acceptance.state}, key ${acceptance.idempotency_key})`
    );
    state.openTaskId = acceptance.session_id;
    rememberRun(acceptance);
    renderOperation(await call("poll_operation", { operationId: acceptance.operation_id }));
    startPolling();
    await refreshTasks();
    await refreshGrants();
  } catch (error) {
    showError("mission", error);
    text("mission-note", `mission failed: ${error && error.message ? error.message : error}`);
  } finally {
    submit.disabled = false;
  }
});

$("op-cancel").addEventListener("click", async () => {
  if (!state.activeOperation) return;
  try {
    renderOperation(
      await call("cancel_operation", { operationId: state.activeOperation.operation_id })
    );
    await refreshGrants();
  } catch (error) {
    showError("cancel", error);
  }
});

$("tasks-refresh").addEventListener("click", () => {
  refreshTasks();
  refreshGrants();
});

document.querySelectorAll("button[data-control]").forEach((button) => {
  button.addEventListener("click", async () => {
    const control = button.dataset.control;
    /* state.openTaskId is the session id, which is what open_run/poll_run and
       apply_control take. state.currentTask.task_id is the domain task id, a
       different value, so it must not be used as a fallback here. */
    const taskId = state.openTaskId;
    if (!taskId) return;
    if ((control === "cancel" || control === "emergency_stop") && !confirm(`Apply ${control}?`)) {
      return;
    }
    try {
      if (control === "complete") {
        const task = await call("complete_task", { taskId });
        text("control-note", `complete: ${task && task.state ? task.state : JSON.stringify(task)}`);
      } else {
        const outcome = await call("apply_control", { taskId, control });
        text("control-note", `${control}: ${JSON.stringify(outcome)}`);
      }
      await refreshTasks();
      await refreshGrants();
    } catch (error) {
      showError("control", error);
    }
  });
});

$("privacy-save").addEventListener("click", async () => {
  try {
    const saved = await call("set_privacy_mode", { privacyMode: $("privacy-input").value });
    $("privacy-input").value = saved.privacy_mode;
    text("settings-note", `privacy mode saved: ${saved.privacy_mode}`);
    await refreshSettings();
  } catch (error) {
    showError("privacy mode", error);
  }
});

$("diagnostic-export").addEventListener("click", async () => {
  try {
    const bundle = await call("diagnostic_export");
    renderDiagnostics(bundle);
    text(
      "settings-note",
      `diagnostics exported (${bundle.redactions} redaction(s)); host log lines: ${bundle.host_log_tail.length}`
    );
  } catch (error) {
    showError("diagnostics", error);
  }
});

$("host-stop").addEventListener("click", async () => {
  if (!confirm("Stop the host this app started? Running tasks stop.")) return;
  try {
    const stopped = await call("stop_host");
    text("settings-note", stopped ? "host stopped" : "no host was started by this app instance");
    await refreshOnboarding();
  } catch (error) {
    showError("stop host", error);
  }
});

async function init() {
  await refreshStatus();
  await refreshOnboarding();
  await refreshTasks().catch(() => {});
  await restoreRun();
  await refreshSettings();
  startHealthBeat();
}

init();
