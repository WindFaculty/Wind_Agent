import { expect, test } from "bun:test";
import type { BrowserStatusResult, BrowserUpdate } from "../generated/protocol";
import type { HostClient } from "../ipc/host";
import { createBrowserStore } from "./browserStore";
import type { BrowserStep } from "./sessionStore";

const STATUS: BrowserStatusResult = {
  installed: true,
  edge_path: "C:\\Edge\\msedge.exe",
  profile_exists: true,
  running: false,
  runs: [],
};

function update(overrides: Partial<BrowserUpdate> = {}): BrowserUpdate {
  return {
    session_id: "s1",
    run_id: "run-1",
    url: "https://example.invalid/login",
    title: "Đăng nhập",
    frame: "frame-1",
    state: "running",
    ...overrides,
  };
}

function step(overrides: Partial<BrowserStep> = {}): BrowserStep {
  return {
    type: "browser_step",
    tool_call_id: "tool-1",
    run_id: "run-1",
    step: 1,
    action: "navigate",
    url: "https://example.invalid/login",
    ok: true,
    ...overrides,
  };
}

test("browser/update stores url, title, frame and state per session", () => {
  const store = createBrowserStore();
  store.getState().applyBrowserUpdate(update());
  const browser = store.getState().bySession.s1;
  expect(browser?.runId).toBe("run-1");
  expect(browser?.url).toBe("https://example.invalid/login");
  expect(browser?.title).toBe("Đăng nhập");
  expect(browser?.frame).toBe("frame-1");
  expect(browser?.state).toBe("running");

  store.getState().applyBrowserUpdate(update({ state: "waiting_owner", title: undefined }));
  expect(store.getState().bySession.s1?.state).toBe("waiting_owner");
  expect(store.getState().bySession.s1?.title).toBe("Đăng nhập");
});

test("a new run clears stale title and frame from the previous run", () => {
  const store = createBrowserStore();
  store.getState().applyBrowserUpdate(update());
  store.getState().applyBrowserUpdate(
    update({ run_id: "run-2", url: "https://example.invalid/next", title: undefined, frame: undefined }),
  );
  expect(store.getState().bySession.s1?.runId).toBe("run-2");
  expect(store.getState().bySession.s1?.title).toBeUndefined();
  expect(store.getState().bySession.s1?.frame).toBeUndefined();
});

test("browser/update keeps the loaded status runs in sync", async () => {
  const store = createBrowserStore();
  const host = {
    mode: "mock",
    call: async () => STATUS,
    subscribe: () => () => {},
    pickFolder: async () => null,
  } as unknown as HostClient;
  await store.getState().loadStatus(host);
  store.getState().applyBrowserUpdate(update());
  expect(store.getState().status?.running).toBe(true);
  expect(store.getState().status?.runs).toHaveLength(1);
  expect(store.getState().status?.runs[0]?.state).toBe("running");

  store.getState().applyBrowserUpdate(update({ state: "closed" }));
  expect(store.getState().status?.running).toBe(false);
  expect(store.getState().status?.runs[0]?.state).toBe("closed");
});

test("BrowserStep updates merge by seq and dedupe replays", () => {
  const store = createBrowserStore();
  store.getState().applyBrowserStep("s1", 5, step({ step: 2, action: "click" }));
  store.getState().applyBrowserStep("s1", 4, step({ step: 1, action: "navigate" }));
  store.getState().applyBrowserStep("s1", 5, step({ step: 2, action: "duplicate" }));

  const browser = store.getState().bySession.s1;
  expect(browser?.steps.map((entry) => entry.seq)).toEqual([4, 5]);
  expect(browser?.steps[1]?.step.action).toBe("click");
  expect(browser?.runId).toBe("run-1");
  expect(browser?.url).toBe("https://example.invalid/login");
});

test("session history browser steps sync into the store without duplicates", () => {
  const store = createBrowserStore();
  store.getState().applyBrowserStep("s1", 2, step({ step: 1 }));
  store.getState().syncStepsFromSession("s1", [
    { seq: 2, step: step({ step: 1 }) },
    { seq: 3, step: step({ step: 2, action: "type", ok: false, note: "lỗi" }) },
  ]);
  expect(store.getState().bySession.s1?.steps.map((entry) => entry.seq)).toEqual([2, 3]);
});

test("takeover, resume and stop call the run controls and transition state", async () => {
  const calls: string[] = [];
  const host = {
    mode: "mock",
    call: async (method: string) => {
      calls.push(method);
      return {};
    },
    subscribe: () => () => {},
    pickFolder: async () => null,
  } as unknown as HostClient;
  const store = createBrowserStore();
  store.getState().applyBrowserUpdate(update());

  await store.getState().takeover(host, "s1", "run-1");
  expect(calls).toEqual(["browser/takeover"]);
  expect(store.getState().bySession.s1?.state).toBe("paused");

  await store.getState().resume(host, "s1", "run-1");
  expect(calls).toEqual(["browser/takeover", "browser/resume"]);
  expect(store.getState().bySession.s1?.state).toBe("running");

  await store.getState().stop(host, "s1", "run-1");
  expect(calls).toEqual(["browser/takeover", "browser/resume", "browser/stop"]);
  expect(store.getState().bySession.s1?.state).toBe("closed");
});
