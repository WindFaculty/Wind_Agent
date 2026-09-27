/* WindAgent desktop renderer: the run detail, approvals, integrations and
 * diagnostics panels. Same section as render.js, split so every file stays
 * readable. */

function renderToolUsage(usage) {
  const node = $("run-tool-usage");
  node.replaceChildren(subhead("Tool usage"));
  if (!usage || !usage.available || usage.unknown) {
    mutedLine(node, usage && usage.note ? usage.note : "tool usage is not exposed by the control API");
    return;
  }
  keyValue(node, "completed", orUnknown(usage.completed));
  keyValue(node, "failed", orUnknown(usage.failed));
  if (usage.note) mutedLine(node, usage.note);
}

function renderToolHistory(history) {
  const node = $("run-tool-history");
  node.replaceChildren(subhead("Tool history"));
  if (!history || !history.available) {
    mutedLine(node, history && history.note ? history.note : "tool history is not exposed by the control API");
    return;
  }
  keyValue(node, "total calls", orUnknown(history.total_calls));
  keyValue(node, "mutations", orUnknown(history.mutations));
  keyValue(node, "blocked mutations", orUnknown(history.blocked_mutations));
  keyValue(node, "duplicate calls", orUnknown(history.duplicate_calls));
  keyValue(node, "verification runs", orUnknown(history.verification_runs));
  if (history.note) mutedLine(node, history.note);
  if (!history.detailed) return;
  const calls = document.createElement("ul");
  calls.className = "events";
  for (const call of history.calls) {
    const item = document.createElement("li");
    const operation = call.operation_id ? ` · ${call.operation_id}` : "";
    const receipt = call.receipt ? ` · ${call.receipt}` : "";
    item.textContent = `${call.tool} · ${call.status}${operation}${receipt}`;
    calls.appendChild(item);
  }
  if (calls.childElementCount === 0) {
    const empty = document.createElement("li");
    empty.className = "muted";
    empty.textContent = "No individual tool receipts";
    calls.appendChild(empty);
  }
  node.appendChild(calls);
}

function renderDelegation(delegation) {
  const node = $("run-delegation");
  node.replaceChildren();
  if (!delegation || !delegation.available) {
    mutedLine(
      node,
      delegation && delegation.note
        ? delegation.note
        : "worker delegation is not exposed by the control API"
    );
    return;
  }
  if (delegation.task_tree.length > 0) {
    node.appendChild(subhead("Task tree"));
    const tree = document.createElement("ul");
    tree.className = "events";
    for (const task of delegation.task_tree) {
      const item = document.createElement("li");
      const optional = task.optional ? " · optional" : "";
      item.textContent = `${"  ".repeat(task.depth || 0)}${task.state} · ${task.task_id}${optional}`;
      tree.appendChild(item);
    }
    node.appendChild(tree);
  }
  if (delegation.reservations.length > 0) {
    node.appendChild(subhead("Budget reservations"));
    for (const reservation of delegation.reservations) {
      const units =
        reservation.reserved_units == null
          ? "unknown"
          : `${reservation.reserved_units} unit(s)`;
      keyValue(node, `${reservation.parent_id} -> ${reservation.child_id}`, units);
    }
  }
  if (delegation.wait_reasons.length > 0) {
    node.appendChild(subhead("Wait reasons"));
    for (const wait of delegation.wait_reasons) {
      keyValue(node, wait.task_id, wait.reason);
    }
  }
  if (delegation.note) mutedLine(node, delegation.note);
  if (node.childElementCount === 0) mutedLine(node, "No delegated tasks for this run");
}

const APPROVAL_HINT =
  "Decide from the CLI: wind approve <approval_id>. The control API has no approve or deny method, so this app cannot decide an approval.";

/* PendingGrant (src/core/views.rs) carries exactly approval_id, operation_id and
   state. Reading fields the view does not have prints a raw JSON dump instead of
   the grant, so the raw fallback now fires only for a genuinely unknown shape. */
const GRANT_FIELDS = {
  id: ["approval_id", "id"],
  operation: ["operation_id", "operation"],
  state: ["state"],
};

function grantField(item, names) {
  for (const name of names) {
    if (item[name] != null) return String(item[name]);
  }
  return null;
}

function renderGrantItem(parent, item) {
  const record = item && typeof item === "object" ? item : { value: item };
  const id = grantField(record, GRANT_FIELDS.id) || "approval";
  const operation = grantField(record, GRANT_FIELDS.operation);
  const status = grantField(record, GRANT_FIELDS.state);
  if (status == null) {
    mutedLine(parent, `${id} - unrecognized grant shape, showing the raw record`);
    const raw = document.createElement("pre");
    raw.textContent = JSON.stringify(record, null, 2);
    parent.appendChild(raw);
    return;
  }
  keyValue(parent, id, operation ? `${operation} · ${status}` : status);
}

const listText = (items) => (items && items.length ? items.join(", ") : "none reported");

function renderIntegrations(view) {
  const badge = $("integrations-badge");
  const panel = $("integrations-panel");
  panel.replaceChildren();
  if (!view || !view.available) {
    badge.className = "badge";
    badge.textContent = "unknown";
    mutedLine(
      panel,
      (view && view.note) || "integration status was not reported by the host"
    );
    return;
  }
  const integrations = view.integrations || [];
  const allHealthy = integrations.every((item) => item.health === "Healthy");
  badge.className = `badge ${badgeClass(allHealthy ? "Healthy" : "Degraded")}`;
  badge.textContent = integrations.length;
  for (const item of integrations) {
    const entry = document.createElement("div");
    entry.className = "panel";
    const head = document.createElement("div");
    head.className = "panel-head";
    const name = document.createElement("strong");
    name.textContent = item.integration_id;
    const health = document.createElement("span");
    health.className = `badge ${badgeClass(item.health)}`;
    health.textContent = item.health;
    head.append(name, health);
    entry.appendChild(head);
    keyValue(entry, "capability", item.capability);
    keyValue(entry, "version", item.version);
    keyValue(entry, "operations", listText(item.supported_operations));
    keyValue(entry, "permissions", listText(item.permissions));
    if (item.degraded_reason) mutedLine(entry, `degraded: ${item.degraded_reason}`);
    panel.appendChild(entry);
  }
  if (view.note) mutedLine(panel, view.note);
  if (integrations.length === 0) {
    mutedLine(panel, "The host reported an empty integration list");
  }
}

function preBlock(value, fallback) {
  const node = document.createElement("pre");
  const encoded =
    value == null || (typeof value === "object" && Object.keys(value).length === 0)
      ? ""
      : escapeHtml(JSON.stringify(value, null, 2));
  node.innerHTML = encoded || escapeHtml(fallback);
  return node;
}

function renderDiagnostics(bundle) {
  const node = $("diagnostics-body");
  const host = bundle.host || {};
  node.replaceChildren(subhead("Bundle"));
  for (const [key, value] of [
    ["app version", bundle.app_version],
    ["build digest", bundle.build_digest],
    ["channel", bundle.channel],
    ["generated at", bundle.generated_at],
    ["workspace root", bundle.workspace_root],
    ["host status", host.reachable ? "reachable" : "not reachable"],
    ["host pid", host.pid],
    ["host generation", host.generation],
    ["host schema version", host.schema_version],
    ["host spawned by app", host.spawned_by_app ? "yes" : "no"],
    ["host emergency stopped", host.emergency_stopped ? "yes" : "no"],
    ["host note", host.note],
    ["dependencies", dependencySummary(bundle.dependencies)],
    ["redactions", bundle.redactions],
  ]) {
    keyValue(node, key, orUnknown(value));
  }
  node.appendChild(subhead("Doctor"));
  node.appendChild(preBlock(bundle.doctor, "unknown"));
  node.appendChild(subhead("Settings"));
  node.appendChild(preBlock(bundle.settings, "unknown"));
  node.appendChild(subhead("Host log tail"));
  const tail = bundle.host_log_tail || [];
  const shown = tail.slice(-LOG_TAIL_LINES);
  const dropped = tail.length - shown.length;
  if (dropped > 0) {
    mutedLine(node, `${dropped} earlier line(s) dropped; showing the last ${shown.length}`);
  }
  const log = document.createElement("pre");
  log.innerHTML = shown.length ? escapeHtml(shown.join("\n")) : "no host log lines were captured";
  node.appendChild(log);
  if (bundle.note) mutedLine(node, bundle.note);
}
