/* WindAgent desktop renderer.
 *
 * The renderer holds presentation state only. Every value on screen comes from
 * a Tauri command backed by the control plane; no database, scheduler or
 * provider key is reachable from this file. A secret typed here is handed to
 * the OS credential store once and is never read back.
 */

const { invoke } = window.__TAURI__.core;

const state = {
  status: null,
  onboarding: null,
  activeOperation: null,
  openTaskId: null,
  pollTimer: null,
};

const $ = (id) => document.getElementById(id);

function text(id, value) {
  const node = $(id);
  if (node) node.textContent = value == null ? "" : String(value);
}

function showError(prefix, error) {
  const message = `${prefix}: ${error && error.message ? error.message : error}`;
  console.error(message);
  text("setup-note", message);
}

async function call(command, args) {
  return invoke(command, args || {});
}

/* ---------------------------------------------------------------- tabs -- */

function activateTab(name) {
  document.querySelectorAll(".tab").forEach((tab) => {
    tab.classList.toggle("active", tab.dataset.tab === name);
  });
  document.querySelectorAll(".tab-panel").forEach((panel) => {
    panel.classList.toggle("active", panel.id === `tab-${name}`);
  });
}

document.querySelectorAll(".tab").forEach((tab) => {
  tab.addEventListener("click", () => activateTab(tab.dataset.tab));
});

/* -------------------------------------------------------------- render -- */

function badgeClass(state) {
  if (["READY", "COMPLETED", "PASSED", "ACTIVE"].includes(state)) return "ok";
  if (["ERROR", "FAILED", "CANCELLED", "NEEDS_RECONCILIATION"].includes(state)) return "bad";
  if (["OFFLINE", "EMPTY", "QUEUED", "RUNNING", "PAUSED"].includes(state)) return "warn";
  return "";
}

function renderStatus(status) {
  state.status = status;
  text("channel-badge", status.badge);
  text("digest-line", `${status.version} ${String(status.build_digest).slice(0, 19)}`);
  text("header-sub", `${status.pipe} · ${status.data_dir}`);
  $("workspace-input").value = status.workspace_root || "";
  $("model-input").value = status.model || "";
  $("budget-input").value = status.budget_usd;
}

function renderOnboarding(snapshot) {
  state.onboarding = snapshot;
  const badge = $("onboarding-badge");
  badge.textContent = snapshot.state;
  badge.className = `badge ${badgeClass(snapshot.state)}`;
  text("setup-note", snapshot.note);
  text(
    "credential-line",
    `credential: ${snapshot.credential.present ? "present" : "missing"} (${snapshot.credential.backend})`
  );
  const dot = $("host-dot");
  dot.className = `dot ${snapshot.host.reachable ? "ok" : ""}`;
  text("host-line", snapshot.host.reachable ? `host: pid ${snapshot.host.pid}` : "host: offline");

  const body = $("deps-table").querySelector("tbody");
  body.innerHTML = "";
  for (const dependency of snapshot.dependencies.statuses) {
    const row = document.createElement("tr");
    row.innerHTML = `
      <td>${dependency.name}</td>
      <td class="${dependency.detected ? "" : "muted"}">${dependency.detected ? "detected" : "missing"}</td>
      <td class="mono">${dependency.path || ""}</td>
      <td class="mono">${dependency.version || ""}</td>`;
    body.appendChild(row);
  }
}

function renderVerification(verification) {
  if (!verification) return "";
  const cls = verification.passed ? "passed" : "failed";
  return `<div class="verification ${cls}">
    <strong>verification: ${verification.state}</strong>
    <span class="muted"> (${verification.passed_checks}/${verification.required_checks} required checks passed${
      verification.failed_checks ? `, ${verification.failed_checks} failed` : ""
    })</span>
    ${verification.detail ? `<p class="muted">${escapeHtml(verification.detail)}</p>` : ""}
  </div>`;
}

function renderPatch(patch) {
  if (!patch || !patch.files || patch.files.length === 0) return "";
  const files = patch.files
    .map(
      (file) => `<details class="patch">
        <summary>${escapeHtml(file.change)} · ${escapeHtml(file.path)}</summary>
        <pre>${escapeHtml(file.diff || "(no diff)")}</pre>
      </details>`
    )
    .join("");
  return `<h3>Patch${patch.truncated ? " (truncated)" : ""}</h3>${files}`;
}

function renderDeliverable(targetId, deliverable) {
  const node = $(targetId);
  if (!deliverable) {
    node.innerHTML = "";
    return;
  }
  node.innerHTML = `
    <p><span class="badge ${badgeClass(deliverable.state)}">${deliverable.state}</span>
    <span class="muted"> ${escapeHtml(deliverable.note || "")}</span></p>
    ${deliverable.failure ? `<p class="muted">failure: ${escapeHtml(deliverable.failure)}</p>` : ""}
    ${renderVerification(deliverable.verification)}
    ${renderPatch(deliverable.patch)}`;
}

function escapeHtml(value) {
  return String(value == null ? "" : value)
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;");
}

function renderOperation(view) {
  state.activeOperation = view.terminal ? null : view;
  const panel = $("operation-panel");
  panel.classList.remove("hidden");
  const badge = $("op-state");
  badge.textContent = view.state;
  badge.className = `badge ${badgeClass(view.state)}`;
  text("op-effect", `effect: ${view.effect_state}`);
  text("op-note", `${view.note}${view.cancel_requested ? " (cancel requested)" : ""}`);
  $("op-cancel").disabled = view.terminal || view.cancel_requested;
  renderDeliverable("op-deliverable", view.deliverable);
}

function renderRun(poll) {
  $("run-panel").classList.remove("hidden");
  text("run-title", poll.task.session_id);
  const badge = $("run-state");
  badge.textContent = poll.task.session_state;
  badge.className = `badge ${badgeClass(poll.task.session_state)}`;
  text("run-step", poll.current_step ? `last event: ${poll.current_step}` : "");
  text("run-note", poll.resnapshot_required ? `resnapshot: ${poll.note}` : poll.note);
  renderDeliverable("run-deliverable", poll.deliverable);
  const events = $("run-events");
  events.innerHTML = "";
  for (const event of poll.events.slice(-80)) {
    const item = document.createElement("li");
    item.textContent = `#${event.sequence} ${event.kind}`;
    events.appendChild(item);
  }
}

/* ------------------------------------------------------------ commands -- */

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
    body.innerHTML = "";
    for (const task of tasks) {
      const row = document.createElement("tr");
      row.innerHTML = `
        <td class="mono">${escapeHtml(task.session_id)}</td>
        <td><span class="badge ${badgeClass(task.session_state)}">${task.session_state}</span></td>
        <td>${task.revision}</td>
        <td class="mono">${escapeHtml(task.updated_at)}</td>
        <td><button data-open="${escapeHtml(task.session_id)}">Open</button></td>`;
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

async function openRun(taskId) {
  state.openTaskId = taskId;
  try {
    renderRun(await call("open_run", { taskId }));
    activateTab("runs");
    startPolling();
  } catch (error) {
    showError("open run", error);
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
  } catch (error) {
    showError("settings", error);
  }
}

function startPolling() {
  if (state.pollTimer) return;
  state.pollTimer = setInterval(async () => {
    if (state.activeOperation) {
      try {
        renderOperation(await call("poll_operation", { operationId: state.activeOperation.operation_id }));
      } catch (error) {
        console.error("poll operation failed", error);
      }
    }
    if (state.openTaskId) {
      try {
        renderRun(await call("poll_run", { taskId: state.openTaskId }));
      } catch (error) {
        console.error("poll run failed", error);
      }
    }
    if (!state.activeOperation && !state.openTaskId) {
      clearInterval(state.pollTimer);
      state.pollTimer = null;
    }
  }, 1500);
}

/* --------------------------------------------------------------- wiring -- */

$("workspace-save").addEventListener("click", async () => {
  try {
    renderOnboarding(await call("set_workspace", { path: $("workspace-input").value }));
    await refreshStatus();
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
  } catch (error) {
    showError("credential", error);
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
  try {
    const path = await call("write_provider_profile", { force: true });
    text("setup-note", `provider profile written: ${path}`);
  } catch (error) {
    showError("provider profile", error);
  }
});

$("mission-submit").addEventListener("click", async () => {
  try {
    text("mission-note", "submitting...");
    const acceptance = await call("accept_mission", {
      goal: $("goal-input").value,
      verifyCommand: $("verify-command").value || null,
      verifyArgs: ($("verify-args").value || "").split(" ").filter(Boolean),
    });
    text(
      "mission-note",
      `accepted ${acceptance.task.session_id} (key ${acceptance.idempotency_key})`
    );
    state.openTaskId = acceptance.task.session_id;
    if (acceptance.operation_id) {
      renderOperation(await call("poll_operation", { operationId: acceptance.operation_id }));
    }
    startPolling();
    await refreshTasks();
  } catch (error) {
    showError("mission", error);
    text("mission-note", `mission failed: ${error && error.message ? error.message : error}`);
  }
});

$("op-cancel").addEventListener("click", async () => {
  if (!state.activeOperation) return;
  try {
    renderOperation(
      await call("cancel_operation", { operationId: state.activeOperation.operation_id })
    );
  } catch (error) {
    showError("cancel", error);
  }
});

$("tasks-refresh").addEventListener("click", refreshTasks);

document.querySelectorAll("button[data-control]").forEach((button) => {
  button.addEventListener("click", async () => {
    const control = button.dataset.control;
    if (!state.openTaskId) return;
    if ((control === "cancel" || control === "emergency_stop") && !confirm(`Apply ${control}?`)) {
      return;
    }
    try {
      const outcome = await call("apply_control", { taskId: state.openTaskId, control });
      text("control-note", `${control}: ${JSON.stringify(outcome)}`);
      await refreshTasks();
    } catch (error) {
      showError("control", error);
    }
  });
});

$("diagnostic-export").addEventListener("click", async () => {
  try {
    const bundle = await call("diagnostic_export");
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
  await refreshSettings();
}

init();
