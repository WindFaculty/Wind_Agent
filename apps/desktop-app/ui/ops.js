/* WindAgent desktop renderer: the poll loop, its backoff and the idle host
 * health beat. */

function nextPollDelay(delay) {
  return Math.min(Math.round(delay * 1.5), POLL_MAX);
}

function startPolling() {
  if (state.healthTimer) {
    clearTimeout(state.healthTimer);
    state.healthTimer = null;
  }
  if (state.pollTimer) return;
  state.pollDelay = POLL_MIN;
  pollOnce();
}

async function pollOnce() {
  state.pollTimer = null;
  let failed = false;
  if (state.activeOperation) {
    try {
      renderOperation(await call("poll_operation", { operationId: state.activeOperation.operation_id }));
    } catch (error) {
      showError("poll operation", error);
      failed = true;
    }
  }
  if (state.openTaskId) {
    try {
      renderRun(await call("poll_run", { taskId: state.openTaskId }));
    } catch (error) {
      showError("poll run", error);
      failed = true;
    }
  }
  if (!state.activeOperation && !state.openTaskId) {
    startHealthBeat();
    return;
  }
  state.pollDelay = failed ? nextPollDelay(state.pollDelay) : POLL_MIN;
  state.pollTimer = setTimeout(pollOnce, state.pollDelay);
}

function startHealthBeat() {
  if (state.pollTimer || state.healthTimer) return;
  if (state.activeOperation || state.openTaskId) return;
  state.healthTimer = setTimeout(healthOnce, HEALTH_EVERY);
}

async function healthOnce() {
  state.healthTimer = null;
  try {
    state.onboarding = await call("onboarding");
    renderHost(state.onboarding.host);
    updateControlAvailability(state.currentTask);
  } catch (error) {
    showError("host health", error);
  }
  startHealthBeat();
}
