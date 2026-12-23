/**
 * Workspaces: the folders the user opened, with live counts of what runs for
 * each. Every change to a workspace or its counts is sent on topic `workspaces`
 * as the whole workspace, so a list screen only replaces by id.
 */
import type { StorageMode, Workspace, WriteGrant } from "../../generated/types";
import { fail, invalid } from "../fail";
import type { Handlers, MockHost } from "../server";
import { MOCK_WORKSPACE_ID, type Store } from "../state";

interface WorkspaceRecord {
  workspace_id: string;
  root: string;
  name: string;
  storage_mode: StorageMode;
  is_open: boolean;
  write_grant: WriteGrant;
  last_opened: number;
}

interface WorkspaceState {
  records: Map<string, WorkspaceRecord>;
  /** Last published view of each workspace, so unchanged counts are not sent again. */
  lastPublished: Map<string, string>;
}

const states = new WeakMap<Store, WorkspaceState>();

function stateOf(store: Store): WorkspaceState {
  let state = states.get(store);
  if (!state) {
    state = { records: new Map(), lastPublished: new Map() };
    states.set(store, state);
  }
  return state;
}

const RUNNING_WORKER_STATES = new Set(["starting", "running", "waiting_user"]);

/** Counts come from the sessions and workers the store holds now. */
export function workspaceView(store: Store, record: WorkspaceRecord): Workspace {
  let sessionCount = 0;
  for (const { session } of store.sessions.values()) {
    if (session.workspace_id === record.workspace_id && !session.parent_session_id) sessionCount++;
  }
  let workers = 0;
  for (const plan of store.plans.values()) {
    if (plan.run.workspace_id !== record.workspace_id) continue;
    for (const task of plan.tasks) {
      for (const worker of task.workers) if (RUNNING_WORKER_STATES.has(worker.state)) workers++;
    }
  }
  return {
    workspace_id: record.workspace_id,
    root: record.root,
    name: record.name,
    storage_mode: record.storage_mode,
    is_open: record.is_open,
    write_grant: record.write_grant,
    session_count: sessionCount,
    running_worker_count: workers,
  };
}

function publish(host: MockHost, record: WorkspaceRecord): Workspace {
  const view = workspaceView(host.store, record);
  const text = JSON.stringify(view);
  const state = stateOf(host.store);
  if (state.lastPublished.get(record.workspace_id) !== text) {
    state.lastPublished.set(record.workspace_id, text);
    host.bus.publish("workspaces", { type: "workspace.updated", data: view });
  }
  return view;
}

/** Re-checks a workspace after something else changed its counts. */
export function publishWorkspace(host: MockHost, workspaceId: string): void {
  const record = stateOf(host.store).records.get(workspaceId);
  if (record) publish(host, record);
}

/** Whether a workspace id is known to the mock store. */
export function workspaceExists(store: Store, workspaceId: string): boolean {
  return stateOf(store).records.has(workspaceId);
}

export function seedWorkspaces(store: Store): void {
  const state = stateOf(store);
  const now = store.now();
  const record: WorkspaceRecord = {
    workspace_id: MOCK_WORKSPACE_ID,
    root: "D:/du-an/Wind_Agent",
    name: "Wind_Agent",
    storage_mode: "workspace",
    is_open: true,
    write_grant: "granted",
    last_opened: now,
  };
  state.records.set(record.workspace_id, record);
  state.lastPublished.set(record.workspace_id, JSON.stringify(workspaceView(store, record)));
}

function find(host: MockHost, workspaceId: string): WorkspaceRecord {
  const record = stateOf(host.store).records.get(workspaceId);
  if (!record) fail("not_found", "Không tìm thấy workspace.");
  return record;
}

function samePath(left: string, right: string): boolean {
  const clean = (path: string) =>
    path.trim().replaceAll("\\", "/").replace(/\/+$/, "").toLocaleLowerCase("en");
  return clean(left) === clean(right);
}

function runningTurns(store: Store, workspaceId: string): number {
  let count = 0;
  for (const { session } of store.sessions.values()) {
    if (session.workspace_id === workspaceId && session.active_turn_id) count++;
  }
  return count;
}

export const workspaceHandlers = {
  "workspace.open": ({ path }, { host }) => {
    const trimmed = path.trim();
    if (!trimmed) invalid("path", "Đường dẫn workspace không được để trống.");
    if (!/^([a-zA-Z]:[\\/]|[\\/]|\\\\)/.test(trimmed)) {
      invalid("path", "Đường dẫn workspace phải là đường dẫn tuyệt đối.");
    }
    const state = stateOf(host.store);
    for (const record of state.records.values()) {
      if (!samePath(record.root, trimmed)) continue;
      record.is_open = true;
      record.last_opened = host.store.now();
      return publish(host, record);
    }
    const root = trimmed.replaceAll("\\", "/").replace(/\/+$/, "");
    const name = root.split("/").at(-1) || root;
    const record: WorkspaceRecord = {
      workspace_id: host.store.id("ws"),
      root,
      name,
      storage_mode: "app_data",
      is_open: true,
      write_grant: "granted",
      last_opened: host.store.now(),
    };
    state.records.set(record.workspace_id, record);
    const view = workspaceView(host.store, record);
    state.lastPublished.set(record.workspace_id, JSON.stringify(view));
    host.bus.publish("workspaces", { type: "workspace.created", data: view });
    return view;
  },
  "workspace.close": ({ workspace_id }, { host }) => {
    const record = find(host, workspace_id);
    if (!record.is_open) fail("not_found", "Không tìm thấy workspace.");
    record.is_open = false;
    return publish(host, record);
  },
  "workspace.list": (_, { host }) => ({
    items: [...stateOf(host.store).records.values()]
      .sort((a, b) => b.last_opened - a.last_opened)
      .map((record) => workspaceView(host.store, record)),
    watermark: host.bus.watermark("workspaces"),
  }),
  "workspace.storage.set": ({ workspace_id, mode }, { host }) => {
    const record = find(host, workspace_id);
    record.storage_mode = mode;
    return publish(host, record);
  },
  "workspace.write.grant": ({ workspace_id }, { host }) => {
    const record = find(host, workspace_id);
    record.write_grant = "granted";
    return publish(host, record);
  },
  "workspace.write.revoke": ({ workspace_id }, { host }) => {
    const record = find(host, workspace_id);
    record.write_grant = "revoked";
    // Commands run inside a turn, so running turns stand for commands in flight.
    const active_runs = runningTurns(host.store, workspace_id);
    return { workspace: publish(host, record), active_runs };
  },
} satisfies Handlers;
