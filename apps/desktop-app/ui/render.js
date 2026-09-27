/* WindAgent desktop renderer: status, dependency, operation and run views. */

function renderStatus(status) {
  state.status = status;
  text("channel-badge", status.badge);
  text("digest-line", `${status.version} ${String(status.build_digest).slice(0, 19)}`);
  text("header-sub", `${status.pipe} · ${status.data_dir}`);
  $("workspace-input").value = status.workspace_root || "";
  $("model-input").value = status.model || "";
  $("budget-input").value = status.budget_usd;
}

function renderHost(host) {
  const dot = $("host-dot");
  dot.className = `dot ${host.reachable ? "ok" : ""}`;
  text("host-line", host.reachable ? `host: pid ${host.pid}` : "host: offline");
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
  renderHost(snapshot.host);
  renderDependencies(snapshot.dependencies);
  updateControlAvailability(state.currentTask);
}

const REQUIRED_DEPENDENCIES = ["git", "rust", "python"];

function dependencyStatuses(report) {
  return (report && report.statuses) || [];
}

/// The `DependencyReport::summary` the host cannot serialize, plus the names of
/// the required tools still missing: "0 required missing" is never the only word
/// on the screen when a required tool is absent.
function dependencySummary(report) {
  const statuses = dependencyStatuses(report);
  const detected = statuses.filter((item) => item.detected).length;
  const missing = statuses.filter(
    (item) => !item.detected && REQUIRED_DEPENDENCIES.includes(item.id)
  );
  const summary = `${detected}/${statuses.length} tools detected (${missing.length} required missing)`;
  return missing.length ? `${summary}: ${missing.map((item) => item.name).join(", ")}` : summary;
}

function renderDependencies(report) {
  const body = $("deps-table").querySelector("tbody");
  body.replaceChildren();
  for (const dependency of dependencyStatuses(report)) {
    const row = document.createElement("tr");
    const values = [
      dependency.name,
      dependency.detected ? "detected" : "missing",
      dependency.path || "",
      dependency.version || "",
    ];
    values.forEach((value, index) => {
      const cell = document.createElement("td");
      cell.textContent = value;
      if (index === 1 && !dependency.detected) cell.className = "muted";
      if (index >= 2) cell.className = "mono";
      row.appendChild(cell);
    });
    body.appendChild(row);
  }
}

function renderVerification(verification) {
  if (!verification) return "";
  const cls = verification.passed ? "passed" : "failed";
  return `<div class="verification ${cls}">
    <strong>verification: ${escapeHtml(verification.state)}</strong>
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
    <p><span class="badge ${badgeClass(deliverable.state)}">${escapeHtml(deliverable.state)}</span>
    <span class="muted"> ${escapeHtml(deliverable.note || "")}</span></p>
    ${deliverable.failure ? `<p class="muted">failure: ${escapeHtml(deliverable.failure)}</p>` : ""}
    ${renderVerification(deliverable.verification)}
    ${renderPatch(deliverable.patch)}`;
}

function renderOperation(view) {
  state.activeOperation = view.terminal ? null : view;
  const panel = $("operation-panel");
  panel.classList.remove("hidden");
  const badge = $("op-state");
  badge.textContent = view.state;
  badge.className = `badge ${badgeClass(view.state)}`;
  text("op-effect", `effect: ${view.effect_state}`);
  const route = view.router_progress
    ? ` · ${view.router_progress.state} (${view.router_progress.model_id})`
    : "";
  text("op-note", `${view.note}${route}${view.cancel_requested ? " (cancel requested)" : ""}`);
  $("op-cancel").disabled = view.terminal || view.cancel_requested;
  renderDeliverable("op-deliverable", view.deliverable);
}

function setRunVisible(open) {
  $("run-panel").classList.toggle("hidden", !open);
  $("run-empty").classList.toggle("hidden", open);
}

function renderRun(poll) {
  state.currentTask = poll.task;
  if (TERMINAL_STATES.includes(poll.task.session_state)) {
    state.openTaskId = null;
    forgetRun();
  }
  /* turn_rows and agent_rows carry skip_serializing_if = "Vec::is_empty", so an
     empty task sends no key at all. Default them before reading. */
  const turnRows = poll.task.turn_rows || [];
  const agentRows = poll.task.agent_rows || [];
  setRunVisible(true);
  text("run-title", poll.task.session_id);
  const badge = $("run-state");
  badge.textContent = poll.task.session_state;
  badge.className = `badge ${badgeClass(poll.task.session_state)}`;
  text("run-step", poll.current_step ? `last event: ${poll.current_step}` : "");
  text(
    "run-tree-summary",
    `Host task rows: ${turnRows.length} turn(s), ${orUnknown(poll.task.tasks)} task(s), ${agentRows.length} agent(s).`
  );
  text("run-note", poll.resnapshot_required ? `resnapshot: ${poll.note}` : poll.note);
  updateControlAvailability(poll.task);
  renderDeliverable("run-deliverable", poll.deliverable);
  renderDelegation(poll.worker_delegation);
  renderToolUsage(poll.tool_usage);
  renderToolHistory(poll.tool_history);
  const tree = $("run-task-tree");
  tree.replaceChildren();
  for (const turn of turnRows) {
    const turnNode = document.createElement("li");
    const phase = turn.execution_phase ? ` · ${turn.execution_phase}` : "";
    turnNode.textContent = `Turn ${turn.ordinal} · ${turn.state}${phase} · ${turn.turn_id}`;
    const taskList = document.createElement("ul");
    for (const task of turn.tasks) {
      const taskNode = document.createElement("li");
      taskNode.textContent = `Task · ${task.state} · ${task.task_id}`;
      taskList.appendChild(taskNode);
    }
    if (turn.tasks.length === 0) {
      const empty = document.createElement("li");
      empty.className = "muted";
      empty.textContent = "No task rows for this turn";
      taskList.appendChild(empty);
    }
    turnNode.appendChild(taskList);
    tree.appendChild(turnNode);
  }
  if (agentRows.length > 0) {
    const agents = document.createElement("li");
    agents.textContent = "Agents";
    const agentList = document.createElement("ul");
    for (const agent of agentRows) {
      const agentNode = document.createElement("li");
      agentNode.textContent = `${agent.state} · ${agent.agent_id}`;
      agentList.appendChild(agentNode);
    }
    agents.appendChild(agentList);
    tree.appendChild(agents);
  }
  if (tree.childElementCount === 0) {
    const empty = document.createElement("li");
    empty.className = "muted";
    empty.textContent = "No host turn or task rows yet";
    tree.appendChild(empty);
  }
  const events = $("run-events");
  events.innerHTML = "";
  for (const event of poll.events.slice(-80)) {
    const item = document.createElement("li");
    item.textContent = `#${event.sequence} ${event.kind}`;
    events.appendChild(item);
  }
}
