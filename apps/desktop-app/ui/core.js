/* WindAgent desktop renderer: constants, presentation state, DOM helpers.
 *
 * The renderer holds presentation state only. Every value on screen comes from
 * a Tauri command backed by the control plane; no database, scheduler or
 * provider key is reachable from this file. A secret typed here is handed to
 * the OS credential store once and is never read back.
 *
 * This script loads first: every other file in ui/ reads `state`, `$`, `text`
 * and `call` from here.
 */

const { invoke } = window.__TAURI__.core;

const POLL_MIN = 1500;
const POLL_MAX = 10000;
const HEALTH_EVERY = 5000;
const LOG_TAIL_LINES = 50;
const TERMINAL_STATES = ["COMPLETED", "FAILED", "CANCELLED", "ARCHIVED"];
const RESTORE_KEY = "windagent.active-run.v1";

const state = {
  status: null,
  onboarding: null,
  activeOperation: null,
  openTaskId: null,
  currentTask: null,
  pollTimer: null,
  healthTimer: null,
  pollDelay: POLL_MIN,
  runsNotice: null,
  grantsNotice: null,
};

const $ = (id) => document.getElementById(id);

function text(id, value) {
  const node = $(id);
  if (node) node.textContent = value == null ? "" : String(value);
}

const errorLine = document.createElement("p");
errorLine.className = "verification failed";
errorLine.hidden = true;
document.querySelector("main").prepend(errorLine);

function showError(prefix, error) {
  const message = `${prefix}: ${error && error.message ? error.message : error}`;
  console.error(message);
  errorLine.textContent = message;
  errorLine.hidden = false;
}

function clearError() {
  errorLine.textContent = "";
  errorLine.hidden = true;
}

async function call(command, args) {
  const result = await invoke(command, args || {});
  clearError();
  return result;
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

/* -------------------------------------------------------------- shared -- */

function badgeClass(state) {
  if (["READY", "COMPLETED", "PASSED", "ACTIVE", "Healthy"].includes(state)) return "ok";
  if (["ERROR", "FAILED", "CANCELLED", "NEEDS_RECONCILIATION", "Unavailable"].includes(state)) {
    return "bad";
  }
  if (["OFFLINE", "EMPTY", "QUEUED", "RUNNING", "PAUSED", "Detected", "Degraded"].includes(state)) {
    return "warn";
  }
  return "";
}

function escapeHtml(value) {
  return String(value == null ? "" : value)
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#39;");
}

function subhead(label) {
  const node = document.createElement("h3");
  node.textContent = label;
  return node;
}

function mutedLine(parent, value) {
  const node = document.createElement("p");
  node.className = "muted";
  node.textContent = value;
  parent.appendChild(node);
  return node;
}

function keyValue(parent, key, value) {
  const row = document.createElement("div");
  row.className = "kv";
  const label = document.createElement("span");
  label.textContent = key;
  const amount = document.createElement("span");
  amount.textContent = value;
  row.append(label, amount);
  parent.appendChild(row);
  return row;
}

function orUnknown(value) {
  return value == null ? "unknown" : String(value);
}
