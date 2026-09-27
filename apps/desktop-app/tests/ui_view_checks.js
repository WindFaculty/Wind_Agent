/* One check for the two renderer fixes that no Rust test can reach: the grant
   renderer must use the three fields PendingGrant really has, and renderRun must
   survive a task whose turn_rows/agent_rows keys are absent (serde skips them
   when empty). Loads the two view files with a DOM stub and asserts both. */

const assert = require("assert");
const fs = require("fs");
const path = require("path");
const vm = require("vm");

/* ---- minimal DOM stub: the view files only need createElement + getElementById */

function element(tag) {
  const node = {
    tagName: tag,
    className: "",
    textContent: "",
    dataset: {},
    children: [],
    hidden: false,
    isConnected: true,
    style: {},
    append(...kids) {
      this.children.push(...kids);
    },
    appendChild(kid) {
      this.children.push(kid);
      return kid;
    },
    prepend(...kids) {
      this.children.unshift(...kids);
    },
    replaceChildren(...kids) {
      this.children = kids;
    },
    addEventListener() {},
    setAttribute() {},
    querySelector() {
      return null;
    },
    get classList() {
      return { add() {}, remove() {}, toggle() {} };
    },
  };
  return node;
}

const nodes = new Map();
global.document = {
  createElement: element,
  getElementById: (id) => {
    if (!nodes.has(id)) nodes.set(id, element("div"));
    return nodes.get(id);
  },
  querySelector: () => element("div"),
  querySelectorAll: () => [],
};
global.window = { __TAURI__: { core: { invoke: async () => ({}) } } };
global.localStorage = {
  _v: null,
  getItem() {
    return this._v;
  },
  setItem(_k, v) {
    this._v = v;
  },
  removeItem() {
    this._v = null;
  },
};

/* app.js is not loaded: it calls init() on load. renderRun only needs this one
   function from it. */
global.updateControlAvailability = function () {};

/* ---- load the renderer the same way index.html does: plain scripts, shared globals */

function load(file) {
  const src = fs.readFileSync(path.join(__dirname, "..", "ui", file), "utf8");
  /* runInThisContext, not new Function: only this gives the script global scope,
     which is what makes the browser's cross-file `const` and `function` sharing
     work. */
  vm.runInThisContext(src, { filename: file });
}

["core.js", "render.js", "panels.js"].forEach(load);

/* ---- 1. a grant renders as text, never as a raw JSON dump */

function deepText(node) {
  return [node.textContent || ""].concat((node.children || []).map(deepText)).join(" ");
}

function tags(node) {
  const out = [];
  for (const kid of node.children || []) {
    out.push(kid.tagName);
    out.push(...tags(kid));
  }
  return out;
}

const list = element("div");
renderGrantItem(list, { approval_id: "appr_7f3a91c4", operation_id: "op_2b1e08", state: "WAITING_APPROVAL" });
const rendered = deepText(list);
assert.ok(rendered.includes("appr_7f3a91c4"), "approval id must render: " + rendered);
assert.ok(rendered.includes("WAITING_APPROVAL"), "state must render: " + rendered);
assert.ok(
  !tags(list).includes("pre"),
  "a known grant shape must not fall back to a raw <pre> dump: " + rendered
);

/* an unknown shape may still dump raw, but must say so */

const odd = element("div");
renderGrantItem(odd, { something_else: 1 });
assert.ok(tags(odd).includes("pre"), "an unrecognized shape should show the raw record");

/* ---- 2. a task with no turn_rows/agent_rows keys must render, not throw */

const base = {
  session_id: "sess_9d41a7b2c",
  session_state: "ACTIVE",
  task_id: "task_4c81f0a2",
  revision: 142,
  tasks: 0,
};
renderRun({ task: base, current_step: null, events: [], note: "" });
const summary = nodes.get("run-tree-summary").textContent;
assert.ok(summary.includes("0 turn(s)"), "absent turn_rows must read as 0: " + summary);
assert.ok(summary.includes("0 agent(s)"), "absent agent_rows must read as 0: " + summary);
assert.ok(!summary.includes("undefined"), "summary must not leak undefined: " + summary);

/* a task that omits the count field too must say unknown, not undefined */

nodes.clear();
renderRun({ task: { session_id: "s", session_state: "ACTIVE", task_id: "t" }, events: [], note: "" });
const unknown = nodes.get("run-tree-summary").textContent;
assert.ok(unknown.includes("unknown task(s)"), "missing count must read as unknown: " + unknown);
assert.ok(!unknown.includes("undefined"), "summary must not leak undefined: " + unknown);

console.log("ui view checks: ok");
