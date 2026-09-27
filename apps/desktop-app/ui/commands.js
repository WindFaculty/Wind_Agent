/* WindAgent desktop renderer: the Tauri command wrappers and the localStorage
 * restore of the run that was open when the window closed. */

async function refreshStatus() {
  try {
    renderStatus(await call("app_status"));
  } catch (error) {
    showError("app status", error);
  }
}

async function refreshOnboarding() {
  try {
    renderOnboarding(await call("onboarding"));
  } catch (error) {
    showError("onboarding", error);
  }
}

async function refreshTasks() {
  try {
    const tasks = await call("list_tasks");
    const body = $("tasks-table").querySelector("tbody");
    body.replaceChildren();
    for (const task of tasks) {
      const row = document.createElement("tr");
      const session = document.createElement("td");
      session.className = "mono";
      session.textContent = task.session_id;
      const statusCell = document.createElement("td");
      const badge = document.createElement("span");
      badge.className = `badge ${badgeClass(task.session_state)}`;
      badge.textContent = task.session_state;
      statusCell.appendChild(badge);
      const revision = document.createElement("td");
      revision.textContent = task.revision;
      const updated = document.createElement("td");
      updated.className = "mono";
      updated.textContent = task.updated_at;
      const action = document.createElement("td");
      const open = document.createElement("button");
      open.dataset.open = task.session_id;
      open.textContent = "Open";
      action.appendChild(open);
      row.append(session, statusCell, revision, updated, action);
      body.appendChild(row);
    }
    body.querySelectorAll("button[data-open]").forEach((button) => {
      button.addEventListener("click", () => openRun(button.dataset.open));
    });
    text("runs-note", `${tasks.length} task(s)`);
  } catch (error) {
    showError("tasks", error);
  }
}

function grantsNotice(value) {
  let node = state.grantsNotice;
  if (!node) {
    node = document.createElement("p");
    node.className = "muted";
    state.grantsNotice = node;
  }
  if (!node.isConnected) $("approvals-panel").before(node);
  node.textContent = value || "";
}

async function refreshGrants() {
  try {
    const view = (await call("grants")) || {};
    const pending = view.pending || [];
    const note = view.note || "";
    text("approvals-note", note);
    if (!view.available) {
      text("approvals-count", "");
      $("approvals-list").replaceChildren();
      $("approvals-panel").classList.add("hidden");
      grantsNotice(`${note ? `${note} ` : ""}${APPROVAL_HINT}`);
      return;
    }
    $("approvals-panel").classList.remove("hidden");
    text("approvals-count", pending.length);
    grantsNotice("");
    const list = $("approvals-list");
    list.replaceChildren();
    for (const item of pending) renderGrantItem(list, item);
    if (list.childElementCount === 0) {
      mutedLine(list, "No approval is waiting on this host");
    }
    mutedLine(list, APPROVAL_HINT);
  } catch (error) {
    showError("grants", error);
  }
}

async function openRun(sessionId) {
  const remembered = rememberedRun();
  if (remembered && remembered.session_id !== sessionId) forgetRun();
  if (state.runsNotice) state.runsNotice.textContent = "";
  state.openTaskId = sessionId;
  try {
    renderRun(await call("open_run", { taskId: sessionId }));
    activateTab("run");
    startPolling();
  } catch (error) {
    showError("open run", error);
  }
}

/* The run handle is the session id, not the domain task id: the Tasks table hands
   session_id to openRun, app.js assigns session_id to state.openTaskId, and
   core/mission.rs keys settings.submissions by session_id. Persisting task_id
   here made every comparison below fail and the run was forgotten on each start. */
function rememberRun(acceptance) {
  try {
    localStorage.setItem(
      RESTORE_KEY,
      JSON.stringify({
        session_id: acceptance.session_id,
        operation_id: acceptance.operation_id,
        saved_at: Date.now(),
      })
    );
  } catch (error) {}
}

function forgetRun() {
  try {
    localStorage.removeItem(RESTORE_KEY);
  } catch (error) {}
}

function rememberedRun() {
  try {
    const saved = JSON.parse(localStorage.getItem(RESTORE_KEY));
    return saved && saved.session_id ? saved : null;
  } catch (error) {
    return null;
  }
}

function runsNotice(value) {
  let node = state.runsNotice;
  if (!node) {
    node = document.createElement("p");
    node.className = "muted";
    state.runsNotice = node;
  }
  if (!node.isConnected) $("run-panel").before(node);
  node.textContent = value;
}

async function restoreRun() {
  const remembered = rememberedRun();
  if (!remembered) return;
  let tasks = null;
  try {
    tasks = await call("list_tasks");
  } catch (error) {
    return;
  }
  const known = (tasks || []).some((task) => task.session_id === remembered.session_id);
  if (!known) {
    forgetRun();
    activateTab("run");
    runsNotice("The run from the previous session is no longer on this host.");
    return;
  }
  await openRun(remembered.session_id);
  try {
    const operationId =
      (await call("operation_for_task", { taskId: remembered.session_id })) ||
      remembered.operation_id;
    if (operationId) renderOperation(await call("poll_operation", { operationId }));
    await refreshGrants();
  } catch (error) {
    showError("restore operation", error);
  }
}

async function refreshSettings() {
  try {
    const snapshot = await call("settings_snapshot");
    const rows = [
      ["channel", snapshot.channel],
      ["badge", snapshot.badge],
      ["app version", snapshot.app_version],
      ["build digest", snapshot.build_digest],
      ["workspace", snapshot.workspace_root],
      ["model", snapshot.model],
      ["budget (USD)", snapshot.budget_usd],
      ["recording profile", snapshot.recording_profile],
      ["config revision", snapshot.config_revision],
      ["host", snapshot.host.note],
      ["router", snapshot.router.note],
      ["tool policy", JSON.stringify(snapshot.tool_policy)],
    ];
    const list = $("settings-list");
    list.innerHTML = rows
      .map(([key, value]) => `<dt>${key}</dt><dd>${escapeHtml(value == null ? "-" : value)}</dd>`)
      .join("");
    if (snapshot.recording_profile) $("recording-input").value = snapshot.recording_profile;
    if (snapshot.privacy_mode) $("privacy-input").value = snapshot.privacy_mode;
  } catch (error) {
    showError("settings", error);
  }
}

async function refreshIntegrations() {
  try {
    renderIntegrations(await call("integration_status"));
  } catch (error) {
    showError("integrations", error);
  }
}
